use std::path::{Path, PathBuf};

const ENTRY: &str =
    "[Desktop Entry]\nType=Application\nName=TDT\nExec=/usr/bin/tdt\nIcon=io.github.Hi9841.TDT\n";

fn entry_path() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|dirs| {
        dirs.config_dir()
            .join("autostart/io.github.Hi9841.TDT.desktop")
    })
}

pub fn is_enabled() -> bool {
    entry_path().is_some_and(|path| path.is_file())
}

pub fn set_enabled(enable: bool) -> Result<(), String> {
    let path = entry_path().ok_or("Could not find your configuration directory.")?;
    let result = if enable {
        if !Path::new("/usr/bin/tdt").is_file() {
            return Err("Install the distro package to start TDT on sign-in.".into());
        }
        let app_dir = path.parent().expect("autostart entry has a directory");
        std::fs::create_dir_all(app_dir).and_then(|()| std::fs::write(path, ENTRY))
    } else {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    };
    result.map_err(|error| error.to_string())
}
