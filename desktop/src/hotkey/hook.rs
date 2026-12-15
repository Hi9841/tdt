use super::*;
use std::sync::atomic::AtomicU32;
use std::sync::Arc;

/// When the shortcut key last went down or repeated, as a Windows tick count.
static SHORTCUT_DOWN_TICK: AtomicU32 = AtomicU32::new(0);
/// A held key repeats after 1 s at most, the longest repeat delay of
/// Windows. A key-down after a longer time is a new press: the key-up of the
/// press before did not reach the hook.
const REPEAT_WITHIN_MS: u32 = 1_500;

/// Marks the shortcut key as down from a press that TDT kept.
fn shortcut_went_down() {
    SHORTCUT_DOWN_TICK.store(tick_count(), Ordering::SeqCst);
    SHORTCUT_DOWN.store(true, Ordering::SeqCst);
}

/// True for a key-down of the shortcut key that is a repeat of a press that
/// TDT kept.
fn shortcut_repeats() -> bool {
    if !SHORTCUT_DOWN.load(Ordering::SeqCst) {
        return false;
    }
    let now = tick_count();
    // Tick counts wrap, so compare them through their difference.
    if now.wrapping_sub(SHORTCUT_DOWN_TICK.load(Ordering::SeqCst)) > REPEAT_WITHIN_MS {
        SHORTCUT_DOWN.store(false, Ordering::SeqCst);
        return false;
    }
    SHORTCUT_DOWN_TICK.store(now, Ordering::SeqCst);
    true
}

/// Mouse buttons are 0x01 through 0x06. The shortcut key and modifiers are not typing.
fn note_physical_key(vk: u16, binding_vk: u16) {
    if vk > 0x06 && !crate::keys::is_modifier(vk) && vk != binding_vk {
        note_user_typed(vk);
    }
}

fn is_mouse_vk(vk: u16) -> bool {
    matches!(vk, 0x01 | 0x02 | 0x04 | 0x05 | 0x06)
}

pub struct HotkeyListener {
    running: Arc<AtomicBool>,
}

impl HotkeyListener {
    pub fn start(sender: Sender<CoordEvent>) -> Result<Self, String> {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, KillTimer, SetTimer, MSG, WM_TIMER,
        };

        register_listener(sender)?;
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
        let running = Arc::new(AtomicBool::new(true));
        let running_thread = Arc::clone(&running);

