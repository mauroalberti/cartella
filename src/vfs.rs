//! Browsing inside zip archives.
//!
//! A path such as `/data/delivery.zip/rasters/dem.tif` is a *virtual* path: the part up
//! to the archive is a real file, the rest is a member of the archive. Folders inside
//! the archive are listed straight from its central directory (nothing is extracted);
//! a dataset is extracted on demand, with its sidecars, into a cache folder, and the
//! metadata readers then work on the extracted copy. QGIS gets `/vsizip/` paths.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::meta::FolderInfo;
use crate::scan::{ext_of, Item, Kind, RawEntry};

/// Archive members above this size are not extracted for metadata and previews.
pub const MAX_EXTRACT: u64 = 4 << 30;

/// Split a path into (archive file, member path inside it, '/'-separated).
/// The member path is empty for the archive itself. None for ordinary paths.
pub fn split(p: &Path) -> Option<(PathBuf, String)> {
    if !p.to_string_lossy().to_ascii_lowercase().contains(".zip") {
        return None;
    }
    let mut cur = p;
    let mut rest: Vec<String> = Vec::new();
    loop {
        if ext_of(cur) == "zip" && cur.is_file() {
            rest.reverse();
            return Some((cur.to_path_buf(), rest.join("/")));
        }
        rest.push(cur.file_name()?.to_string_lossy().into_owned());
        cur = cur.parent()?;
    }
}

/// True for a path strictly inside an archive.
pub fn inside(p: &Path) -> bool {
    split(p).map(|(_, m)| !m.is_empty()).unwrap_or(false)
}

/// A zip file that can be opened as a folder (not one nested inside another archive).
pub fn is_browsable_zip(it: &Item) -> bool {
    it.kind == Kind::Archive && !it.is_dir && ext_of(&it.path) == "zip" && !inside(&it.path)
}

/// The real file system path that contains `p` (the archive for virtual paths).
pub fn outer(p: &Path) -> PathBuf {
    match split(p) {
        Some((zip, m)) if !m.is_empty() => zip,
        _ => p.to_path_buf(),
    }
}

/// `/vsizip/` form of a virtual path (GDAL, OGR and QGIS read it in place).
/// A `|layername=…` suffix on the last component is kept.
pub fn vsi(p: &Path) -> Option<PathBuf> {
    let (zip, m) = split(p)?;
    if m.is_empty() {
        return None;
    }
    Some(PathBuf::from(format!("/vsizip/{}/{m}", zip.display())))
}

struct Member {
    index: usize,
    name: String, // '/'-separated, no leading '/', no trailing '/' for files
    dir: bool,
    size: u64,
    modified: Option<SystemTime>,
}

fn open(zip: &Path) -> Result<zip::ZipArchive<std::io::BufReader<std::fs::File>>, String> {
    let f = std::fs::File::open(zip).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(|e| format!("not a readable zip: {e}"))
}

fn members(z: &mut zip::ZipArchive<std::io::BufReader<std::fs::File>>) -> Vec<Member> {
    let mut v = Vec::with_capacity(z.len());
    for i in 0..z.len() {
        let Ok(f) = z.by_index_raw(i) else { continue };
        let raw = f.name().replace('\\', "/");
        let dir = f.is_dir() || raw.ends_with('/');
        let name = raw.trim_matches('/').to_string();
        // only safe, relative names
        if name.is_empty()
            || name.split('/').any(|c| c.is_empty() || c == "." || c == "..")
            || name.contains(':')
        {
            continue;
        }
        v.push(Member {
            index: i,
            name,
            dir,
            size: f.size(),
            modified: f.last_modified().and_then(zip_time),
        });
    }
    v
}

/// Zip timestamps are local times without a zone (as written by the archiver).
fn zip_time(d: zip::DateTime) -> Option<SystemTime> {
    use chrono::TimeZone;
    let n = chrono::NaiveDate::from_ymd_opt(d.year() as i32, d.month() as u32, d.day() as u32)?
        .and_hms_opt(d.hour() as u32, d.minute() as u32, d.second() as u32)?;
    chrono::Local
        .from_local_datetime(&n)
        .earliest()
        .map(SystemTime::from)
}

