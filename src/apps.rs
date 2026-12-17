//! Other desktop GIS that datasets can be opened in: RustGIS, SAGA GIS, GRASS GIS.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::launch::{self, Qgis as Launcher};
use crate::scan::{ext_of, Item, Kind};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExtApp {
    RustGis,
    Saga,
    Grass,
}

impl ExtApp {
    pub const ALL: [ExtApp; 3] = [ExtApp::RustGis, ExtApp::Saga, ExtApp::Grass];

    pub fn name(self) -> &'static str {
        match self {
            ExtApp::RustGis => "RustGIS",
            ExtApp::Saga => "SAGA GIS",
            ExtApp::Grass => "GRASS GIS",
        }
    }

    pub fn can_open(self, it: &Item) -> bool {
        let ext = ext_of(&it.path);
        match it.kind {
            Kind::Shapefile | Kind::GeoPackage => true,
            Kind::Vector => self != ExtApp::Saga || ext != "parquet",
            Kind::Raster => !matches!(
                ext.as_str(),
                "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp"
            ),
            Kind::Project => self == ExtApp::RustGis && ext == "rgis",
            _ => false,
        }
    }
}

fn is_file(p: &Path) -> bool {
    p.is_file()
}

/// Executable `name` on PATH (conda / venv folders skipped).
fn which(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let d = dir.to_string_lossy().to_lowercase();
        if d.contains("conda") || d.contains("mamba") || d.contains("venv") {
            continue;
        }
        for n in names {
            let p = dir.join(n);
            if is_file(&p) {
                return Some(p);
            }
        }
    }
    None
}

#[cfg_attr(not(windows), allow(dead_code))]
/// Sub-folders of `base` whose name starts with `prefix` (case-insensitive), newest name first.
fn dirs_starting(base: &Path, prefix: &str) -> Vec<PathBuf> {
    let pre = prefix.to_lowercase();
    let mut v: Vec<PathBuf> = std::fs::read_dir(base)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .to_lowercase()
                        .starts_with(&pre)
                })
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| crate::paths::natural_cmp(&b.to_string_lossy(), &a.to_string_lossy()));
    v
}

fn launcher_for(p: PathBuf) -> Launcher {
    let e = ext_of(&p);
    if e == "bat" || e == "cmd" {
        Launcher::Bat(p)
    } else {
        Launcher::Exe(p)
    }
}

#[cfg(windows)]
fn program_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    for var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Ok(p) = std::env::var(var) {
            v.push(PathBuf::from(p));
        }
    }
    if let Ok(p) = std::env::var("LOCALAPPDATA") {
        v.push(PathBuf::from(p).join("Programs"));
    }
    v.push(PathBuf::from(r"C:\"));
    v
}

/// Find the application; `custom` (settings) wins when it is an existing file.
pub fn find(app: ExtApp, custom: &str) -> Option<Launcher> {
    let c = custom.trim().trim_matches('"');
    if !c.is_empty() && is_file(Path::new(c)) {
        return Some(launcher_for(PathBuf::from(c)));
    }
    find_auto(app).map(launcher_for)
}

#[cfg(not(windows))]
fn find_auto(app: ExtApp) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    match app {
        ExtApp::RustGis => {
            for p in [
                "/usr/bin/rustgis",
                "/usr/local/bin/rustgis",
                "/opt/RustGIS/rustgis",
                "/opt/rustgis/rustgis",
            ] {
                if is_file(Path::new(p)) {
                    return Some(PathBuf::from(p));
                }
            }
            if let Some(p) = which(&["rustgis", "RustGIS"]) {
                return Some(p);
            }
            if cfg!(target_os = "macos") {
                let p = Path::new("/Applications/RustGIS.app/Contents/MacOS/rustgis");
                if is_file(p) {
                    return Some(p.to_path_buf());
                }
            }
            // AppImage in the usual places
            for d in [
                "Applications",
                "apps",
                "bin",
                "Downloads",
                ".local/bin",
                "Scaricati",
            ] {
                if let Ok(rd) = std::fs::read_dir(home.join(d)) {
                    for e in rd.flatten() {
                        let n = e.file_name().to_string_lossy().to_lowercase();
                        if n.starts_with("rustgis") && n.ends_with(".appimage") {
                            return Some(e.path());
                        }
                    }
                }
            }
            None
        }
        ExtApp::Saga => {
            for p in ["/usr/bin/saga_gui", "/usr/local/bin/saga_gui"] {
                if is_file(Path::new(p)) {
                    return Some(PathBuf::from(p));
                }
            }
            which(&["saga_gui"]).or_else(|| {
                let p = Path::new("/Applications/SAGA.app/Contents/MacOS/saga_gui");
                is_file(p).then(|| p.to_path_buf())
            })
        }
        ExtApp::Grass => {
            let names = [
                "grass", "grass85", "grass84", "grass83", "grass82", "grass80", "grass78",
            ];
            for n in names {
                for d in ["/usr/bin", "/usr/local/bin"] {
                    let p = Path::new(d).join(n);
                    if is_file(&p) {
                        return Some(p);
                    }
                }
            }
            which(&names)
        }
    }
}