        let generation = HOOK_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        // SAFETY: this thread installs the hooks, runs their message loop, and removes them, as
        // WH_KEYBOARD_LL and WH_MOUSE_LL require. `msg` outlives the loop. The timer has no
        // window, so its messages come to this loop.
        std::thread::spawn(move || unsafe {
            // Each key event of every app waits for this thread, and so does
            // each character TDT types.
            crate::priority::raise_thread();
            // A thread superseded before it ran must not claim the slot:
            // shutdown posts WM_QUIT to the recorded thread.
            if HOOK_GENERATION.load(Ordering::SeqCst) == generation {
                HOOK_THREAD_ID.store(
                    windows::Win32::System::Threading::GetCurrentThreadId(),
                    Ordering::SeqCst,
                );
            }
            let (keyboard_hook, mouse_hook) = match install_hooks() {
                Err(error) => {
                    let _ = ready_tx.send(Err(format!(
                        "Could not install the keyboard hook. Restart TDT. {error}"
                    )));
                    return;
                }
                Ok((Some(mouse_error), keyboard, mouse)) => {
                    voice_stt_desktop::log::note(&format!(
                        "Could not install the mouse hook, so a mouse button cannot be the shortcut. {mouse_error}"
                    ));
                    (keyboard, mouse)
                }
                Ok((None, keyboard, mouse)) => (keyboard, mouse),
            };
            // Installed after this start timed out and a retry began: take
            // only these hooks back out and leave the retry's alone.
            if HOOK_GENERATION.load(Ordering::SeqCst) != generation
                || !running_thread.load(Ordering::Relaxed)
            {
                remove_own_hooks(keyboard_hook, mouse_hook);
                return;
            }
            HOOK_PTR.store(keyboard_hook, Ordering::SeqCst);
            if !mouse_hook.is_null() {
                MOUSE_HOOK_PTR.store(mouse_hook, Ordering::SeqCst);
            }
            let mut mine = (keyboard_hook, mouse_hook);
            let _ = ready_tx.send(Ok(()));
            let timer = SetTimer(HWND::default(), 0, HOOK_WATCH_MS, None);
            let mut watch = HookWatch {
                generation,
                ..HookWatch::default()
            };
            let mut msg = MSG::default();
            while running_thread.load(Ordering::Relaxed)
                && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool()
            {
                if msg.message == WM_TIMER && msg.hwnd == HWND::default() {
                    watch.check();
                    // The watch may have reinstalled the hooks. A stale
                    // thread keeps its own handles, never the slots'.
                    if HOOK_GENERATION.load(Ordering::SeqCst) == generation {
                        mine = (
                            HOOK_PTR.load(Ordering::SeqCst),
                            MOUSE_HOOK_PTR.load(Ordering::SeqCst),
                        );
                    }
                } else {
                    let _ = DispatchMessageW(&msg);
                }
            }
            let _ = KillTimer(HWND::default(), timer);
            if HOOK_GENERATION.load(Ordering::SeqCst) == generation {
                remove_hooks();
            } else {
                remove_own_hooks(mine.0, mine.1);
            }
            if running_thread.load(Ordering::Relaxed) {
                voice_stt_desktop::log::note("The message loop of the hooks ended. The shortcut does not work until TDT starts again.");
            }
        });

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(Self { running }),
            failed => {
                // A hook that installs after the timeout must not keep
                // swallowing the shortcut for a listener that is gone, and a
                // later start must not find the old sender.
                drop(Self { running });
                Err(match failed {
                    Ok(Err(error)) => error,
                    _ => "Could not install the keyboard hook. Restart TDT.".to_string(),
                })
            }
        }
    }

    fn shutdown_thread(&self) {
        self.running.store(false, Ordering::SeqCst);
        let thread_id = HOOK_THREAD_ID.load(Ordering::SeqCst);
        if thread_id != 0 {
            // SAFETY: PostThreadMessageW only queues WM_QUIT; a dead thread id makes it fail.
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
                let _ = PostThreadMessageW(
                    thread_id,
                    WM_QUIT,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
    }
}

impl Drop for HotkeyListener {
    fn drop(&mut self) {
        self.shutdown_thread();
        *SENDER.lock() = None;
    }
}

static HOOK_THREAD_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Bumped by every `start`. A thread whose install finishes after a retry
/// has begun is stale: it must not enter its loop or unhook the retry's
/// hooks.
static HOOK_GENERATION: AtomicU64 = AtomicU64::new(0);

static HOOK_PTR: std::sync::atomic::AtomicPtr<core::ffi::c_void> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

static MOUSE_HOOK_PTR: std::sync::atomic::AtomicPtr<core::ffi::c_void> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// When a hook last got an event, as a Windows tick count.
static HOOK_SEEN_TICK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The time between two checks of the hooks.
const HOOK_WATCH_MS: u32 = 2_000;
/// Input this much newer than the last hook event did not reach the hooks.
const UNSEEN_INPUT_MS: i32 = 1_000;

/// Key events and mouse events that the hooks got since the last check of the
/// watch, for its log line.
static KEY_EVENTS: AtomicU32 = AtomicU32::new(0);
static MOUSE_EVENTS: AtomicU32 = AtomicU32::new(0);

fn tick_count() -> u32 {
    // SAFETY: GetTickCount takes no pointers.
    unsafe { windows::Win32::System::SystemInformation::GetTickCount() }
}

fn note_hook_event(events: &AtomicU32) {
    HOOK_SEEN_TICK.store(tick_count(), Ordering::Relaxed);
    events.fetch_add(1, Ordering::Relaxed);
}

/// Installs the keyboard hook and the mouse hook on the calling thread.
/// Without the mouse hook only a mouse shortcut fails, so that is no error:
/// the result then holds the cause. The pointers are the hooks this call
/// installed (null for a mouse hook that failed), so a stale thread can
/// remove only its own. This function does not store into the global
/// slots: the caller stores only while its generation is current, so a
/// late thread never overwrites a live listener's handles.
unsafe fn install_hooks() -> Result<
    (
        Option<String>,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
    ),
    String,
> {
    use windows::Win32::Foundation::HINSTANCE;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowsHookExW, WH_KEYBOARD_LL, WH_MOUSE_LL};
    let module = GetModuleHandleW(None).unwrap_or_default();
    let keyboard = SetWindowsHookExW(
        WH_KEYBOARD_LL,
        Some(hotkey_hook_proc),
        HINSTANCE(module.0),
        0,
    )
    .map_err(|error| error.to_string())?;
    let (mouse_error, mouse_ptr) =
        match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), HINSTANCE(module.0), 0) {
            Ok(mouse) => (None, mouse.0),
            Err(error) => (Some(error.to_string()), std::ptr::null_mut()),
        };
    HOOK_SEEN_TICK.store(tick_count(), Ordering::Relaxed);
    Ok((mouse_error, keyboard.0, mouse_ptr))
}

