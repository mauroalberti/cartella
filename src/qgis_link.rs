//! Link with a running QGIS through the "Cartella Link" plugin (bundled in this
//! executable): datasets are added to the open project instead of starting QGIS again.

use std::io::Write;
use std::path::{Path, PathBuf};

const PLUGIN: [(&str, &str); 3] = [
    (
        "__init__.py",
        include_str!("../qgis_plugin/cartella_link/__init__.py"),
    ),
    (
        "plugin.py",
        include_str!("../qgis_plugin/cartella_link/plugin.py"),
    ),
    (
        "metadata.txt",
        include_str!("../qgis_plugin/cartella_link/metadata.txt"),
    ),
];

/// User name, found the same way as Python's getpass.getuser() in the plugin.
fn user() -> String {
    let u = ["LOGNAME", "USER", "LNAME", "USERNAME"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .or_else(passwd_name)
        .unwrap_or_else(|| "user".into());
    let u: String = u
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if u.is_empty() {
        "user".into()
    } else {
        u
    }
}

#[cfg(unix)]
fn passwd_name() -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let uid = std::fs::metadata("/proc/self").ok()?.uid();
    let pw = std::fs::read_to_string("/etc/passwd").ok()?;
    pw.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.len() > 2 && f[2] == uid.to_string()).then(|| f[0].to_string())
    })
}

#[cfg(not(unix))]
fn passwd_name() -> Option<String> {
    None
}

/// Socket (Linux / macOS) or named pipe (Windows) of the plugin; same rule as plugin.py.
pub fn server_name() -> String {
    let name = format!("cartella-qgis-{}", user());
    if cfg!(windows) {
        format!(r"\\.\pipe\{name}")
    } else {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join(format!("{name}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

fn message(files: &[PathBuf]) -> Vec<u8> {
    let paths: Vec<String> = files
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let mut m = serde_json::json!({ "paths": paths })
        .to_string()
        .into_bytes();
    m.push(b'\n');
    m
}

/// Send the files to a running QGIS with the plugin active. Err when nobody listens.
pub fn send(files: &[PathBuf]) -> Result<(), String> {
    let msg = message(files);
    #[cfg(unix)]
    {
        let mut s =
            std::os::unix::net::UnixStream::connect(server_name()).map_err(|e| e.to_string())?;
        s.set_write_timeout(Some(std::time::Duration::from_secs(2)))
            .ok();
        s.write_all(&msg).map_err(|e| e.to_string())?;
        s.flush().ok();
        Ok(())
    }
    #[cfg(windows)]
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .open(server_name())
            .map_err(|e| e.to_string())?;
        f.write_all(&msg).map_err(|e| e.to_string())?;
        f.flush().ok();
        Ok(())
    }
}

/// QGIS user-profile plugin folders that exist on this machine (default profile).
pub fn plugin_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    let tail = Path::new("QGIS")
        .join("QGIS3")
        .join("profiles")
        .join("default")
        .join("python")
        .join("plugins");
    if cfg!(windows) {
        if let Ok(a) = std::env::var("APPDATA") {
            v.push(PathBuf::from(a).join(&tail));
        }
    } else if let Ok(h) = std::env::var("HOME") {
        let h = PathBuf::from(h);
        if cfg!(target_os = "macos") {
            v.push(h.join("Library/Application Support").join(&tail));
        } else {
            v.push(h.join(".local/share").join(&tail));
            v.push(h.join(".var/app/org.qgis.qgis/data").join(&tail));
        }
    }
    // keep folders whose QGIS profile exists (QGIS was started at least once)
    let found: Vec<PathBuf> = v
        .iter()
        .filter(|p| {
            p.parent()
                .and_then(|py| py.parent())
                .map(|pr| pr.is_dir())
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    if found.is_empty() {
        v.truncate(1);
        v
    } else {
        found
    }
}

/// Copy the plugin into every QGIS profile found. Returns the folders written.
pub fn install_plugin() -> Result<Vec<PathBuf>, String> {
    let mut done = Vec::new();
    let mut last_err = None;
    for d in plugin_dirs() {
        let dir = d.join("cartella_link");
        let r = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(&dir)?;
            for (name, body) in PLUGIN {
                std::fs::write(dir.join(name), body)?;
            }
            Ok(())
        })();
        match r {
            Ok(()) => done.push(dir),
            Err(e) => last_err = Some(format!("{}: {e}", dir.display())),
        }
    }
    if done.is_empty() {
        Err(last_err.unwrap_or_else(|| "no QGIS profile folder found".into()))
    } else {
        Ok(done)
    }
}

pub fn plugin_installed() -> bool {
    plugin_dirs()
        .iter()
        .any(|d| d.join("cartella_link").join("plugin.py").is_file())
}

#[cfg(test)]
mod tests {
    #[test]
    fn message_is_json_line() {
        let m = super::message(&[std::path::PathBuf::from("/a b/c.tif")]);
        assert!(m.ends_with(b"\n"));
        let v: serde_json::Value = serde_json::from_slice(&m[..m.len() - 1]).unwrap();
        assert_eq!(v["paths"][0], "/a b/c.tif");
    }

    /// Manual end-to-end test against a running plugin (GB_LINK_TEST=/path/file).
    #[test]
    fn send_to_plugin() {
        if let Ok(p) = std::env::var("GB_LINK_TEST") {
            super::send(&[std::path::PathBuf::from(p)]).unwrap();
        }
    }
}
