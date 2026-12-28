//! The app that gets the dictation: its name for the log, and whether the OS
//! lets TDT type into it.

#[cfg(windows)]
mod platform {
    use crate::integrity;
    use std::fmt;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HWND};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowThreadProcessId};

    pub struct Target {
        exe: String,
        class: String,
        level: windows::core::Result<u32>,
    }

    impl Target {
        pub fn of(raw: isize) -> Self {
            let hwnd = HWND(raw as _);
            let mut class = [0u16; 128];
            let mut pid = 0u32;
            // SAFETY: both calls write into the buffers given; a stale handle makes a call fail, not misbehave.
            let (class_len, thread) = unsafe {
                (
                    GetClassNameW(hwnd, &mut class),
                    GetWindowThreadProcessId(hwnd, Some(&mut pid)),
                )
            };
            let class = String::from_utf16_lossy(&class[..class_len.max(0) as usize]);
            if thread == 0 {
                return Self {
                    exe: "?".into(),
                    class,
                    level: Err(windows::core::Error::from_win32()),
                };
            }
            // SAFETY: the process handle is closed after the two queries. `path` outlives the call that fills
            // it, and `len` holds its size.
            let (exe, level) = unsafe {
                match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                    Ok(process) => {
                        let mut path = [0u16; 512];
                        let mut len = path.len() as u32;
                        let exe = QueryFullProcessImageNameW(
                            process,
                            PROCESS_NAME_WIN32,
                            PWSTR(path.as_mut_ptr()),
                            &mut len,
                        )
                        .map(|()| String::from_utf16_lossy(&path[..len as usize]))
                        .unwrap_or_default();
                        let level = integrity::of_process(process);
                        let _ = CloseHandle(process);
                        (exe, level)
                    }
                    Err(error) => (String::new(), Err(error)),
                }
            };
            // Only the file name: the full path can hold the user name.
            let exe = exe
                .rsplit('\\')
                .next()
                .filter(|name| !name.is_empty())
                .unwrap_or("?");
            Self {
                exe: exe.to_string(),
                class,
                level,
            }
        }

        /// True when Windows drops TDT's keys for this app. Windows can refuse to
        /// tell TDT the level of an app that runs as administrator, so a denied
        /// query counts as a higher level.
        pub fn blocks_input(&self) -> bool {
            let own = integrity::own().unwrap_or(integrity::MEDIUM);
            match &self.level {
                Ok(level) => *level > own,
                Err(error) => error.code() == E_ACCESSDENIED && own < integrity::HIGH,
            }
        }
    }

    /// The windows of the remote desktop programs of Windows: Remote Desktop
    /// Connection, the Windows App, and Hyper-V.
    const REMOTE_DESKTOPS: [&str; 3] = ["mstsc.exe", "msrdc.exe", "vmconnect.exe"];

    impl Target {
        /// The app shows another computer, which has its own clipboard.
        pub fn is_remote_desktop(&self) -> bool {
            REMOTE_DESKTOPS
                .iter()
                .any(|exe| self.exe.eq_ignore_ascii_case(exe))
        }
    }

    impl fmt::Display for Target {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{} ({}, ", self.exe, self.class)?;
            match &self.level {
                Ok(level) => write!(f, "{})", integrity::name(*level)),
                Err(error) if error.code() == E_ACCESSDENIED => f.write_str("level denied)"),
                Err(_) => f.write_str("level unknown)"),
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::fmt;

    pub struct Target {
        pid: i32,
        name: String,
    }

    impl Target {
        pub fn of(raw: isize) -> Self {
            let pid = raw as i32;
            let name = app_name_for_pid(pid).unwrap_or_else(|| "?".to_string());
            Self { pid, name }
        }
    }

    impl fmt::Display for Target {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{} (pid {})", self.name, self.pid)
        }
    }

    pub fn frontmost_pid() -> Option<i32> {
        use objc2_app_kit::NSWorkspace;
        let workspace = NSWorkspace::sharedWorkspace();
        workspace
            .frontmostApplication()
            .map(|app| app.processIdentifier())
    }

    pub fn activate_pid(pid: i32) {
        use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
        if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
            #[allow(deprecated)]
            let _ =
                app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
        }
    }

    pub fn accessibility_trusted() -> bool {
        #[link(name = "ApplicationServices", kind = "framework")]
        extern "C" {
            fn AXIsProcessTrusted() -> bool;
        }
        // SAFETY: `AXIsProcessTrusted` takes no arguments and queries macOS TCC state.
        unsafe { AXIsProcessTrusted() }
    }

    fn app_name_for_pid(pid: i32) -> Option<String> {
        if pid <= 0 {
            return None;
        }
        use objc2_app_kit::NSRunningApplication;
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
        app.localizedName()
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
    }
}

pub use platform::Target;
#[cfg(target_os = "macos")]
pub use platform::{accessibility_trusted, activate_pid, frontmost_pid};