/// What Windows said when TDT removed one hook.
enum HookEnd {
    /// TDT had no hook of this kind.
    NotInstalled,
    /// Windows still had the hook.
    Removed,
    /// Windows did not know the hook: it removed the hook before.
    Gone(String),
}

impl std::fmt::Display for HookEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotInstalled => f.write_str("was not installed"),
            Self::Removed => f.write_str("was installed"),
            Self::Gone(error) => write!(f, "was gone ({error})"),
        }
    }
}

/// Removes only the given hooks, and only while they are still the ones in
/// the slots. A stale thread leaves a newer listener's hooks alone.
unsafe fn remove_own_hooks(keyboard: *mut core::ffi::c_void, mouse: *mut core::ffi::c_void) {
    use windows::Win32::UI::WindowsAndMessaging::{UnhookWindowsHookEx, HHOOK};
    for (slot, mine) in [(&MOUSE_HOOK_PTR, mouse), (&HOOK_PTR, keyboard)] {
        if mine.is_null() {
            continue;
        }
        if slot
            .compare_exchange(
                mine,
                std::ptr::null_mut(),
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
        {
            let _ = UnhookWindowsHookEx(HHOOK(mine));
        }
    }
}

/// Removes the hooks on the thread that installed them. Returns what Windows
/// said for the mouse hook and for the keyboard hook.
unsafe fn remove_hooks() -> [HookEnd; 2] {
    use windows::Win32::UI::WindowsAndMessaging::{UnhookWindowsHookEx, HHOOK};
    [&MOUSE_HOOK_PTR, &HOOK_PTR].map(|slot| {
        let hook = slot.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if hook.is_null() {
            return HookEnd::NotInstalled;
        }
        match UnhookWindowsHookEx(HHOOK(hook)) {
            Ok(()) => HookEnd::Removed,
            Err(error) => HookEnd::Gone(error.to_string()),
        }
    })
}

/// Windows removes a low-level hook that answers too slowly, and gives no
/// notice: the shortcut then does nothing until TDT starts again. Windows
/// also reports the time of the last input. Input that no hook saw means the
/// hooks are gone, so this installs them again.
///
/// The hooks also see nothing while an administrator window has the input:
/// that case is no reason for an install. For other input that the hooks
/// cannot see (the lock screen), the installs become less frequent, down to
/// about one each minute, until a hook sees an event again.
#[derive(Default)]
struct HookWatch {
    /// The listener generation that owns the hook slots. A stale watch
    /// neither reinstalls nor touches the slots.
    generation: u64,
    /// Installs in sequence that no hook event followed.
    failed: u32,
    /// Checks to skip before the next install.
    skip: u32,
    /// The last line in the log. Touch input can cause an install each
    /// minute, and the log needs only one line for that.
    logged: Option<Instant>,
    /// Installs since that line that got no line.
    unlogged: u32,
}

impl HookWatch {
    /// Runs on the hook thread.
    unsafe fn check(&mut self) {
        if HOOK_GENERATION.load(Ordering::SeqCst) != self.generation {
            return;
        }
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut last = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // The events of the time since the last check, for the log line.
        let keys = KEY_EVENTS.swap(0, Ordering::Relaxed);
        let mouse = MOUSE_EVENTS.swap(0, Ordering::Relaxed);
        if !GetLastInputInfo(&mut last).as_bool() {
            return;
        }
        // Tick counts wrap, so compare them through their difference.
        let seen = HOOK_SEEN_TICK.load(Ordering::Relaxed);
        let unseen_ms = last.dwTime.wrapping_sub(seen) as i32;
        if unseen_ms < UNSEEN_INPUT_MS {
            self.failed = 0;
            self.skip = 0;
            return;
        }
        // An administrator window in front takes the input: Windows gives it
        // to no hook of a normal program. The hooks are still there.
        let front = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        let front_app = (!front.is_invalid()).then(|| crate::target::Target::of(front.0 as isize));
        if front_app
            .as_ref()
            .is_some_and(crate::target::Target::blocks_input)
        {
            return;
        }
        if self.skip > 0 {
            self.skip -= 1;
            return;
        }
        let [mouse_end, keyboard_end] = remove_hooks();
        let installed = install_hooks();
        // Publish the new handles only while this generation still owns
        // the slots; a superseded watch takes its own back out at once.
        match &installed {
            Ok((_, keyboard, mouse))
                if HOOK_GENERATION.load(Ordering::SeqCst) == self.generation =>
            {
                HOOK_PTR.store(*keyboard, Ordering::SeqCst);
                if !mouse.is_null() {
                    MOUSE_HOOK_PTR.store(*mouse, Ordering::SeqCst);
                }
            }
            Ok((_, keyboard, mouse)) => remove_own_hooks(*keyboard, *mouse),
            Err(_) => {}
        }
        // A hook that Windows removed is the case that this watch is for. A
        // hook that was still installed means input that no hook can get.
        // The line holds the data that tells the two apart.
        let gone =
            matches!(mouse_end, HookEnd::Gone(_)) || matches!(keyboard_end, HookEnd::Gone(_));
        let line_due = |limit: u64| {
            self.logged
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(limit))
        };
        if (gone && line_due(600)) || (self.failed == 0 && line_due(3600)) {
            self.logged = Some(Instant::now());
            let app = front_app.map_or_else(|| "no window".to_string(), |app| app.to_string());
            let result = match installed {
                Ok((None, _, _)) => "TDT installed the hooks again.".to_string(),
                Ok((Some(error), _, _)) => {
                    format!(
                        "TDT installed the keyboard hook again, but not the mouse hook: {error}"
                    )
                }
                Err(error) => format!("TDT could not install the hooks again: {error}"),
            };
            voice_stt_desktop::log::note(&format!(
                "The hooks got no event for input that Windows reported {unseen_ms} ms after the last hook event. \
                 Since the check before: {keys} key events, {mouse} mouse events. Keyboard hook: {keyboard_end}. \
                 Mouse hook: {mouse_end}. App in front: {app}. {result} Installs with no line before this one: {}.",
                self.unlogged
            ));
            self.unlogged = 0;
        } else {
            self.unlogged += 1;
        }
        self.failed = (self.failed + 1).min(5);
        self.skip = (1 << self.failed) - 1;
    }
}

