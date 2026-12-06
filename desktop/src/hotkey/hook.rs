use async_channel::{Receiver, Sender};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    PressStarted(u64),
    /// A hold came up. The `Instant` is the key-up: a hold asks the take to
    /// stop when the user lets go.
    HoldReleased {
        asked: Instant,
        generation: u64,
    },
    /// A short tap. The `Instant` is the key-down: a tap that stops a take
    /// asks to stop when the user presses it, not when the key comes up.
    Toggled(Instant),
    Captured(HotkeyBinding),
    CaptureCancelled,
    /// No key: a tray click or a click on the pill asks the UI loop to run now.
    Wake,
}

/// A press longer than this records until release instead of toggling.
const HOLD_THRESHOLD: Duration = Duration::from_millis(350);

/// A rebind request that is left unanswered stops listening for keys after
/// this long, so a forgotten capture cannot swallow the keyboard.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(6);

/// Virtual-key codes of the side mouse buttons (XBUTTON1 and XBUTTON2).
const VK_MOUSE4: u16 = 0x05;
const VK_MOUSE5: u16 = 0x06;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyBinding {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u16,
}

impl HotkeyBinding {
    pub const DEFAULT: Self = Self {
        ctrl: true,
        alt: false,
        shift: false,
        win: false,
        vk: 0xBA,
    };

    pub fn parse(raw: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut win = false;
        let mut vk = None;
        for part in raw.split('+') {
            let token = part.trim();
            if token.is_empty() {
                continue;
            }
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" | "option" => alt = true,
                "shift" => shift = true,
                "win" | "windows" | "super" | "meta" => win = true,
                other => vk = parse_vk(other),
            }
        }
        let binding = Self {
            ctrl,
            alt,
            shift,
            win,
            vk: vk?,
        };
        binding.is_valid().then_some(binding)
    }

    /// The text of the shortcut in the settings file and on the screen, such as `Ctrl+;`.
    pub fn display(self) -> String {
        self.key_labels().join("+")
    }

    /// The modifiers, then the key, each as the keycap shows it.
    pub fn key_labels(self) -> Vec<String> {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.win {
            parts.push("Win".to_string());
        }
        parts.push(vk_label(self.vk));
        parts
    }

    pub fn is_valid(self) -> bool {
        if self.vk == 0 || self.vk == 0x1B || crate::keys::is_modifier(self.vk) {
            return false;
        }
        let has_mod = self.ctrl || self.alt || self.shift || self.win;
        let is_function = (0x70..=0x87).contains(&self.vk);
        has_mod || is_function || self.is_mouse()
    }

    /// Mouse 4 and Mouse 5, the side buttons. Other mouse buttons stay free.
    pub fn is_mouse(self) -> bool {
        matches!(self.vk, VK_MOUSE4 | VK_MOUSE5)
    }
}

impl Default for HotkeyBinding {
    fn default() -> Self {
        Self::DEFAULT
    }
}

static BINDING: Mutex<HotkeyBinding> = Mutex::new(HotkeyBinding::DEFAULT);
static CAPTURE: AtomicBool = AtomicBool::new(false);
static CAPTURE_START: Mutex<Option<Instant>> = Mutex::new(None);
static PRESS_START: Mutex<Option<Instant>> = Mutex::new(None);
static SENDER: Mutex<Option<Sender<HotkeyAction>>> = Mutex::new(None);

pub fn set_binding(binding: HotkeyBinding) {
    if binding.is_valid() {
        *BINDING.lock() = binding;
        // The mark is for the key of the binding before.
        SHORTCUT_DOWN.store(false, Ordering::SeqCst);
    }
}

/// The shortcut key is down from a press that TDT kept from the apps. TDT
/// keeps the repeats of the key and its key-up from the apps too. A hold that
/// ends with the modifier up first gave the repeats of the key to the app:
/// the app got characters that the user did not type, and TDT then did not
/// type the text, because a key went down.
static SHORTCUT_DOWN: AtomicBool = AtomicBool::new(false);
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

pub fn current_binding() -> HotkeyBinding {
    *BINDING.lock()
}

pub fn begin_capture() {
    // A press was possibly still active; never leave the app thinking it is.
    if PRESS_START.lock().take().is_some() {
        send_action(hold_released());
    }
    *CAPTURE_START.lock() = Some(Instant::now());
    CAPTURE.store(true, Ordering::SeqCst);
}

