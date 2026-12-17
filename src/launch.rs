//! Open files with their default application (QGIS, editors, …) in a clean environment.
//!
//! On Linux Cartella is often started from a terminal with a conda / Python environment
//! active. Passing that environment on to QGIS breaks it (wrong Python, sip / PyQt, PROJ
//! and GDAL data from another installation). We remove those variables for child processes.

use std::path::Path;

#[cfg(windows)]
pub fn open_path(p: &Path) -> std::io::Result<()> {
    open::that_detached(p)
}

#[cfg(not(windows))]
pub fn open_path(p: &Path) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    let mut last_err = None;
    for mut cmd in open::commands(p) {
        sanitize(&mut cmd);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd.process_group(0); // detach from our process group (closing Cartella won't close QGIS)
        match cmd.spawn() {
            Ok(_) => return Ok(()),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("no application found to open this file")))
}

#[cfg(not(windows))]
fn is_env_path(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.contains("conda")
        || l.contains("mamba")
        || l.contains("miniforge")
        || l.contains("/.venv")
        || l.contains("/venv/")
}

/// Variables that always describe *our* runtime and never help another program.
#[cfg(not(windows))]
const ALWAYS_DROP: &[&str] = &[
    "PYTHONPATH",
    "PYTHONHOME",
    "PYTHONSTARTUP",
    "PYTHONEXECUTABLE",
    "VIRTUAL_ENV",
    "LD_LIBRARY_PATH",
    "LD_PRELOAD",
    "QT_PLUGIN_PATH",
    "QT_QPA_PLATFORM_PLUGIN_PATH",
    "QML2_IMPORT_PATH",
];

#[cfg(not(windows))]
pub fn sanitize(cmd: &mut std::process::Command) {
    for k in ALWAYS_DROP {
        cmd.env_remove(k);
    }
    for (k, v) in std::env::vars() {
        if k.starts_with("CONDA")
            || k.starts_with("_CE_")
            || k.starts_with("_CONDA")
            || k.starts_with("MAMBA")
        {
            cmd.env_remove(&k);
        } else if matches!(
            k.as_str(),
            "PATH" | "XDG_DATA_DIRS" | "MANPATH" | "PKG_CONFIG_PATH"
        ) {
            let kept: Vec<&str> = v
                .split(':')
                .filter(|e| !e.is_empty() && !is_env_path(e))
                .collect();
            cmd.env(&k, kept.join(":"));
        } else if is_env_path(&v) {
            // GDAL_DATA, PROJ_LIB/PROJ_DATA, SSL_CERT_FILE, GSETTINGS_SCHEMA_DIR … pointing into conda/venv
            cmd.env_remove(&k);
        }
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    #[test]
    fn strips_conda() {
        std::env::set_var("PATH", "/opt/miniconda3/bin:/usr/bin:/bin");
        std::env::set_var("GDAL_DATA", "/opt/miniconda3/share/gdal");
        std::env::set_var("PYTHONPATH", "/home/x/lib");
        let mut c = std::process::Command::new("env");
        super::sanitize(&mut c);
        let envs: Vec<(String, Option<String>)> = c
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert!(envs.contains(&("PATH".into(), Some("/usr/bin:/bin".into()))));
        assert!(envs.contains(&("GDAL_DATA".into(), None)));
        assert!(envs.contains(&("PYTHONPATH".into(), None)));
    }
}

// ---------------------------------------------------------------- QGIS

use std::path::PathBuf;

use crate::scan::{ext_of, Item, Kind};

#[derive(Clone, Debug, PartialEq)]
pub enum Qgis {
    Exe(PathBuf),
    /// Windows `.bat` launcher (OSGeo4W)
    Bat(PathBuf),
    /// Flatpak application id
    Flatpak(String),
}

impl Qgis {
    pub fn describe(&self) -> String {
        match self {
            Qgis::Exe(p) | Qgis::Bat(p) => p.to_string_lossy().into_owned(),
            Qgis::Flatpak(id) => format!("flatpak {id}"),
        }
    }
}

/// Files that open in QGIS on Enter / double-click (when the option is on).
pub fn qgis_default(it: &Item) -> bool {
    let ext = ext_of(&it.path);
    match it.kind {
        Kind::Shapefile | Kind::GeoPackage | Kind::Vector | Kind::FileGdb => true,
        Kind::Raster => !matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp"
        ),
        Kind::Project => ext == "qgs" || ext == "qgz",
        Kind::PointCloud => true,
        _ => false,
    }
}

/// Files QGIS can open at all (offered in the context menu).
pub fn qgis_can_open(it: &Item) -> bool {
    let ext = ext_of(&it.path);
    qgis_default(it)
        || matches!(it.kind, Kind::Raster | Kind::Table)
        || matches!(
            ext.as_str(),
            "las" | "laz" | "csv" | "txt" | "xyz" | "kmz" | "sqlite"
        )
}

fn exists_file(p: &Path) -> bool {
    p.is_file()
}

/// Find QGIS. `custom` (from the settings) wins when it points to an existing file.
pub fn find_qgis(custom: &str) -> Option<Qgis> {
    let custom = custom.trim().trim_matches('"');
    if !custom.is_empty() {
        let p = PathBuf::from(custom);
        if exists_file(&p) {
            let is_bat = ext_of(&p) == "bat" || ext_of(&p) == "cmd";
            return Some(if is_bat { Qgis::Bat(p) } else { Qgis::Exe(p) });
        }
        if let Some(id) = custom.strip_prefix("flatpak ") {
            return Some(Qgis::Flatpak(id.trim().to_string()));
        }
    }
    find_qgis_auto()
}

