//! Background directory listing and grouping of multi-file GIS datasets.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct RawEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
}

pub enum ScanMsg {
    /// The requested path was a file: list its parent and select the file.
    Redirect {
        gen: u64,
        dir: PathBuf,
        select: String,
    },
    Batch {
        gen: u64,
        entries: Vec<RawEntry>,
    },
    Done {
        gen: u64,
        error: Option<String>,
    },
}

/// List `dir` in a background thread, streaming entries in batches.
pub fn spawn_scan(dir: PathBuf, gen: u64, tx: Sender<ScanMsg>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let mut dir = dir;
        // inside a zip archive (or the archive itself): list its members
        if let Some((zip, inner)) = crate::vfs::split(&dir) {
            match crate::vfs::list(&zip, &inner) {
                Ok(entries) => {
                    let _ = tx.send(ScanMsg::Batch { gen, entries });
                    let _ = tx.send(ScanMsg::Done { gen, error: None });
                }
                Err(e) => {
                    let _ = tx.send(ScanMsg::Done { gen, error: Some(e) });
                }
            }
            ctx.request_repaint();
            return;
        }
        match std::fs::metadata(&dir) {
            Ok(m) if m.is_file() => {
                if let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) {
                    let select = name.to_string_lossy().into_owned();
                    let parent = parent.to_path_buf();
                    let _ = tx.send(ScanMsg::Redirect {
                        gen,
                        dir: parent.clone(),
                        select,
                    });
                    dir = parent;
                }
            }
            // Directory, or metadata not available (some share roots): let read_dir decide.
            _ => {}
        }
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => {
                let _ = tx.send(ScanMsg::Done {
                    gen,
                    error: Some(describe_err(&e)),
                });
                ctx.request_repaint();
                return;
            }
        };
        let mut batch = Vec::with_capacity(512);
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            let md = ent.metadata().ok();
            let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let size = md
                .as_ref()
                .filter(|m| m.is_file())
                .map(|m| m.len())
                .unwrap_or(0);
            let modified = md.as_ref().and_then(|m| m.modified().ok());
            let hidden = is_hidden(&name, md.as_ref());
            batch.push(RawEntry {
                name,
                path: ent.path(),
                is_dir,
                size,
                modified,
                hidden,
            });
            if batch.len() >= 500 {
                if tx
                    .send(ScanMsg::Batch {
                        gen,
                        entries: std::mem::take(&mut batch),
                    })
                    .is_err()
                {
                    return;
                }
                ctx.request_repaint();
            }
        }
        let _ = tx.send(ScanMsg::Batch {
            gen,
            entries: batch,
        });
        let _ = tx.send(ScanMsg::Done { gen, error: None });
        ctx.request_repaint();
    });
}

fn describe_err(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => "Path not found (or network share not reachable).".into(),
        PermissionDenied => "Access denied.".into(),
        _ => e.to_string(),
    }
}

#[cfg(windows)]
pub(crate) fn is_hidden(_name: &str, md: Option<&std::fs::Metadata>) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    md.map(|m| m.file_attributes() & (HIDDEN | SYSTEM) != 0)
        .unwrap_or(false)
}

#[cfg(not(windows))]
pub(crate) fn is_hidden(name: &str, _md: Option<&std::fs::Metadata>) -> bool {
    name.starts_with('.')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    FileGdb,
    Shapefile,
    Raster,
    GeoPackage,
    Vector,
    Table,
    Seismic,
    PointCloud,
    WellLog,
    Text,
    Project,
    Archive,
    Document,
    Other,
}

impl Kind {
    pub fn is_gis(self) -> bool {
        matches!(
            self,
            Kind::FileGdb
                | Kind::Shapefile
                | Kind::Raster
                | Kind::GeoPackage
                | Kind::Vector
                | Kind::Table
                | Kind::Seismic
                | Kind::PointCloud
                | Kind::WellLog
                | Kind::Project
        )
    }

    pub fn rank(self) -> u8 {
        match self {
            Kind::Folder | Kind::FileGdb => 0,
            _ => 1,
        }
    }
}