pub fn end_capture() {
    *CAPTURE_START.lock() = None;
    CAPTURE.store(false, Ordering::SeqCst);
}

/// Cancel an abandoned capture from the application poll loop. Keyboard hooks
/// only run when a key changes, so relying on the hook alone would leave the
/// settings UI in capture mode forever when the user walks away.
pub fn poll_capture_timeout() {
    if CAPTURE.load(Ordering::SeqCst) && capture_expired() {
        end_capture();
        send_action(HotkeyAction::CaptureCancelled);
    }
}

fn capture_expired() -> bool {
    CAPTURE_START
        .lock()
        .is_some_and(|start| start.elapsed() >= CAPTURE_TIMEOUT)
}

/// Ends the wait of the UI loop. Its idle tick is slow, and a click must
/// not wait for it.
pub fn wake_loop() {
    send_action(HotkeyAction::Wake);
}

/// Ends a press whose key-up did not reach the hook: the lock screen or an
/// administrator window took it. Windows still knows that a modifier of the
/// shortcut is up. A shortcut with no modifier has no such sign: Windows
/// does not keep the state of a key that the hook holds back.
pub fn poll_missed_release() {
    if PRESS_START.lock().is_none() {
        return;
    }
    let binding = current_binding();
    let (ctrl, alt, shift, win) = modifiers_down();
    let released = (binding.ctrl && !ctrl)
        || (binding.alt && !alt)
        || (binding.shift && !shift)
        || (binding.win && !win);
    if released {
        finish_press();
    }
}

fn send_action(action: HotkeyAction) {
    if let Some(ref sender) = *SENDER.lock() {
        // Unbounded, so this never waits inside the hook. The receiving
        // loop wakes at once instead of at its next poll.
        let _ = sender.try_send(action);
    }
}

// The upper bits count key events. The lower 16 bits hold the latest key.
static TYPED_EVENT: AtomicU64 = AtomicU64::new(0);

pub fn typed_generation() -> u64 {
    TYPED_EVENT.load(Ordering::SeqCst) >> 16
}

pub fn note_user_typed(vk: u16) {
    let _ = TYPED_EVENT.try_update(Ordering::SeqCst, Ordering::SeqCst, |event| {
        Some(((event & !0xffff).wrapping_add(1 << 16)) | u64::from(vk))
    });
}

pub fn user_typed_since(generation: u64) -> Option<u16> {
    let event = TYPED_EVENT.load(Ordering::SeqCst);
    (event >> 16 != generation).then_some(event as u16)
}

/// Mouse buttons are 0x01 through 0x06. The shortcut key and modifiers are not typing.
fn note_physical_key(vk: u16, binding_vk: u16) {
    if vk > 0x06 && !crate::keys::is_modifier(vk) && vk != binding_vk {
        note_user_typed(vk);
    }
}

/// Keys the hook saw go down and not up. Keys that a program sent are not here.
static PHYSICAL_DOWN: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

fn is_mouse_vk(vk: u16) -> bool {
    matches!(vk, 0x01 | 0x02 | 0x04 | 0x05 | 0x06)
}

/// The shortcut went down. Key repeat sends more downs; only the first counts.
fn start_press() {
    let mut start_guard = PRESS_START.lock();
    if start_guard.is_none() {
        *start_guard = Some(Instant::now());
        send_action(HotkeyAction::PressStarted(typed_generation()));
    }
}

/// A valid capture replaces the shortcut. An invalid one, such as a lone
/// letter, ends capture instead of swallowing input until the timeout.
fn finish_capture(captured: HotkeyBinding) {
    end_capture();
    if captured.is_valid() {
        set_binding(captured);
        send_action(HotkeyAction::Captured(captured));
    } else {
        send_action(HotkeyAction::CaptureCancelled);
    }
}

fn finish_press() {
    let Some(start) = PRESS_START.lock().take() else {
        return;
    };
    let action = if start.elapsed() > HOLD_THRESHOLD {
        hold_released()
    } else {
        HotkeyAction::Toggled(start)
    };
    send_action(action);
}