/// Immediate children of folder `inner` ("" = archive root), as directory entries.
pub fn list(zip: &Path, inner: &str) -> Result<Vec<RawEntry>, String> {
    let mut z = open(zip)?;
    let prefix = if inner.is_empty() {
        String::new()
    } else {
        format!("{}/", inner.trim_matches('/'))
    };
    let mut out: BTreeMap<String, RawEntry> = BTreeMap::new();
    let mut found_dir = inner.is_empty();
    let base = virt(zip, inner);
    for m in members(&mut z) {
        let Some(rest) = m.name.strip_prefix(&prefix) else {
            continue;
        };
        found_dir = true;
        if rest.is_empty() {
            continue;
        }
        let (first, deeper) = match rest.split_once('/') {
            Some((a, _)) => (a, true),
            None => (rest, false),
        };
        let is_dir = deeper || m.dir;
        let e = out.entry(first.to_string()).or_insert_with(|| RawEntry {
            name: first.to_string(),
            path: base.join(first),
            is_dir,
            size: 0,
            modified: None,
            hidden: first.starts_with('.'),
        });
        e.is_dir |= is_dir;
        if !deeper && !m.dir {
            e.size = m.size;
            e.modified = m.modified;
        } else if deeper && e.modified.is_none() {
            e.modified = m.modified;
        }
    }
    if !found_dir {
        return Err(format!("“{inner}” not found in the archive"));
    }
    Ok(out.into_values().collect())
}

/// Counts for a folder inside an archive (or the whole archive with `inner` = "").
pub fn folder_info(zip: &Path, inner: &str) -> Result<FolderInfo, String> {
    let mut z = open(zip)?;
    let prefix = if inner.is_empty() {
        String::new()
    } else {
        format!("{}/", inner.trim_matches('/'))
    };
    let mut fi = FolderInfo {
        in_archive: true,
        ..Default::default()
    };
    let mut dirs = std::collections::HashSet::new();
    for m in members(&mut z) {
        let Some(rest) = m.name.strip_prefix(&prefix) else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        // every intermediate folder counts once
        let parts: Vec<&str> = rest.split('/').collect();
        let ndirs = if m.dir { parts.len() } else { parts.len() - 1 };
        for k in 1..=ndirs {
            dirs.insert(parts[..k].join("/"));
        }
        if !m.dir {
            fi.files += 1;
            fi.bytes += m.size;
            let l = rest.to_ascii_lowercase();
            if l.ends_with("hdr.adf") {
                fi.esri_grid = true;
            }
        }
    }
    fi.dirs = dirs.len() as u64;
    Ok(fi)
}

fn virt(zip: &Path, inner: &str) -> PathBuf {
    let mut p = zip.to_path_buf();
    for c in inner.split('/').filter(|c| !c.is_empty()) {
        p.push(c);
    }
    p
}

/// Cache folder for one archive (changes when the archive changes).
fn cache_root(zip: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let md = std::fs::metadata(zip).ok();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    zip.hash(&mut h);
    md.as_ref().map(|m| m.len()).hash(&mut h);
    md.and_then(|m| m.modified().ok()).hash(&mut h);
    std::env::temp_dir()
        .join("cartella-zip")
        .join(format!("{:016x}", h.finish()))
}

