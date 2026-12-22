//! What Waydrop asks the system for.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use waydrop_service::Kind;
use zbus::{blocking::{Connection, Proxy}, zvariant::Value};

/// This computer's name, as it's shown on the phone.
pub fn name() -> String {
    let pretty = fs::read_to_string("/etc/machine-info").ok().and_then(|info| {
        let line = info.lines().find_map(|line| line.strip_prefix("PRETTY_HOSTNAME="))?;
        Some(line.trim_matches('"').to_string())
    });
    let name = pretty.or_else(|| fs::read_to_string("/etc/hostname").ok()).unwrap_or_default();
    match name.trim() {
        "" => "Computer".into(),
        name => name.into(),
    }
}

pub fn kind() -> Kind {
    let has_battery = fs::read_dir("/sys/class/power_supply")
        .is_ok_and(|all| all.flatten().any(|supply| supply.file_name().to_string_lossy().starts_with("BAT")));
    if has_battery { Kind::Laptop } else { Kind::Desktop }
}

fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| "/".into())
}

pub fn downloads() -> PathBuf {
    let said = Command::new("xdg-user-dir").arg("DOWNLOAD").output().ok().and_then(|said| String::from_utf8(said.stdout).ok());
    match said.as_deref().map(str::trim) {
        // It says the home folder where there's none for downloads.
        Some(folder) if !folder.is_empty() && Path::new(folder) != home() => folder.into(),
        _ => home().join("Downloads"),
    }
}

/// Where Waydrop's own files are.
pub fn keys() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|path| path.is_absolute()).unwrap_or_else(|| home().join(".local/share")).join("waydrop")
}

pub fn open(path: &Path) {
    if let Ok(mut opener) = Command::new("xdg-open").arg(path).spawn() {
        std::thread::spawn(move || opener.wait());
    }
}

pub fn show_in_folder(path: &Path) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let asked = Connection::session().and_then(|bus| {
            let what = Some("org.freedesktop.FileManager1");
            bus.call_method(what, "/org/freedesktop/FileManager1", what, "ShowItems", &(vec![address(&path)], "")).map(drop)
        });
        if asked.is_err()
            && let Some(folder) = path.parent()
        {
            open(folder);
        }
    });
}

/// A path as a "file:" address.
fn address(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut address = String::from("file://");
    for byte in path.as_os_str().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => address.push(*byte as char),
            byte => address += &format!("%{byte:02X}"),
        }
    }
    address
}

/// Says that something arrived, with ways to go to it.
pub fn arrived(title: String, about: String, file: Option<PathBuf>, picture: bool) {
    std::thread::spawn(move || notify(&title, &about, file.as_deref(), picture));
}

fn notify(title: &str, about: &str, file: Option<&Path>, picture: bool) -> zbus::Result<()> {
    let bus = Connection::session()?;
    let what = "org.freedesktop.Notifications";
    let notes = Proxy::new(&bus, what, "/org/freedesktop/Notifications", what)?;
    let presses = notes.receive_signal("ActionInvoked")?;
    let closed = notes.receive_signal("NotificationClosed")?;
    let mut hints = HashMap::from([("desktop-entry", Value::from("waydrop"))]);
    if picture && let Some(file) = file {
        hints.insert("image-path", Value::from(address(file)));
    }
    let actions: &[&str] = if file.is_some() { &["default", "Open", "open", "Open", "folder", "Show in folder"] } else { &[] };
    let id: u32 = notes.call("Notify", &("Waydrop", 0u32, "waydrop", title, about, actions, hints, -1i32))?;
    let Some(file) = file.map(Path::to_path_buf) else { return Ok(()) };
    // Until it's gone, whichever way that comes.
    std::thread::spawn(move || {
        for press in presses {
            if let Ok((pressed, action)) = press.body().deserialize::<(u32, String)>()
                && pressed == id
            {
                if action == "folder" { show_in_folder(&file) } else { open(&file) }
                break;
            }
        }
    });
    for close in closed {
        if close.body().deserialize::<(u32, u32)>().is_ok_and(|(closed, _)| closed == id) {
            // A press comes just before or after it.
            std::thread::sleep(std::time::Duration::from_secs(1));
            break;
        }
    }
    bus.close()
}
