//! Dataset search: walk a folder (optionally its subfolders), keep the datasets of
//! the chosen types and, optionally, those whose extent meets a lon/lat bounding box.
//! Runs in a background thread and streams the results.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::SystemTime;

use crate::meta::extent::{self, Relation};
use crate::scan::{self, Kind, RawEntry};

#[derive(Clone, Debug)]
pub struct Query {
    pub root: PathBuf,
    pub recursive: bool,
    /// Type labels to keep (empty: every GIS dataset)
    pub types: Vec<String>,
    /// Longitude / latitude box: west, south, east, north
    pub bbox: Option<[f64; 4]>,
    pub relation: Relation,
    pub include_hidden: bool,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub path: PathBuf,
    pub name: String,
    /// Folder, relative to the search root
    pub folder: String,
    pub kind: Kind,
    pub type_label: &'static str,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub sum: extent::Summary,
}

pub enum Msg {
    Progress { dirs: u64, checked: u64 },
    Row(Row),
    Done {
        cancelled: bool,
        /// Matching type but no usable extent (bounding-box search only)
        no_extent: u64,
        unreadable_dirs: u64,
    },
}

/// Types offered in the search, in menu order.
pub const TYPES: &[&str] = &[
    "Shapefile",
    "GeoPackage",
    "File Geodatabase",
    "GeoTIFF / TIFF",
    "ESRI ASCII Grid",
    "JPEG 2000",
    "ECW",
    "Elevation model",
    "NetCDF",
    "GeoJSON / JSON",
    "GeoJSON (newline-delimited)",
    "(Geo)Parquet",
    "KML",
    "KMZ",
    "GML",
    "GPX",
    "DXF",
    "FlatGeobuf",
    "MapInfo",
    "SQLite",
    "XYZ points / grid",
    "LAS (log or LiDAR)",
    "LAZ point cloud",
    "SEG-Y",
    "Delimited text",
    "dBase table",
    "Spreadsheet",
    "QGIS project",
    "QGIS layer definition",
    "ArcGIS project",
    "ArcGIS map",
    "ArcGIS layer",
    "Image",
    "Document",
    "Text / data",
];

fn wanted(q: &Query, it: &scan::Item) -> bool {
    if it.kind == Kind::Folder {
        return false;
    }
    if q.types.is_empty() {
        it.kind.is_gis()
    } else {
        q.types.iter().any(|t| t == it.type_label)
    }
}

pub fn spawn(q: Query, tx: Sender<Msg>, cancel: Arc<AtomicBool>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let mut stack = vec![q.root.clone()];
        let (mut dirs, mut checked, mut no_extent, mut unreadable) = (0u64, 0u64, 0u64, 0u64);
        let mut last = std::time::Instant::now();
        while let Some(dir) = stack.pop() {
            if cancel.load(Ordering::Relaxed) {
                let _ = tx.send(Msg::Done {
                    cancelled: true,
                    no_extent,
                    unreadable_dirs: unreadable,
                });
                ctx.request_repaint();
                return;
            }
            dirs += 1;
            let rd = match std::fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(_) => {
                    unreadable += 1;
                    continue;
                }
            };
            let mut raw = Vec::new();
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().into_owned();
                let md = ent.metadata().ok();
                let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                let hidden = scan::is_hidden(&name, md.as_ref());
                if hidden && !q.include_hidden {
                    continue;
                }
                raw.push(RawEntry {
                    name,
                    path: ent.path(),
                    is_dir,
                    size: md.as_ref().filter(|m| m.is_file()).map(|m| m.len()).unwrap_or(0),
                    modified: md.as_ref().and_then(|m| m.modified().ok()),
                    hidden,
                });
            }
            let mut items = scan::group(raw, false);
            items.sort_by(|a, b| crate::paths::natural_cmp(&a.name, &b.name));
            let mut subdirs = Vec::new();
            for it in items {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                if it.kind == Kind::Folder {
                    if q.recursive {
                        subdirs.push(it.path.clone());
                    }
                    continue;
                }
                if !wanted(&q, &it) {
                    continue;
                }
                checked += 1;
                let d = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if it.kind == Kind::FileGdb {
                        crate::meta::Details::None
                    } else {
                        crate::meta::load(&it)
                    }
                }))
                .unwrap_or_else(|_| crate::meta::Details::Error("reader failed".into()));
                let sum = extent::of(&it, &d);
                if let Some(qb) = q.bbox {
                    match sum.ll {
                        Some(ll) if extent::matches(ll, qb, q.relation) => {}
                        Some(_) => continue,
                        None => {
                            no_extent += 1;
                            continue;
                        }
                    }
                }
                let folder = it
                    .path
                    .parent()
                    .and_then(|p| p.strip_prefix(&q.root).ok())
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let row = Row {
                    path: it.path.clone(),
                    name: it.name.clone(),
                    folder: if folder.is_empty() { ".".into() } else { folder },
                    kind: it.kind,
                    type_label: it.type_label,
                    size: it.size,
                    modified: it.modified,
                    sum,
                };
                if tx.send(Msg::Row(row)).is_err() {
                    return;
                }
                if last.elapsed().as_millis() > 150 {
                    last = std::time::Instant::now();
                    let _ = tx.send(Msg::Progress { dirs, checked });
                    ctx.request_repaint();
                }
            }
            // depth-first, in name order
            subdirs.reverse();
            stack.extend(subdirs);
            if last.elapsed().as_millis() > 150 {
                last = std::time::Instant::now();
                let _ = tx.send(Msg::Progress { dirs, checked });
                ctx.request_repaint();
            }
        }
        let _ = tx.send(Msg::Progress { dirs, checked });
        let _ = tx.send(Msg::Done {
            cancelled: cancel.load(Ordering::Relaxed),
            no_extent,
            unreadable_dirs: unreadable,
        });
        ctx.request_repaint();
    });
}