/// Extract member `inner` of `zip` (a file with every sibling sharing its base name,
/// plus `extra` members; or a whole folder) and return the extracted path.
fn extract(zip: &Path, inner: &str, extra: &[String]) -> Result<PathBuf, String> {
    let mut z = open(zip)?;
    let all = members(&mut z);
    let root = cache_root(zip);
    let target = virt(&root, inner);
    let (dir, name) = match inner.rsplit_once('/') {
        Some((d, n)) => (d.to_string(), n.to_string()),
        None => (String::new(), inner.to_string()),
    };
    let stem = name.split('.').next().unwrap_or(&name).to_ascii_lowercase();
    let folder_prefix = format!("{inner}/");
    let wanted: Vec<&Member> = all
        .iter()
        .filter(|m| !m.dir)
        .filter(|m| {
            if m.name == inner || m.name.starts_with(&folder_prefix) || extra.contains(&m.name) {
                return true;
            }
            let (md, mn) = match m.name.rsplit_once('/') {
                Some((d, n)) => (d, n),
                None => ("", m.name.as_str()),
            };
            md == dir && mn.split('.').next().unwrap_or(mn).to_ascii_lowercase() == stem
        })
        .collect();
    if wanted.is_empty() {
        return Err(format!("“{inner}” not found in the archive"));
    }
    let total: u64 = wanted.iter().map(|m| m.size).sum();
    if total > MAX_EXTRACT {
        return Err(format!(
            "Archive member too large to read here ({:.1} GB): open it in QGIS or extract it",
            total as f64 / 1e9
        ));
    }
    for m in wanted {
        let out = virt(&root, &m.name);
        if std::fs::metadata(&out).map(|md| md.len() == m.size).unwrap_or(false) {
            continue; // already extracted
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut f = z.by_index(m.index).map_err(|e| e.to_string())?;
        // write to a temporary name first: a half-written file must never look complete
        let tmp = out.with_extension(format!(
            "{}.part",
            out.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()
        ));
        let mut w = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        std::io::copy(&mut f, &mut w).map_err(|e| format!("cannot extract {}: {e}", m.name))?;
        drop(w);
        std::fs::rename(&tmp, &out).map_err(|e| e.to_string())?;
    }
    Ok(target)
}

/// Remove extracted copies older than two days (run once at start-up).
pub fn clean_cache() {
    let root = std::env::temp_dir().join("cartella-zip");
    let Ok(rd) = std::fs::read_dir(&root) else {
        return;
    };
    let limit = std::time::Duration::from_secs(2 * 86400);
    for e in rd.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map(|age| age > limit)
            .unwrap_or(false);
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Real path for `p`: itself, or the extracted copy of an archive member.
pub fn real_path(p: &Path) -> Result<PathBuf, String> {
    match split(p) {
        Some((zip, m)) if !m.is_empty() => {
            // keep a `|layername=…` suffix out of the member name
            let (m, suffix) = match m.split_once('|') {
                Some((a, b)) => (a.to_string(), format!("|{b}")),
                None => (m, String::new()),
            };
            let r = extract(&zip, &m, &[])?;
            Ok(if suffix.is_empty() {
                r
            } else {
                PathBuf::from(format!("{}{suffix}", r.display()))
            })
        }
        _ => Ok(p.to_path_buf()),
    }
}

pub enum Prepared {
    /// Not inside an archive: use the item as it is.
    Plain,
    /// Extracted copy of the dataset.
    Real(Item),
    /// A folder inside an archive, or a zip file itself.
    Folder(FolderInfo),
    Err(String),
}

/// Make an item readable by the metadata readers.
pub fn prepare(item: &Item) -> Prepared {
    let Some((zip, m)) = split(&item.path) else {
        return Prepared::Plain;
    };
    if m.is_empty() {
        // the archive itself, selected in its folder
        return match folder_info(&zip, "") {
            Ok(f) => Prepared::Folder(f),
            Err(e) => Prepared::Err(e),
        };
    }
    if item.kind == Kind::Folder {
        return match folder_info(&zip, &m) {
            Ok(f) => Prepared::Folder(f),
            Err(e) => Prepared::Err(e),
        };
    }
    if item.kind == Kind::Archive {
        return Prepared::Err("Archives nested inside an archive cannot be browsed".into());
    }
    let extra: Vec<String> = item
        .sidecars
        .iter()
        .filter_map(|s| split(&s.path).map(|(_, m)| m))
        .collect();
    let real = match extract(&zip, &m, &extra) {
        Ok(r) => r,
        Err(e) => return Prepared::Err(e),
    };
    let root = cache_root(&zip);
    let mut it = item.clone();
    it.path = real;
    for s in &mut it.sidecars {
        if let Some((_, sm)) = split(&s.path) {
            s.path = virt(&root, &sm);
        }
    }
    Prepared::Real(it)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_zip(dir: &Path) -> PathBuf {
        let p = dir.join("delivery.zip");
        let f = std::fs::File::create(&p).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let o = zip::write::SimpleFileOptions::default();
        for (n, body) in [
            ("readme.txt", "hello"),
            ("vector/roads.shp", "shp"),
            ("vector/roads.dbf", "dbf"),
            ("vector/roads.prj", "prj"),
            ("vector/rivers.shp", "x"),
            ("raster/dem/dem.tif", "tif"),
        ] {
            z.start_file(n, o).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
        z.add_directory("empty/", o).unwrap();
        z.finish().unwrap();
        p
    }

    #[test]
    fn list_split_extract() {
        let d = std::env::temp_dir().join(format!("cartella_vfs_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let zp = make_zip(&d);
        let root = list(&zp, "").unwrap();
        let names: Vec<(&str, bool)> = root.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
        assert_eq!(
            names,
            vec![("empty", true), ("raster", true), ("readme.txt", false), ("vector", true)]
        );
        let v = list(&zp, "vector").unwrap();
        assert_eq!(v.len(), 4);
        assert!(list(&zp, "nothing").is_err());
        let inner = zp.join("vector").join("roads.shp");
        assert_eq!(split(&inner), Some((zp.clone(), "vector/roads.shp".into())));
        assert!(inside(&inner));
        assert!(!inside(&zp));
        assert_eq!(split(&d), None);
        let real = real_path(&inner).unwrap();
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "shp");
        assert!(real.with_extension("dbf").exists());
        assert!(real.with_extension("prj").exists());
        assert!(!real.with_file_name("rivers.shp").exists());
        let fi = folder_info(&zp, "").unwrap();
        assert_eq!((fi.files, fi.dirs), (6, 4));
        let fi = folder_info(&zp, "raster").unwrap();
        assert_eq!((fi.files, fi.dirs), (1, 1));
        let vs = vsi(&inner).unwrap();
        assert!(vs.to_string_lossy().starts_with("/vsizip/"));
        assert!(vs.to_string_lossy().ends_with("delivery.zip/vector/roads.shp"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