/// Classify by extension (lowercase, no dot) and full lowercase name.
pub fn classify(ext: &str, is_dir: bool) -> (Kind, &'static str) {
    if is_dir {
        return match ext {
            "gdb" => (Kind::FileGdb, "File Geodatabase"),
            _ => (Kind::Folder, "Folder"),
        };
    }
    match ext {
        "shp" => (Kind::Shapefile, "Shapefile"),
        "gpkg" => (Kind::GeoPackage, "GeoPackage"),
        "tif" | "tiff" => (Kind::Raster, "GeoTIFF / TIFF"),
        "img" => (Kind::Raster, "ERDAS Imagine"),
        "jp2" | "j2k" => (Kind::Raster, "JPEG 2000"),
        "ecw" => (Kind::Raster, "ECW"),
        "sid" => (Kind::Raster, "MrSID"),
        "vrt" => (Kind::Raster, "GDAL VRT"),
        "asc" => (Kind::Raster, "ESRI ASCII Grid"),
        "grd" => (Kind::Raster, "Grid"),
        "dem" | "dt0" | "dt1" | "dt2" | "hgt" => (Kind::Raster, "Elevation model"),
        "bil" | "bip" | "bsq" => (Kind::Raster, "Band raster"),
        "nc" => (Kind::Raster, "NetCDF"),
        "jpg" | "jpeg" | "png" | "bmp" | "gif" | "webp" => (Kind::Raster, "Image"),
        "geojson" | "json" => (Kind::Vector, "GeoJSON / JSON"),
        "geojsonl" | "geojsons" => (Kind::Vector, "GeoJSON (newline-delimited)"),
        "kml" => (Kind::Vector, "KML"),
        "kmz" => (Kind::Vector, "KMZ"),
        "gml" => (Kind::Vector, "GML"),
        "gpx" => (Kind::Vector, "GPX"),
        "dxf" => (Kind::Vector, "DXF"),
        "dwg" => (Kind::Vector, "DWG"),
        "tab" | "mif" | "mid" => (Kind::Vector, "MapInfo"),
        "fgb" => (Kind::Vector, "FlatGeobuf"),
        "parquet" | "geoparquet" => (Kind::Vector, "(Geo)Parquet"),
        "sqlite" | "db" | "spatialite" => (Kind::GeoPackage, "SQLite"),
        "dbf" => (Kind::Table, "dBase table"),
        "csv" | "tsv" => (Kind::Table, "Delimited text"),
        "xls" | "xlsx" | "ods" => (Kind::Table, "Spreadsheet"),
        "sgy" | "segy" | "seg" => (Kind::Seismic, "SEG-Y"),
        "las" => (Kind::WellLog, "LAS (log or LiDAR)"),
        "laz" => (Kind::PointCloud, "LAZ point cloud"),
        "dlis" | "lis" => (Kind::WellLog, "DLIS / LIS"),
        "xyz" | "pts" => (Kind::PointCloud, "XYZ points / grid"),
        "dat" | "txt" | "prn" | "out" | "log" => (Kind::Text, "Text / data"),
        "xml" | "prj" | "cpg" | "ini" | "cfg" | "yaml" | "yml" | "md" | "sql" | "py" | "r"
        | "sld" | "qml" | "wkt" => (Kind::Text, "Text"),
        "qgs" | "qgz" => (Kind::Project, "QGIS project"),
        "qlr" => (Kind::Project, "QGIS layer definition"),
        "mxd" | "aprx" => (Kind::Project, "ArcGIS project"),
        "mapx" => (Kind::Project, "ArcGIS map"),
        "lyr" | "lyrx" => (Kind::Project, "ArcGIS layer"),
        "zip" | "7z" | "rar" | "gz" | "tar" => (Kind::Archive, "Archive"),
        "pdf" | "doc" | "docx" | "ppt" | "pptx" => (Kind::Document, "Document"),
        _ => (Kind::Other, "File"),
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub name: String,
    pub name_lower: String,
    pub path: PathBuf,
    pub kind: Kind,
    pub type_label: &'static str,
    pub is_dir: bool,
    /// Size of the main file plus all sidecars.
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
    pub sidecars: Vec<RawEntry>,
    /// Layer inside the file (GeoPackage layer shown on its own)
    pub sub: Option<String>,
    /// Shown as "layer X of project Y" when reached through a project
    pub via: Option<String>,
}

const SHP_SIDECARS: &[&str] = &[
    "shx", "dbf", "prj", "cpg", "sbn", "sbx", "qix", "fbn", "fbx", "ain", "aih", "atx", "ixs",
    "mxs", "qmd", "qml", "sld", "shp.xml", "cst", "idx",
];
const RASTER_EXTS: &[&str] = &[
    "tif", "tiff", "img", "jp2", "j2k", "ecw", "sid", "png", "jpg", "jpeg", "bmp", "gif", "bil",
    "bip", "bsq", "asc", "grd", "vrt", "dem", "xyz", "pts",
];
const RASTER_SIDECARS: &[&str] = &[
    "tfw", "tifw", "tiffw", "wld", "jgw", "jpgw", "pgw", "pngw", "j2w", "sdw", "bpw", "gfw", "bfw",
    "prj", "hdr", "aux", "rrd", "stx", "clr", "blw", "eww", "qmd", "qml",
];
/// Suffixes appended to a full file name: `x.tif.aux.xml`, `x.tif.ovr`, ...
const FULLNAME_SUFFIXES: &[&str] = &[
    ".aux.xml", ".ovr", ".msk", ".xml", ".rrd", ".aux", ".lock", ".enp",
];

fn split_ext(name_lower: &str) -> (&str, &str) {
    match name_lower.rfind('.') {
        Some(i) if i > 0 => (&name_lower[..i], &name_lower[i + 1..]),
        _ => (name_lower, ""),
    }
}

/// Group raw entries into items. Sidecar files are attached to their main file
/// unless `ungrouped` is set.
pub fn group(entries: Vec<RawEntry>, ungrouped: bool) -> Vec<Item> {
    let lower: Vec<String> = entries.iter().map(|e| e.name.to_lowercase()).collect();
    let by_name: HashMap<&str, usize> = lower
        .iter()
        .enumerate()
        .filter(|(i, _)| !entries[*i].is_dir)
        .map(|(i, n)| (n.as_str(), i))
        .collect();

    // owner[i] = Some(j) if entry i is a sidecar of entry j
    let mut owner: Vec<Option<usize>> = vec![None; entries.len()];
    if !ungrouped {
        for (i, e) in entries.iter().enumerate() {
            if e.is_dir {
                continue;
            }
            let n = lower[i].as_str();
            // 1) full-name suffixes: x.tif.aux.xml -> x.tif
            let mut found = None;
            for suf in FULLNAME_SUFFIXES {
                if let Some(base) = n.strip_suffix(suf) {
                    if let Some(&j) = by_name.get(base) {
                        if j != i && is_primary_name(base) {
                            found = Some(j);
                            break;
                        }
                    }
                }
            }
            // 2) shapefile sidecars
            if found.is_none() {
                for ext in SHP_SIDECARS {
                    if let Some(stem) = n.strip_suffix(&format!(".{ext}")) {
                        if let Some(&j) = by_name.get(format!("{stem}.shp").as_str()) {
                            found = Some(j);
                            break;
                        }
                    }
                }
            }
            // 3) raster sidecars (world files, .prj, .hdr ...)
            if found.is_none() {
                let (stem, ext) = split_ext(n);
                if RASTER_SIDECARS.contains(&ext) {
                    for rext in RASTER_EXTS {
                        if let Some(&j) = by_name.get(format!("{stem}.{rext}").as_str()) {
                            found = Some(j);
                            break;
                        }
                    }
                }
            }
            if found != Some(i) {
                owner[i] = found;
            }
        }
        // A sidecar can't own others (avoid chains like a.shp.xml -> a.shp).
        for i in 0..owner.len() {
            if let Some(j) = owner[i] {
                if owner[j].is_some() {
                    owner[i] = owner[j];
                }
            }
        }
    }

    let mut sidecars: Vec<Vec<RawEntry>> = vec![Vec::new(); entries.len()];
    for (i, o) in owner.iter().enumerate() {
        if let Some(j) = o {
            sidecars[*j].push(entries[i].clone());
        }
    }

    let mut items = Vec::with_capacity(entries.len());
    for (i, e) in entries.into_iter().enumerate() {
        if owner[i].is_some() {
            continue;
        }
        let name_lower = lower[i].clone();
        let (_, ext) = split_ext(&name_lower);
        let (kind, type_label) = classify(ext, e.is_dir);
        let mut sc = std::mem::take(&mut sidecars[i]);
        sc.sort_by(|a, b| crate::paths::natural_cmp(&a.name, &b.name));
        let size = e.size + sc.iter().map(|s| s.size).sum::<u64>();
        items.push(Item {
            name: e.name,
            name_lower,
            path: e.path,
            kind,
            type_label,
            is_dir: e.is_dir,
            size,
            modified: e.modified,
            hidden: e.hidden,
            sidecars: sc,
            sub: None,
            via: None,
        });
    }
    items
}

/// An `Item` for a single file (used for sidecar files shown on their own).
pub fn item_from_raw(e: &RawEntry) -> Item {
    let name_lower = e.name.to_lowercase();
    let (_, ext) = split_ext(&name_lower);
    let (kind, type_label) = classify(ext, e.is_dir);
    Item {
        name: e.name.clone(),
        name_lower: name_lower.clone(),
        path: e.path.clone(),
        kind,
        type_label,
        is_dir: e.is_dir,
        size: e.size,
        modified: e.modified,
        hidden: e.hidden,
        sidecars: Vec::new(),
        sub: None,
        via: None,
    }
}

/// An `Item` for a path outside the current listing (project layer sources).
pub fn item_from_path(p: &std::path::Path) -> Item {
    let md = std::fs::metadata(p).ok();
    let raw = RawEntry {
        name: p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.to_string_lossy().into_owned()),
        path: p.to_path_buf(),
        is_dir: md.as_ref().map(|m| m.is_dir()).unwrap_or(false),
        size: md.as_ref().map(|m| m.len()).unwrap_or(0),
        modified: md.as_ref().and_then(|m| m.modified().ok()),
        hidden: false,
    };
    let mut it = item_from_raw(&raw);
    // shapefile sidecars next to it
    if it.kind == Kind::Shapefile {
        if let (Some(dir), Some(stem)) = (p.parent(), p.file_stem()) {
            let stem = stem.to_string_lossy().to_lowercase();
            if let Ok(rd) = std::fs::read_dir(dir) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    let nl = n.to_lowercase();
                    if nl != it.name_lower && nl.starts_with(&format!("{stem}.")) {
                        let md = e.metadata().ok();
                        it.sidecars.push(RawEntry {
                            name: n,
                            path: e.path(),
                            is_dir: false,
                            size: md.as_ref().map(|m| m.len()).unwrap_or(0),
                            modified: md.as_ref().and_then(|m| m.modified().ok()),
                            hidden: false,
                        });
                    }
                }
            }
        }
    }
    it
}

