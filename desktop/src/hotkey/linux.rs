use super::gnome;
use super::portal::{self, ShortcutRequest, ShortcutStatus};
use async_channel::Sender;
use parking_lot::Mutex;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyAction {
    Wake,
    Show,
    Toggle,
    Start,
    Stop,
    ShortcutStatus(ShortcutStatus),
}

impl HotkeyAction {
    fn from_message(message: &[u8]) -> Option<Self> {
        match message {
            b"--show" => Some(Self::Show),
            b"--toggle" => Some(Self::Toggle),
            b"--start" => Some(Self::Start),
            b"--stop" => Some(Self::Stop),
            _ => None,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyBinding;

impl HotkeyBinding {
    pub const DEFAULT: Self = Self;

    pub fn display(self) -> String {
        "desktop shortcut".into()
    }

    pub fn key_labels(self) -> Vec<String> {
        vec![self.display()]
    }
}

static LISTENER: Mutex<Option<UnixDatagram>> = Mutex::new(None);
static EVENTS: Mutex<Option<Sender<HotkeyAction>>> = Mutex::new(None);
static PORTAL: Mutex<Option<Sender<ShortcutRequest>>> = Mutex::new(None);

pub const APP_ID: &str = "io.github.Hi9841.TDT";

pub fn request_shortcut(request: ShortcutRequest) -> bool {
    PORTAL
        .lock()
        .as_ref()
        .is_some_and(|sender| sender.try_send(request).is_ok())
}

pub fn wake_loop() {
    if let Some(sender) = EVENTS.lock().as_ref() {
        let _ = sender.try_send(HotkeyAction::Wake);
    }
}

pub struct InstanceGuard {
    _lock: File,
    socket_path: PathBuf,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket_path);
    }
}

pub fn claim_instance() -> io::Result<Option<InstanceGuard>> {
    let socket_path = socket_path()?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(socket_path.with_extension("lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            send(&socket_path, b"--show")?;
            return Ok(None);
        }
        Err(TryLockError::Error(error)) => return Err(error),
    }
    match fs::remove_file(&socket_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    *LISTENER.lock() = Some(UnixDatagram::bind(&socket_path)?);
    Ok(Some(InstanceGuard {
        _lock: lock,
        socket_path,
    }))
}

fn socket_path() -> io::Result<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| {
            path.is_absolute()
                && path.metadata().is_ok_and(|metadata| {
                    metadata.is_dir() && metadata.permissions().mode() & 0o077 == 0
                })
        })
        .map(|dir| dir.join(format!("{APP_ID}.sock")))
        .ok_or_else(|| {
            io::Error::other("Start TDT from a desktop session with a private XDG_RUNTIME_DIR.")
        })
}

fn send(path: &Path, message: &[u8]) -> io::Result<()> {
    let socket = UnixDatagram::unbound()?;
    socket.set_nonblocking(true)?;
    socket.send_to(message, path).map(|_| ())
}

pub fn handle_cli() -> bool {
    let mut args = std::env::args_os().skip(1);
    let Some(arg) = args.next() else {
        return false;
    };
    let arg = arg.to_string_lossy();
    if args.next().is_some() {
        eprintln!("Usage: tdt [--show | --toggle | --start | --stop | --version]");
        std::process::exit(2);
    }
    match arg.as_ref() {
        "--version" => println!("TDT {}", env!("CARGO_PKG_VERSION")),
        "--help" | "-h" => println!(
            "Usage: tdt [--show | --toggle | --start | --stop | --version]\n\
             Launch TDT without arguments. The shortcut commands control an open TDT window."
        ),
        _ if HotkeyAction::from_message(arg.as_bytes()).is_some() => {
            if let Err(error) = socket_path().and_then(|path| send(&path, arg.as_bytes())) {
                eprintln!("Could not reach TDT. Open TDT in this desktop session first. {error}");
                std::process::exit(1);
            }
        }
        _ => {
            eprintln!("Unknown option: {arg}. Use tdt --help.");
            std::process::exit(2);
        }
    }
    true
}

pub struct HotkeyListener;

