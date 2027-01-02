//! Windows platform helpers for foreground tracking, monitor targeting,
//! virtual desktop following, and reduced-motion detection.

use parking_lot::Mutex;
use rune::{Align, AppHandle, DisplayTarget, NativeDisplayId, OverlayPlacement, ScreenEdge};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowLongW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, SetForegroundWindow,
    SystemParametersInfoW, GWL_EXSTYLE, SPI_GETCLIENTAREAANIMATION,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

pub const PANEL_WIDTH: f32 = 400.0;
pub const PANEL_HEIGHT: f32 = 540.0;
pub const PILL_BOTTOM_MARGIN: f32 = 70.0;

pub fn place_panel<S>(app: &AppHandle<S>, target: DisplayTarget) {
    app.place(
        target,
        OverlayPlacement::Edge {
            edge: ScreenEdge::Bottom,
            margin: PILL_BOTTOM_MARGIN,
            align: Align::Center,
            inset: 0.0,
        },
    );
}

static PREVIOUS_FOREGROUND: Mutex<Option<isize>> = Mutex::new(None);

fn is_own_window(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid stack pointer for `GetWindowThreadProcessId`.
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid == std::process::id()
}

fn hwnd_still_valid(raw: isize) -> bool {
    if raw == 0 {
        return false;
    }
    // SAFETY: `IsWindow` safely validates any raw handle value.
    unsafe { IsWindow(HWND(raw as _)).as_bool() }
}

/// Remembers the current foreground external app before opening the flyout panel.
pub fn capture_previous_foreground() {
    // SAFETY: `GetForegroundWindow` takes no pointers.
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() || is_own_window(fg) {
        return;
    }
    *PREVIOUS_FOREGROUND.lock() = Some(fg.0 as isize);
}

/// Restores focus to the previous external app if TDT still owns the foreground.
pub fn restore_previous_foreground() {
    let Some(prev) = PREVIOUS_FOREGROUND.lock().take() else {
        return;
    };
    if prev == 0 || !hwnd_still_valid(prev) {
        return;
    }
    // SAFETY: `GetForegroundWindow` takes no pointers.
    let current = unsafe { GetForegroundWindow() };
    if current.is_invalid() || !is_own_window(current) {
        return;
    }
    // SAFETY: `prev` passed `hwnd_still_valid`; a stale handle makes the call fail cleanly.
    unsafe {
        let _ = SetForegroundWindow(HWND(prev as _));
    }
}

/// External dictation target selection helper (pure logic for tests).
fn dictation_target_from_handles(
    current_fg: isize,
    current_is_own: bool,
    previous: Option<isize>,
    previous_is_live: bool,
) -> Option<isize> {
    if current_fg != 0 && !current_is_own {
        return Some(current_fg);
    }
    match previous {
        Some(prev) if prev != 0 && previous_is_live => Some(prev),
        _ => None,
    }
}

/// HWND of the app that should receive inserted text. Never a TDT window.
pub fn dictation_target_window() -> Option<isize> {
    // SAFETY: `GetForegroundWindow` takes no pointers.
    let fg = unsafe { GetForegroundWindow() };
    let fg_raw = if fg.is_invalid() { 0 } else { fg.0 as isize };
    let current_is_own = !fg.is_invalid() && is_own_window(fg);
    let previous = *PREVIOUS_FOREGROUND.lock();
    let previous_is_live = previous.is_some_and(hwnd_still_valid);
    dictation_target_from_handles(fg_raw, current_is_own, previous, previous_is_live)
}

pub fn pill_display(target: Option<isize>) -> DisplayTarget {
    match target_monitor(target) {
        Some(monitor) => DisplayTarget::Native(NativeDisplayId::Windows(monitor)),
        None => DisplayTarget::UnderPointer,
    }
}

fn target_monitor(target: Option<isize>) -> Option<isize> {
    // SAFETY: Win32 monitor queries with valid stack structs; invalid handles return null.
    unsafe {
        if let Some(raw) = target.filter(|&raw| raw != 0) {
            let hwnd = HWND(raw as _);
            if IsWindow(hwnd).as_bool() {
                let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
                if !mon.is_invalid() {
                    return Some(mon.0 as isize);
                }
            }
        }
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            if !mon.is_invalid() {
                return Some(mon.0 as isize);
            }
        }
    }
    None
}

/// Whether Windows client-area animations are enabled (cached for 500 ms).
pub fn client_animations_enabled() -> bool {
    static CACHE: AtomicBool = AtomicBool::new(true);
    static LAST_CHECK: AtomicU64 = AtomicU64::new(0);
    let now = voice_stt_desktop::now_ms();
    let last = LAST_CHECK.load(Ordering::Relaxed);
    if now.saturating_sub(last) < 500 {
        return CACHE.load(Ordering::Relaxed);
    }
    let mut enabled = BOOL(1);
    // SAFETY: `enabled` is a stack `BOOL`, matching `SPI_GETCLIENTAREAANIMATION`.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    CACHE.store(enabled.as_bool(), Ordering::Relaxed);
    LAST_CHECK.store(now, Ordering::Relaxed);
    enabled.as_bool()
}