fn hold_released() -> HotkeyAction {
    HotkeyAction::HoldReleased {
        asked: Instant::now(),
        generation: typed_generation(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_release_distinguishes_keys_typed_during_and_after_recording() {
        let at_press = typed_generation();
        note_user_typed(0x41);
        let HotkeyAction::HoldReleased { generation, .. } = hold_released() else {
            unreachable!();
        };
        assert_eq!(user_typed_since(at_press), Some(0x41));
        assert_eq!(user_typed_since(generation), None);

        note_user_typed(0x42);
        assert_eq!(user_typed_since(generation), Some(0x42));
    }
}

pub struct HotkeyListener {
    running: Arc<AtomicBool>,
}

impl HotkeyListener {
    pub fn start() -> Result<(Self, Receiver<HotkeyAction>), String> {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, KillTimer, SetTimer, MSG, WM_TIMER,
        };

        let (sender, receiver) = async_channel::unbounded();
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
        let running = Arc::new(AtomicBool::new(true));
        let running_thread = Arc::clone(&running);
        {
            let mut guard = SENDER.lock();
            if guard.is_some() {
                return Err("Hotkey listener is already running.".to_string());
            }
            *guard = Some(sender);
        }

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
            Ok(Ok(())) => Ok((
                Self {
                    running: running.clone(),
                },
                receiver,
            )),
            failed => {
                // A hook that installs after the timeout must not keep
                // swallowing the shortcut for a listener that is gone, and a
                // later start must not find the old sender.
                drop(Self { running });
                *SENDER.lock() = None;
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

fn modifiers_down() -> (bool, bool, bool, bool) {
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

fn binding_with_modifiers(vk: u16) -> HotkeyBinding {
    let (ctrl, alt, shift, win) = modifiers_down();
    HotkeyBinding {
        ctrl,
        alt,
        shift,
        win,
        vk,
    }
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
            if capture_expired() {
                end_capture();
                send_action(HotkeyAction::CaptureCancelled);
            } else if is_down && vk == 0x1B {
                end_capture();
                send_action(HotkeyAction::CaptureCancelled);
                return LRESULT(1);
            } else if !crate::keys::is_modifier(vk) && (is_down || is_up) {
                if is_down {
                    finish_capture(binding_with_modifiers(vk));
                }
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
        if capture_expired() {
            end_capture();
            send_action(HotkeyAction::CaptureCancelled);
            return false;
        }
        finish_capture(binding_with_modifiers(vk));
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

/// The keys whose name is not their character: the label that the keycap
/// shows, then each name that the settings file can use for the key.
const KEY_NAMES: &[(u16, &str, &[&str])] = &[
    (VK_MOUSE4, "Mouse 4", &["mouse4", "xbutton1"]),
    (VK_MOUSE5, "Mouse 5", &["mouse5", "xbutton2"]),
    (0x08, "Backspace", &["backspace"]),
    (0x09, "Tab", &["tab"]),
    (0x0D, "Enter", &["enter", "return"]),
    (0x20, "Space", &["space"]),
    (0xBA, ";", &[";", "semicolon"]),
    (0xBB, "=", &["=", "plus", "equal"]),
    (0xBC, ",", &[",", "comma"]),
    (0xBD, "-", &["-", "minus"]),
    (0xBE, ".", &[".", "period", "dot"]),
    (0xBF, "/", &["/", "slash"]),
    (0xC0, "`", &["`", "grave"]),
    (0xDB, "[", &["["]),
    (0xDC, "\\", &["\\", "backslash"]),
    (0xDD, "]", &["]"]),
    (0xDE, "'", &["'", "quote"]),
];

fn parse_vk(token: &str) -> Option<u16> {
    let lower = token.trim().to_ascii_lowercase().replace(' ', "");
    if let Some((vk, ..)) = KEY_NAMES
        .iter()
        .find(|(_, _, names)| names.contains(&lower.as_str()))
    {
        return Some(*vk);
    }
    if let Some(num) = lower.strip_prefix('f') {
        let n: u16 = num.parse().ok()?;
        if (1..=24).contains(&n) {
            return Some(0x6F + n);
        }
    }
    let mut chars = lower.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if ch.is_ascii_alphanumeric() => Some(ch.to_ascii_uppercase() as u16),
        _ => None,
    }
}

fn vk_label(vk: u16) -> String {
    if let Some((_, label, _)) = KEY_NAMES.iter().find(|(key, ..)| *key == vk) {
        return (*label).to_string();
    }
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        _ => format!("Vk{vk:02X}"),
    }
}