#[cfg(windows)]
fn find_auto(app: ExtApp) -> Option<PathBuf> {
    let osgeo = [r"C:\OSGeo4W", r"C:\OSGeo4W64", r"C:\Program Files\OSGeo4W"];
    match app {
        ExtApp::RustGis => {
            for b in program_dirs() {
                let p = b.join("RustGIS").join("rustgis.exe");
                if is_file(&p) {
                    return Some(p);
                }
            }
            which(&["rustgis.exe"])
        }
        ExtApp::Saga => {
            for b in program_dirs() {
                for d in dirs_starting(&b, "saga") {
                    let p = d.join("saga_gui.exe");
                    if is_file(&p) {
                        return Some(p);
                    }
                }
            }
            for r in osgeo {
                let p = Path::new(r).join(r"apps\saga\saga_gui.exe");
                if is_file(&p) {
                    return Some(p);
                }
            }
            which(&["saga_gui.exe"])
        }
        ExtApp::Grass => {
            for b in program_dirs() {
                for d in dirs_starting(&b, "grass gis") {
                    for n in [
                        "grass85.bat",
                        "grass84.bat",
                        "grass83.bat",
                        "grass82.bat",
                        "grass.bat",
                    ] {
                        let p = d.join(n);
                        if is_file(&p) {
                            return Some(p);
                        }
                    }
                }
            }
            for r in osgeo {
                for n in [
                    "grass85.bat",
                    "grass84.bat",
                    "grass83.bat",
                    "grass82.bat",
                    "grass.bat",
                ] {
                    let p = Path::new(r).join("bin").join(n);
                    if is_file(&p) {
                        return Some(p);
                    }
                }
            }
            None
        }
    }
}

fn os(s: impl Into<OsString>) -> OsString {
    s.into()
}

/// GRASS map name from a file name: letters, digits and underscores, starting with a letter.
fn grass_name(p: &Path) -> String {
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "map".into());
    let mut n: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if !n.starts_with(|c: char| c.is_ascii_alphabetic()) {
        n.insert_str(0, "m_");
    }
    n
}

/// GRASS database folder: ~/grassdata (created if missing).
fn grass_db() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut db = home.join("grassdata");
    if cfg!(windows) {
        let docs = home.join("Documents").join("grassdata");
        if docs.is_dir() {
            db = docs;
        }
    }
    db
}

/// Open datasets: RustGIS and SAGA start with the files; GRASS imports them into the
/// project "cartella_<name>" (created from the first file's CRS) and opens its GUI.
/// Runs synchronously (call it from a background thread). Returns a status message.
pub fn open(app: ExtApp, l: &Launcher, items: &[(PathBuf, bool)]) -> Result<String, String> {
    if items.is_empty() {
        return Err("nothing to open".into());
    }
    match app {
        ExtApp::RustGis | ExtApp::Saga => {
            let args: Vec<OsString> = items.iter().map(|(p, _)| os(p.as_os_str())).collect();
            launch::spawn(l, &args).map_err(|e| e.to_string())?;
            Ok(format!("Opening in {}…", app.name()))
        }
        ExtApp::Grass => {
            let db = grass_db();
            std::fs::create_dir_all(&db).map_err(|e| format!("{}: {e}", db.display()))?;
            let project = db.join(format!(
                "cartella_{}",
                grass_name(&items[0].0).to_lowercase()
            ));
            if !project.join("PERMANENT").is_dir() {
                launch::run_wait(
                    l,
                    &[
                        os("-c"),
                        os(items[0].0.as_os_str()),
                        os("-e"),
                        os(project.as_os_str()),
                    ],
                )
                .map_err(|e| format!("GRASS could not create the project: {e}"))?;
            }
            let mapset = project.join("PERMANENT");
            let mut imported = Vec::new();
            for (p, raster) in items {
                let name = grass_name(p);
                let tool = if *raster { "r.import" } else { "v.import" };
                launch::run_wait(
                    l,
                    &[
                        os(mapset.as_os_str()),
                        os("--exec"),
                        os(tool),
                        os(format!("input={}", p.to_string_lossy())),
                        os(format!("output={name}")),
                        os("--overwrite"),
                    ],
                )
                .map_err(|e| format!("{tool} failed for {}: {e}", p.display()))?;
                imported.push(name);
            }
            launch::spawn(l, &[os("--gui"), os(mapset.as_os_str())]).map_err(|e| e.to_string())?;
            Ok(format!(
                "Imported {} into GRASS project {} — opening GRASS GIS",
                imported.join(", "),
                project.display()
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn grass_names() {
        assert_eq!(
            super::grass_name(std::path::Path::new("/a/2020 dem-v1.tif")),
            "m_2020_dem_v1"
        );
        assert_eq!(
            super::grass_name(std::path::Path::new("faglie.shp")),
            "faglie"
        );
    }
}

#[cfg(test)]
mod grass_flow {
    #[test]
    fn fake_grass() {
        let Ok(g) = std::env::var("FAKE_GRASS") else {
            return;
        };
        let l = crate::launch::Qgis::Exe(g.into());
        let m = super::open(
            super::ExtApp::Grass,
            &l,
            &[
                ("/data/dem 1.tif".into(), true),
                ("/data/faglie.shp".into(), false),
            ],
        )
        .unwrap();
        println!("{m}");
    }
}