fn key_down(vk: i32) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    // SAFETY: GetAsyncKeyState takes no pointers.
    unsafe { GetAsyncKeyState(vk) as u16 & 0x8000 != 0 }
}

/// A key or mouse button, other than the shortcut, that is down now.
///
/// A keyboard key counts only when the hook saw it go down. Some laptop
/// drivers report a key as down that never goes up, and that key would stop
/// every paste.
pub fn input_held(binding_vk: u16) -> Option<u16> {
    (1..=255u16).find(|&vk| {
        let real = is_mouse_vk(vk) || PHYSICAL_DOWN[usize::from(vk)].load(Ordering::SeqCst);
        real && !crate::keys::is_modifier(vk) && vk != binding_vk && key_down(i32::from(vk))
    })
}

pub(super) fn modifiers_down() -> (bool, bool, bool, bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU,
        VK_RSHIFT, VK_RWIN, VK_SHIFT,
    };
    let ctrl = key_down(VK_CONTROL.0 as i32)
        || key_down(VK_LCONTROL.0 as i32)
        || key_down(VK_RCONTROL.0 as i32);
    let alt =
        key_down(VK_MENU.0 as i32) || key_down(VK_LMENU.0 as i32) || key_down(VK_RMENU.0 as i32);
    let shift =
        key_down(VK_SHIFT.0 as i32) || key_down(VK_LSHIFT.0 as i32) || key_down(VK_RSHIFT.0 as i32);
    let win = key_down(VK_LWIN.0 as i32) || key_down(VK_RWIN.0 as i32);
    (ctrl, alt, shift, win)
}

fn modifiers_match(binding: HotkeyBinding) -> bool {
    let (ctrl, alt, shift, win) = modifiers_down();
    ctrl == binding.ctrl && alt == binding.alt && shift == binding.shift && win == binding.win
}

fn is_required_modifier(vk: u16, binding: HotkeyBinding) -> bool {
    (binding.ctrl && matches!(vk, 0x11 | 0xA2 | 0xA3))
        || (binding.alt && matches!(vk, 0x12 | 0xA4 | 0xA5))
        || (binding.shift && matches!(vk, 0x10 | 0xA0 | 0xA1))
        || (binding.win && matches!(vk, 0x5B | 0x5C))
}