fn iso(t: Option<SystemTime>) -> String {
    t.map(|t| {
        chrono::DateTime::<chrono::Local>::from(t)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    })
    .unwrap_or_default()
}

fn csv_field(s: &str, delim: char) -> String {
    if s.contains(delim) || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn num(v: f64, delim: char) -> String {
    let s = format!("{v}");
    // keep numbers readable by spreadsheets using a decimal comma when ';' is used
    if delim == ';' {
        s.replace('.', ",")
    } else {
        s
    }
}

/// Write the results as CSV.
pub fn to_csv(rows: &[Row], out: &std::path::Path, delim: char, bom: bool) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = out.with_extension("partial");
    {
        let mut w = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        if bom {
            w.write_all(b"\xEF\xBB\xBF")?;
        }
        let head = [
            "path", "name", "folder", "type", "epsg", "crs", "description", "xmin", "ymin",
            "xmax", "ymax", "lon_min", "lat_min", "lon_max", "lat_max", "size_bytes", "modified",
        ];
        writeln!(w, "{}", head.join(&delim.to_string()))?;
        for r in rows {
            let b = |i: usize| r.sum.bbox.map(|b| num(b[i], delim)).unwrap_or_default();
            let l = |i: usize| r.sum.ll.map(|b| num((b[i] * 1e6).round() / 1e6, delim)).unwrap_or_default();
            let cells = [
                csv_field(&r.path.to_string_lossy(), delim),
                csv_field(&r.name, delim),
                csv_field(&r.folder, delim),
                csv_field(r.type_label, delim),
                r.sum.epsg.map(|c| c.to_string()).unwrap_or_default(),
                csv_field(r.sum.crs_name.as_deref().unwrap_or(""), delim),
                csv_field(&r.sum.info, delim),
                b(0),
                b(1),
                b(2),
                b(3),
                l(0),
                l(1),
                l(2),
                l(3),
                r.size.to_string(),
                iso(r.modified),
            ];
            writeln!(w, "{}", cells.join(&delim.to_string()))?;
        }
        w.flush()?;
    }
    std::fs::rename(&tmp, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_datasets_by_type_and_box() {
        let dir = std::env::temp_dir().join(format!("cartella_find_{}", std::process::id()));
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        // two point CSVs in lon/lat, one inside the box, one outside
        std::fs::write(dir.join("a.csv"), "lon,lat\n10.5,45.5\n10.6,45.6\n").unwrap();
        std::fs::write(sub.join("b.csv"), "lon,lat\n-70,-30\n-71,-31\n").unwrap();
        std::fs::write(sub.join("notes.txt"), "hello").unwrap();
        let run = |q: Query| {
            let (tx, rx) = std::sync::mpsc::channel();
            spawn(q, tx, Arc::new(AtomicBool::new(false)), egui::Context::default());
            let mut rows = Vec::new();
            for m in rx {
                match m {
                    Msg::Row(r) => rows.push(r.name),
                    Msg::Done { .. } => break,
                    _ => {}
                }
            }
            rows
        };
        let base = Query {
            root: dir.clone(),
            recursive: true,
            types: vec!["Delimited text".into()],
            bbox: None,
            relation: Relation::Intersects,
            include_hidden: false,
        };
        assert_eq!(run(base.clone()), vec!["a.csv", "b.csv"]);
        assert_eq!(
            run(Query { recursive: false, ..base.clone() }),
            vec!["a.csv"]
        );
        assert_eq!(
            run(Query { bbox: Some([10.0, 45.0, 11.0, 46.0]), ..base.clone() }),
            vec!["a.csv"]
        );
        let out = dir.join("res.csv");
        let rows = {
            let (tx, rx) = std::sync::mpsc::channel();
            spawn(base, tx, Arc::new(AtomicBool::new(false)), egui::Context::default());
            rx.iter()
                .filter_map(|m| if let Msg::Row(r) = m { Some(r) } else { None })
                .collect::<Vec<_>>()
        };
        to_csv(&rows, &out, ',', false).unwrap();
        let txt = std::fs::read_to_string(&out).unwrap();
        assert!(txt.starts_with("path,name,folder,type"));
        assert_eq!(txt.lines().count(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