#[cfg(not(windows))]
fn find_qgis_auto() -> Option<Qgis> {
    for p in [
        "/usr/bin/qgis",
        "/usr/local/bin/qgis",
        "/opt/qgis/bin/qgis",
        "/snap/bin/qgis",
    ] {
        if exists_file(Path::new(p)) {
            return Some(Qgis::Exe(PathBuf::from(p)));
        }
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(':').filter(|d| !is_env_path(d)) {
            let p = Path::new(dir).join("qgis");
            if exists_file(&p) {
                return Some(Qgis::Exe(p));
            }
        }
    }
    let home = std::env::var("HOME").unwrap_or_default();
    for base in [
        "/var/lib/flatpak/app".to_string(),
        format!("{home}/.local/share/flatpak/app"),
    ] {
        if Path::new(&base).join("org.qgis.qgis").is_dir() {
            return Some(Qgis::Flatpak("org.qgis.qgis".into()));
        }
    }
    if cfg!(target_os = "macos") {
        let p = Path::new("/Applications/QGIS.app/Contents/MacOS/QGIS");
        if exists_file(p) {
            return Some(Qgis::Exe(p.to_path_buf()));
        }
    }
    None
}

#[cfg(windows)]
fn find_qgis_auto() -> Option<Qgis> {
    let mut bases: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Ok(v) = std::env::var(var) {
            bases.push(PathBuf::from(v));
        }
    }
    if let Ok(v) = std::env::var("LOCALAPPDATA") {
        bases.push(PathBuf::from(v).join("Programs"));
    }
    // Standalone installers: "C:\Program Files\QGIS 3.40.1\bin\qgis-ltr-bin.exe" (newest first)
    for base in &bases {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(base)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .to_uppercase()
                            .starts_with("QGIS")
                    })
                    .map(|e| e.path())
                    .collect()
            })
            .unwrap_or_default();
        dirs.sort_by(|a, b| crate::paths::natural_cmp(&b.to_string_lossy(), &a.to_string_lossy()));
        for d in dirs {
            for exe in ["qgis-ltr-bin.exe", "qgis-bin.exe"] {
                let p = d.join("bin").join(exe);
                if exists_file(&p) {
                    return Some(Qgis::Exe(p));
                }
            }
        }
    }
    // OSGeo4W
    for root in [r"C:\OSGeo4W", r"C:\OSGeo4W64", r"C:\Program Files\OSGeo4W"] {
        let bin = Path::new(root).join("bin");
        for exe in ["qgis-ltr-bin.exe", "qgis-bin.exe"] {
            let p = bin.join(exe);
            if exists_file(&p) {
                return Some(Qgis::Exe(p));
            }
        }
        for bat in ["qgis-ltr.bat", "qgis.bat"] {
            let p = bin.join(bat);
            if exists_file(&p) {
                return Some(Qgis::Bat(p));
            }
        }
    }
    None
}

/// Start one QGIS instance with all the given files loaded as layers.
pub fn open_in_qgis(q: &Qgis, files: &[PathBuf]) -> std::io::Result<()> {
    let args: Vec<std::ffi::OsString> = files.iter().map(|f| f.as_os_str().to_owned()).collect();
    spawn(q, &args)
}

fn command(q: &Qgis) -> std::process::Command {
    use std::process::Command;
    match q {
        Qgis::Exe(p) | Qgis::Bat(p) => Command::new(p),
        Qgis::Flatpak(id) => {
            let mut c = Command::new("flatpak");
            c.arg("run").arg(id);
            c
        }
    }
}

/// Run a launcher and wait for it (GRASS --exec steps); Err carries the last stderr lines.
pub fn run_wait(q: &Qgis, args: &[std::ffi::OsString]) -> Result<(), String> {
    use std::process::Stdio;
    let mut cmd = command(q);
    cmd.args(args).stdin(Stdio::null());
    #[cfg(not(windows))]
    sanitize(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().filter(|l| !l.trim().is_empty()).collect();
        Err(tail[tail.len().saturating_sub(3)..].join(" · "))
    }
}

/// Start a launcher detached from Cartella.
pub fn spawn(q: &Qgis, args: &[std::ffi::OsString]) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut cmd = match q {
        Qgis::Exe(p) => Command::new(p),
        Qgis::Flatpak(id) => {
            let mut c = Command::new("flatpak");
            c.arg("run").arg(id);
            c
        }
        Qgis::Bat(p) => {
            let mut c = Command::new("cmd");
            c.arg("/C").arg(p);
            c
        }
    };
    cmd.args(args);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(not(windows))]
    {
        use std::os::unix::process::CommandExt;
        sanitize(&mut cmd);
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(if matches!(q, Qgis::Bat(_)) {
            CREATE_NO_WINDOW
        } else {
            DETACHED_PROCESS
        });
        if let Qgis::Exe(p) | Qgis::Bat(p) = q {
            if let Some(bin) = p.parent() {
                cmd.current_dir(bin);
            }
        }
    }
    cmd.spawn().map(|_| ())
}