/// Human description of a sidecar file.
pub fn sidecar_label(name: &str) -> &'static str {
    let n = name.to_lowercase();
    let ends = |s: &str| n.ends_with(s);
    if ends(".aux.xml") {
        "GDAL auxiliary (stats, CRS)"
    } else if ends(".shp.xml") || ends(".tif.xml") || ends(".xml") {
        "Metadata (XML)"
    } else if ends(".ovr") || ends(".rrd") {
        "Pyramids / overviews"
    } else if ends(".shx") {
        "Shape index"
    } else if ends(".dbf") {
        "Attribute table"
    } else if ends(".prj") {
        "Projection (WKT)"
    } else if ends(".cpg") {
        "Code page"
    } else if ends(".sbn") || ends(".sbx") || ends(".fbn") || ends(".fbx") {
        "Spatial index (ESRI)"
    } else if ends(".qix") {
        "Spatial index (QGIS/GDAL)"
    } else if ends(".ain") || ends(".aih") || ends(".atx") || ends(".ixs") || ends(".mxs") {
        "Attribute index (ESRI)"
    } else if ends(".qmd") {
        "QGIS metadata"
    } else if ends(".qml") {
        "QGIS style"
    } else if ends(".sld") {
        "SLD style"
    } else if ends(".hdr") {
        "Raster header"
    } else if ends(".msk") {
        "Mask"
    } else if ends(".aux") || ends(".stx") || ends(".clr") {
        "Raster auxiliary"
    } else if ends("w") || ends(".wld") {
        "World file"
    } else {
        "Sidecar file"
    }
}