/// Finds this process's visible `"tdt-pill"` non-activating overlay window.
fn find_pill_overlay_hwnd() -> Option<HWND> {
    const PILL_TITLE: &[u16] = &[
        b't' as u16,
        b'd' as u16,
        b't' as u16,
        b'-' as u16,
        b'p' as u16,
        b'i' as u16,
        b'l' as u16,
        b'l' as u16,
    ];

    struct Context {
        pid: u32,
        found: Option<HWND>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Context);
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != ctx.pid || !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 == 0 || ex & WS_EX_NOACTIVATE.0 == 0 || ex & WS_EX_TOPMOST.0 == 0
        {
            return BOOL(1);
        }
        let mut title = [0u16; 32];
        let len = GetWindowTextW(hwnd, &mut title) as usize;
        if len == PILL_TITLE.len() && &title[..len] == PILL_TITLE {
            ctx.found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut ctx = Context {
        pid: std::process::id(),
        found: None,
    };
    // SAFETY: `ctx` lives for the entire synchronous `EnumWindows` call.
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.found
}

fn fullscreen_on_pill_monitor(pill: HWND) -> bool {
    // SAFETY: All output buffers live through the calls. Window handles can
    // become stale between queries, in which case the queries fail.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || is_own_window(fg) {
            return false;
        }
        let monitor = MonitorFromWindow(pill, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut client = RECT::default();
        let mut origin = POINT::default();
        if !GetMonitorInfoW(monitor, &mut info).as_bool()
            || GetClientRect(fg, &mut client).is_err()
            || !ClientToScreen(fg, &mut origin).as_bool()
            || !client_covers_monitor(origin, client, info.rcMonitor)
        {
            return false;
        }
        let mut class = [0u16; 64];
        let len = GetClassNameW(fg, &mut class) as usize;
        !matches!(
            String::from_utf16_lossy(&class[..len]).as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        )
    }
}

// A fullscreen app can retain its maximized flag. Only its client area counts.
fn client_covers_monitor(origin: POINT, client: RECT, screen: RECT) -> bool {
    origin.x <= screen.left
        && origin.y <= screen.top
        && origin.x + client.right >= screen.right
        && origin.y + client.bottom >= screen.bottom
}

#[cfg(test)]
#[test]
fn fullscreen_uses_client_coverage_on_offset_monitor() {
    let screen = RECT {
        left: -1920,
        top: 100,
        right: 0,
        bottom: 1180,
    };
    let origin = POINT { x: -1920, y: 100 };
    let client = RECT {
        right: 1920,
        bottom: 1080,
        ..Default::default()
    };
    assert!(client_covers_monitor(origin, client, screen));
    let work_area = RECT {
        bottom: 1040,
        ..client
    };
    assert!(!client_covers_monitor(origin, work_area, screen));
    assert!(!client_covers_monitor(POINT::default(), client, screen));
}

/// Moves the floating pill overlay to the active virtual desktop. Runs on a
/// background thread so COM calls into Explorer never block the UI thread.
pub fn follow_current_virtual_desktop() {
    let Some(hwnd) = find_pill_overlay_hwnd() else {
        return;
    };
    // Cloaking keeps the pill discoverable and preserves Rune's show/hide
    // state while the panel is open. Never activate the foreground app.
    let cloak = BOOL::from(fullscreen_on_pill_monitor(hwnd));
    // SAFETY: DWMWA_CLOAK takes a BOOL that lives through this call.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&cloak as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
    }
    // SAFETY: COM calls on this background thread. `ManuallyDrop` avoids an
    // RPC teardown hang at process exit after Windows stops COM threads.
    unsafe {
        thread_local! {
            static VDM: std::mem::ManuallyDrop<Option<IVirtualDesktopManager>> = {
                // SAFETY: Initializes COM on this dedicated background thread and
                // creates the documented `VirtualDesktopManager` COM object.
                // `ManuallyDrop` avoids an RPC teardown hang at process exit.
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    std::mem::ManuallyDrop::new(
                        CoCreateInstance::<_, IVirtualDesktopManager>(
                            &VirtualDesktopManager,
                            None,
                            CLSCTX_ALL,
                        )
                        .ok(),
                    )
                }
            };
        }
        VDM.with(|vdm| {
            let Some(vdm) = &**vdm else {
                return;
            };
            if vdm
                .IsWindowOnCurrentVirtualDesktop(hwnd)
                .is_ok_and(|v| v.as_bool())
            {
                return;
            }
            let fg = GetForegroundWindow();
            if fg.is_invalid() || is_own_window(fg) {
                return;
            }
            if let Ok(desktop_id) = vdm.GetWindowDesktopId(fg) {
                let _ = vdm.MoveWindowToDesktop(hwnd, &desktop_id);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::dictation_target_from_handles;

    #[test]
    fn dictation_target_prefers_external_foreground_then_live_previous() {
        assert_eq!(
            dictation_target_from_handles(100, false, Some(200), true),
            Some(100)
        );
        assert_eq!(
            dictation_target_from_handles(100, true, Some(200), true),
            Some(200)
        );
        assert_eq!(
            dictation_target_from_handles(100, true, Some(200), false),
            None
        );
        assert_eq!(
            dictation_target_from_handles(0, false, Some(200), true),
            Some(200)
        );
    }
}
