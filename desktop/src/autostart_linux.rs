use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn entry_path() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|dirs| {
        dirs.config_dir()
            .join("autostart/io.github.Hi9841.TDT.desktop")
    })
}

pub fn is_enabled() -> bool {
    entry_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .is_some_and(|entry| entry_enabled(&entry))
}

pub fn set_enabled(enable: bool) -> Result<(), String> {
    let path = entry_path().ok_or("Could not find your configuration directory.")?;
    if enable {
        let exe = std::env::current_exe()
            .map_err(|error| format!("Could not locate TDT for startup: {error}"))?;
        write_entry(&path, &exe)
    } else {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("Could not disable startup: {error}")),
        }
    }
}

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn write_entry(path: &Path, exe: &Path) -> Result<(), String> {
    if !is_executable(exe) {
        return Err("Could not find an executable TDT for startup.".into());
    }
    let entry = desktop_entry(exe)?;
    let app_dir = path.parent().expect("autostart entry has a directory");
    fs::create_dir_all(app_dir)
        .and_then(|()| fs::write(path, entry))
        .map_err(|error| format!("Could not enable startup: {error}"))
}

fn desktop_entry(exe: &Path) -> Result<String, String> {
    let exe = exe
        .to_str()
        .filter(|path| !path.contains(['%', '=']) && !path.chars().any(char::is_control))
        .ok_or("Move TDT to a path with valid UTF-8 and no %, =, or control characters to enable startup.")?;
    let mut quoted = String::new();
    for character in exe.chars() {
        if matches!(character, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    // The desktop entry spec escapes twice: once for the Exec quoting
    // above, then again for the general string rules, so each
    // backslash doubles here.
    let exec = quoted.replace('\\', "\\\\");
    let try_exec = exe.replace('\\', "\\\\").replace(' ', "\\s");
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=TDT\nExec=\"{exec}\"\nTryExec={try_exec}\nTerminal=false\nIcon=io.github.Hi9841.TDT\n"
    ))
}

fn entry_enabled(entry: &str) -> bool {
    let mut has_exec = false;
    for line in entry
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
    {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match (key.trim(), value) {
            ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false") => return false,
            ("Exec", value) => has_exec = !value.is_empty(),
            ("TryExec", value) if !value.is_empty() => {
                let Some(exe) = unescape_value(value) else {
                    return false;
                };
                let exe = Path::new(&exe);
                if exe.is_absolute() && !is_executable(exe) {
                    return false;
                }
            }
            _ => {}
        }
    }
    has_exec
}

fn unescape_value(value: &str) -> Option<String> {
    let mut result = String::new();
    let mut chars = value.chars();
    while let Some(character) = chars.next() {
        result.push(if character == '\\' {
            match chars.next()? {
                '\\' => '\\',
                's' => ' ',
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                _ => return None,
            }
        } else {
            character
        });
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_executable_is_escaped_for_the_desktop_launcher() {
        let entry = desktop_entry(Path::new(r#"/home/user/TDT "portable" $`\folder/tdt"#)).unwrap();
        assert!(entry.contains(r#"Exec="/home/user/TDT \\"portable\\" \\$\\`\\\\folder/tdt""#));
        assert!(entry.contains(r#"TryExec=/home/user/TDT\s"portable"\s$`\\folder/tdt"#));
        assert!(desktop_entry(Path::new("/home/user/100%/tdt")).is_err());
    }

    #[test]
    fn reports_only_enabled_startup_entries() {
        let exe = std::env::current_exe().unwrap();
        let entry = desktop_entry(&exe).unwrap();
        assert!(entry_enabled(&entry));
        assert!(!entry_enabled(&format!("{entry}Hidden=true\n")));
        assert!(!entry_enabled(&format!(
            "{entry}X-GNOME-Autostart-enabled=false\n"
        )));
        assert!(entry_enabled(&format!(
            "{entry}[Desktop Action Extra]\nHidden=true\n"
        )));
        assert!(!entry_enabled("[Desktop Entry]\nType=Application\n"));
        let missing = exe.join("tdt");
        assert!(!entry_enabled(&desktop_entry(&missing).unwrap()));
    }

    #[test]
    #[ignore = "requires the systemd autostart generator and gio"]
    fn launches_written_autostart_entry() {
        use std::process::Command;
        use std::time::{Duration, Instant};

        let output = Command::new("mktemp").arg("-d").output().unwrap();
        assert!(output.status.success());
        let scratch = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(scratch);
        let exe = scratch.0.join("TDT portable $");
        let marker = exe.with_extension("started");
        let entry = scratch
            .0
            .join("config/autostart/io.github.Hi9841.TDT.desktop");
        fs::write(&exe, b"#!/bin/sh\ntouch \"$0.started\"\n").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        write_entry(&entry, &exe).unwrap();
        assert!(entry_enabled(&fs::read_to_string(&entry).unwrap()));
        let generated = scratch.0.join("generator");
        fs::create_dir(&generated).unwrap();
        assert!(
            Command::new("/usr/lib/systemd/user-generators/systemd-xdg-autostart-generator")
                .arg(&generated)
                .env("XDG_CONFIG_HOME", scratch.0.join("config"))
                .env("XDG_CONFIG_DIRS", scratch.0.join("system-config"))
                .status()
                .unwrap()
                .success()
        );
        assert!(
            generated
                .join(
                    "xdg-desktop-autostart.target.wants/app-io.github.Hi9841.TDT@autostart.service"
                )
                .is_file(),
            "systemd did not register the sign-in application"
        );
        assert!(Command::new("gio")
            .arg("launch")
            .arg(&entry)
            .status()
            .unwrap()
            .success());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker.is_file() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(marker.is_file(), "the desktop launcher did not execute TDT");
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!entry_enabled(&fs::read_to_string(&entry).unwrap()));
        assert!(write_entry(&entry, &exe).is_err());
    }
}