impl HotkeyListener {
    pub fn start(
        restore_shortcut: bool,
        coordinator: crossbeam_channel::Sender<crate::CoordEvent>,
    ) -> Result<Self, String> {
        let socket = LISTENER.lock().take().ok_or("No TDT shortcut listener.")?;
        let (sender, receiver) = async_channel::bounded(64);
        // The portal awaits channel closure to release its D-Bus session.
        std::thread::Builder::new()
            .name("tdt-hotkey-bridge".into())
            .spawn(move || {
                while let Ok(action) = receiver.recv_blocking() {
                    if coordinator.send(crate::CoordEvent::Hotkey(action)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        let commands = sender.clone();
        std::thread::Builder::new()
            .name("tdt-shortcuts".into())
            .spawn(move || {
                let mut message = [0; 32];
                while let Ok(len) = socket.recv(&mut message) {
                    if let Some(action) = HotkeyAction::from_message(&message[..len]) {
                        if commands.send_blocking(action).is_err() {
                            break;
                        }
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        match start_shortcut_backend(sender.clone(), restore_shortcut) {
            Ok(backend) => *PORTAL.lock() = Some(backend),
            Err(error) => {
                voice_stt_desktop::log::note(&format!(
                    "Could not start the shortcut backend: {error}"
                ));
                let _ = sender.try_send(HotkeyAction::ShortcutStatus(ShortcutStatus::Unavailable));
            }
        }
        *EVENTS.lock() = Some(sender);
        Ok(Self)
    }
}

fn start_shortcut_backend(
    events: Sender<HotkeyAction>,
    restore_shortcut: bool,
) -> io::Result<Sender<ShortcutRequest>> {
    if gnome::is_available() {
        let (requests, receiver) = async_channel::bounded(4);
        std::thread::Builder::new()
            .name("tdt-gnome-shortcuts".into())
            .spawn(move || {
                let (mut current, initial_error) = match gnome::read_current() {
                    Ok(binding) => (binding, None),
                    Err(error) => {
                        voice_stt_desktop::log::note(&format!(
                            "Could not read GNOME shortcut: {error}"
                        ));
                        (None, Some(error))
                    }
                };
                if events
                    .send_blocking(HotkeyAction::ShortcutStatus(ShortcutStatus::Gnome {
                        binding: current.clone(),
                        error: initial_error,
                    }))
                    .is_err()
                {
                    return;
                }
                while let Ok(request) = receiver.recv_blocking() {
                    let error = match request {
                        ShortcutRequest::SetGnome(binding) => match gnome::apply_shortcut(&binding)
                        {
                            Ok(()) => {
                                current = Some(binding);
                                None
                            }
                            Err(error) => {
                                voice_stt_desktop::log::note(&format!(
                                    "Could not set GNOME shortcut: {error}"
                                ));
                                Some(error)
                            }
                        },
                        ShortcutRequest::DisableGnome => match gnome::disable_shortcut() {
                            Ok(()) => {
                                current = None;
                                None
                            }
                            Err(error) => {
                                voice_stt_desktop::log::note(&format!(
                                    "Could not disable GNOME shortcut: {error}"
                                ));
                                Some(error)
                            }
                        },
                        _ => continue,
                    };
                    if events
                        .send_blocking(HotkeyAction::ShortcutStatus(ShortcutStatus::Gnome {
                            binding: current.clone(),
                            error,
                        }))
                        .is_err()
                    {
                        break;
                    }
                }
            })?;
        return Ok(requests);
    }
    portal::start(events, restore_shortcut)
}

impl Drop for HotkeyListener {
    fn drop(&mut self) {
        if let Some(sender) = PORTAL.lock().take() {
            sender.close();
        }
        if let Some(sender) = EVENTS.lock().take() {
            sender.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_commands_are_exact() {
        assert_eq!(
            HotkeyAction::from_message(b"--start"),
            Some(HotkeyAction::Start)
        );
        assert_eq!(
            HotkeyAction::from_message(b"--stop"),
            Some(HotkeyAction::Stop)
        );
        assert_eq!(
            HotkeyAction::from_message(b"--toggle"),
            Some(HotkeyAction::Toggle)
        );
        assert_eq!(HotkeyAction::from_message(b"--stop\0"), None);
    }
}