unsafe extern "system" fn hotkey_hook_proc(
    code: i32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, WM_KEYDOWN, WM_KEYUP,
        WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    if code >= 0 {
        note_hook_event(&KEY_EVENTS);
        let kbd = *(lparam.0 as *const KBDLLHOOKSTRUCT);
        let msg = wparam.0 as u32;
        let vk = kbd.vkCode as u16;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

        // Pass on the keys that TDT sends: auto-paste types text with
        // SendInput, and that text must never start a recording or be
        // mistaken for a new shortcut. Keys that other programs send (a remap
        // tool, a remote desktop) can be the shortcut.
        // With no listener left (a failed start), every key passes on.
        if kbd.dwExtraInfo == crate::keys::OWN_INPUT || SENDER.lock().is_none() {
            return CallNextHookEx(
                HHOOK(HOOK_PTR.load(Ordering::Relaxed)),
                code,
                wparam,
                lparam,
            );
        }
        // Only keys from the keyboard count as typing by the user.
        let physical = kbd.flags & LLKHF_INJECTED != LLKHF_INJECTED;
        if physical && (is_down || is_up) {
            PHYSICAL_DOWN[(kbd.vkCode & 0xFF) as usize].store(is_down, Ordering::SeqCst);
        }

        if CAPTURE.load(Ordering::SeqCst) {
            if (is_down || is_up) && capture_key(vk, is_down, modifiers_down) {
                return LRESULT(1);
            }
        } else {
            let binding = current_binding();
            if is_down && vk == binding.vk {
                if modifiers_match(binding) {
                    start_press();
                    shortcut_went_down();
                    return LRESULT(1);
                }
                // A repeat of a press that TDT kept, after a modifier came up.
                if shortcut_repeats() {
                    return LRESULT(1);
                }
            }
            if is_down && physical {
                note_physical_key(vk, binding.vk);
            }
            if is_up && vk == binding.vk {
                // The apps did not get the key-down of a press that TDT
                // kept, so they do not get its key-up.
                let kept = SHORTCUT_DOWN.swap(false, Ordering::SeqCst);
                if PRESS_START.lock().is_some() {
                    finish_press();
                    return LRESULT(1);
                }
                if kept {
                    return LRESULT(1);
                }
            } else if is_up && is_required_modifier(vk, binding) {
                // Releasing a required modifier ends the press even if the
                // main key is still held; the later keyup of the main key is
                // then ignored on purpose (no repeat-press handling).
                finish_press();
            }
        }
    }
    CallNextHookEx(
        HHOOK(HOOK_PTR.load(Ordering::Relaxed)),
        code,
        wparam,
        lparam,
    )
}

/// Side buttons whose down event TDT swallowed. Their up event is swallowed
/// too, so an app never gets a lone up and goes Back or Forward.
static MOUSE_SWALLOWED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Only Mouse 4 and Mouse 5 events are read. All other mouse events pass on
/// at once, because this hook runs for each mouse move on the system.
unsafe extern "system" fn mouse_hook_proc(
    code: i32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, HHOOK, MSLLHOOKSTRUCT, WM_XBUTTONDOWN, WM_XBUTTONUP,
    };

    if code >= 0 {
        note_hook_event(&MOUSE_EVENTS);
    }
    let msg = wparam.0 as u32;
    if code >= 0 && (msg == WM_XBUTTONDOWN || msg == WM_XBUTTONUP) {
        let info = *(lparam.0 as *const MSLLHOOKSTRUCT);
        let vk = match info.mouseData >> 16 {
            1 => Some(VK_MOUSE4),
            2 => Some(VK_MOUSE5),
            _ => None,
        };
        // A button that another program sends can be the shortcut. TDT sends none.
        if let Some(vk) = vk.filter(|_| SENDER.lock().is_some()) {
            if handle_mouse_button(vk, msg == WM_XBUTTONDOWN) {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(
        HHOOK(MOUSE_HOOK_PTR.load(Ordering::Relaxed)),
        code,
        wparam,
        lparam,
    )
}

/// Returns true when TDT keeps the event from other apps.
fn handle_mouse_button(vk: u16, is_down: bool) -> bool {
    let bit = 1u8 << (vk - VK_MOUSE4);
    if !is_down {
        if current_binding().vk == vk {
            finish_press();
        }
        return MOUSE_SWALLOWED.fetch_and(!bit, Ordering::SeqCst) & bit != 0;
    }
    if CAPTURE.load(Ordering::SeqCst) {
        if !capture_key(vk, true, modifiers_down) {
            return false;
        }
    } else {
        let binding = current_binding();
        if vk != binding.vk || !modifiers_match(binding) {
            return false;
        }
        start_press();
    }
    MOUSE_SWALLOWED.fetch_or(bit, Ordering::SeqCst);
    true
}