fn is_primary_name(n: &str) -> bool {
    let (_, ext) = split_ext(n);
    ext == "shp" || RASTER_EXTS.contains(&ext) || ext == "gpkg" || ext == "dbf"
}

pub fn ext_of(p: &Path) -> String {
    p.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(name: &str) -> RawEntry {
        RawEntry {
            name: name.into(),
            path: PathBuf::from(name),
            is_dir: false,
            size: 10,
            modified: None,
            hidden: false,
        }
    }

    #[test]
    fn groups_shapefile_and_raster() {
        let v = vec![
            f("Wells.shp"),
            f("Wells.shx"),
            f("wells.dbf"),
            f("Wells.prj"),
            f("Wells.shp.xml"),
            f("dem.tif"),
            f("dem.tfw"),
            f("dem.tif.aux.xml"),
            f("dem.tif.ovr"),
            f("notes.txt"),
            f("orphan.dbf"),
            RawEntry {
                is_dir: true,
                ..f("data.gdb")
            },
        ];
        let items = group(v, false);
        let names: Vec<_> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "Wells.shp",
                "dem.tif",
                "notes.txt",
                "orphan.dbf",
                "data.gdb"
            ]
        );
        assert_eq!(items[0].sidecars.len(), 4);
        assert_eq!(items[0].size, 50);
        assert_eq!(items[1].sidecars.len(), 3);
        assert_eq!(items[4].kind, Kind::FileGdb);
        assert_eq!(items[3].kind, Kind::Table);
    }

    #[test]
    fn ungrouped_keeps_all() {
        let v = vec![f("a.shp"), f("a.dbf")];
        assert_eq!(group(v, true).len(), 2);
    }
}
