//! Metadata extraction for the details panel. Everything here runs in a
//! background thread and reads as little as possible.

pub use geocrs::crs;
pub mod extent;
pub mod export;
pub mod geojson;
pub mod mosaic;
pub use geoformats::gpkg;
pub mod parquet;
pub mod pdf;
pub mod pick;
pub mod preview;
pub mod project;
pub use geoformats::segy;
pub use geoformats::shp;
pub mod stats;
pub use geoformats::text;
pub use geoformats::tiff;
pub mod xyz;

use std::path::{Path, PathBuf};

use crate::scan::{ext_of, Item, Kind};

#[derive(Clone, Debug)]
pub struct RasterInfo {
    pub format: String,
    pub tiff: Option<tiff::TiffInfo>,
    pub ascii_header: Vec<(String, String)>,
    /// ERDAS Imagine structure (.img)
    pub hfa: Option<geoformats::hfa::ImgInfo>,
    /// Mosaic (virtual, or read from a VRT)
    pub mosaic: Option<std::sync::Arc<geoformats::mosaic::Mosaic>>,
    pub world_file: Option<[f64; 6]>,
    pub crs: Option<crs::CrsInfo>,
}

#[derive(Clone, Debug)]
pub struct LidarInfo {
    pub version: String,
    pub point_format: u8,
    pub n_points: u64,
    pub bbox: [f64; 6], // minx, miny, minz, maxx, maxy, maxz
}

#[derive(Clone, Debug, Default)]
pub struct FolderInfo {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub capped: bool,
    pub gdb_tables: Option<u64>,
    pub esri_grid: bool,
    /// Counted inside a zip archive: all levels, uncompressed sizes.
    pub in_archive: bool,
}

#[derive(Clone, Debug)]
pub enum Details {
    Loading,
    None,
    Error(String),
    Shapefile(shp::ShpInfo),
    Dbf(shp::DbfInfo),
    GeoPackage(gpkg::GpkgInfo),
    Raster(RasterInfo),
    Segy(segy::SegyInfo),
    Lidar(LidarInfo),
    Text(text::TextInfo),
    Folder(FolderInfo),
    Parquet(parquet::ParquetInfo),
    Xyz(xyz::XyzInfo),
    Pdf(pdf::PdfInfo),
    GeoJson(geojson::GeoJsonInfo),
    Project(project::ProjectInfo),
}

pub const PREVIEW_ROWS: usize = 100;

pub fn load(item: &Item) -> Details {
    let p = &item.path;
    let sidecars: Vec<PathBuf> = item.sidecars.iter().map(|s| s.path.clone()).collect();
    let ext = ext_of(p);
    match item.kind {
        Kind::Folder | Kind::FileGdb => Details::Folder(folder_info(p, item.kind == Kind::FileGdb)),
        Kind::Shapefile => Details::Shapefile(shp::read_shapefile(p, &sidecars, PREVIEW_ROWS)),
        Kind::Table if ext == "dbf" => {
            let cpg = shp::sibling(p, "cpg", &sidecars)
                .and_then(|c| std::fs::read(c).ok())
                .map(|b| String::from_utf8_lossy(&b).to_string());
            match shp::read_dbf(p, cpg.as_deref(), PREVIEW_ROWS) {
                Ok(d) => Details::Dbf(d),
                Err(e) => Details::Error(e),
            }
        }
        Kind::GeoPackage => match gpkg::read(p, true) {
            Ok(g) => Details::GeoPackage(g),
            Err(e) => Details::Error(e),
        },
        Kind::Raster if ext == "vrt" => {
            let m = match mosaic::get(p) {
                Some(m) => Ok(m),
                None => mosaic::load_vrt(p).map(std::sync::Arc::new),
            };
            match m {
                Ok(m) => Details::Raster(mosaic_info(p, m)),
                Err(e) => match text_or_none(p) {
                    Details::Text(mut t) => {
                        t.text = format!("<!-- Not shown as a mosaic: {e} -->\n{}", t.text);
                        Details::Text(t)
                    }
                    d => d,
                },
            }
        }
        Kind::Raster => {
            Details::Raster(raster_info(p, &ext, item.type_label, &sidecars))
        }
        Kind::Seismic => match segy::read(p) {
            Ok(s) => Details::Segy(s),
            Err(e) => Details::Error(e),
        },
        Kind::WellLog | Kind::PointCloud if ext == "las" => match lidar(p) {
            Some(l) => Details::Lidar(l),
            None => text_or_none(p),
        },
        Kind::Vector
            if matches!(ext.as_str(), "geojson" | "geojsonl" | "geojsons")
                || (ext == "json"
                    && text::head(p, 4096)
                        .map(|(b, _)| geojson::looks_geojson(&b))
                        .unwrap_or(false)) =>
        {
            match geojson::read(p) {
                Ok(g) => Details::GeoJson(g),
                Err(e) if ext == "json" => {
                    let _ = e;
                    text_or_none(p)
                }
                Err(e) => Details::Error(e),
            }
        }
        Kind::Vector if ext == "parquet" || ext == "geoparquet" => {
            match parquet::read(p, PREVIEW_ROWS) {
                Ok(i) => Details::Parquet(i),
                Err(e) => Details::Error(e),
            }
        }
        Kind::PointCloud if ext == "xyz" || ext == "pts" => match xyz::read(p) {
            Ok(x) => Details::Xyz(x),
            Err(_) => text_or_none(p),
        },
        Kind::Document if ext == "pdf" => match pdf::read(p) {
            Ok(i) => Details::Pdf(i),
            Err(e) => Details::Error(e),
        },
        Kind::Archive | Kind::Document | Kind::PointCloud => Details::None,
        Kind::Project if project::supported(&ext) => match project::read(p) {
            Ok(i) => Details::Project(i),
            Err(e) => Details::Error(e),
        },
        Kind::Project if ext == "qgz" || ext == "mxd" || ext == "aprx" || ext == "lyr" => {
            Details::None
        }
        _ => text_or_none(p),
    }
}

fn text_or_none(p: &Path) -> Details {
    match text::head(p, 8192) {
        Ok((b, _)) if text::is_text(&b) => match text::read(p) {
            Ok(t) => Details::Text(t),
            Err(e) => Details::Error(e),
        },
        Ok(_) => Details::None,
        Err(e) => Details::Error(e.to_string()),
    }
}

fn folder_info(p: &Path, gdb: bool) -> FolderInfo {
    let mut fi = FolderInfo::default();
    if gdb {
        fi.gdb_tables = Some(0);
    }
    if let Ok(rd) = std::fs::read_dir(p) {
        for (n, e) in rd.flatten().enumerate() {
            if n >= 50_000 {
                fi.capped = true;
                break;
            }
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                fi.dirs += 1;
            } else {
                fi.files += 1;
                fi.bytes += md.len();
                let name = e.file_name().to_string_lossy().to_lowercase();
                if gdb && name.ends_with(".gdbtable") {
                    *fi.gdb_tables.as_mut().unwrap() += 1;
                }
                if name == "hdr.adf" {
                    fi.esri_grid = true;
                }
            }
        }
    }
    fi
}

fn mosaic_info(p: &Path, m: std::sync::Arc<geoformats::mosaic::Mosaic>) -> RasterInfo {
    let crs = m
        .wkt
        .as_deref()
        .and_then(crs::from_wkt)
        .map(|mut c| {
            if c.epsg.is_none() {
                c.epsg = m.epsg;
            }
            c
        })
        .or_else(|| {
            m.epsg.map(|code| crs::CrsInfo {
                name: crs::epsg_name(code).unwrap_or_else(|| format!("EPSG:{code}")),
                epsg: Some(code),
                epsg_inferred: false,
                wkt: String::new(),
            })
        });
    RasterInfo {
        format: if mosaic::is_virtual(p) {
            mosaic::LABEL.into()
        } else {
            "GDAL VRT mosaic".into()
        },
        tiff: None,
        ascii_header: vec![],
        hfa: None,
        mosaic: Some(m),
        world_file: None,
        crs,
    }
}

fn raster_info(p: &Path, ext: &str, label: &str, sidecars: &[PathBuf]) -> RasterInfo {
    let mut ri = RasterInfo {
        format: label.to_string(),
        tiff: None,
        ascii_header: vec![],
        hfa: None,
        mosaic: None,
        world_file: None,
        crs: None,
    };
    if ext == "tif" || ext == "tiff" {
        match tiff::read(p) {
            Ok(t) => {
                if t.pixel_scale.is_some() || t.epsg.is_some() {
                    ri.format = if t.bigtiff {
                        "GeoTIFF (BigTIFF)".into()
                    } else {
                        "GeoTIFF".into()
                    };
                } else {
                    ri.format = "TIFF".into();
                }
                ri.tiff = Some(t);
            }
            Err(e) => ri.format = format!("TIFF (unreadable: {e})"),
        }
    }
    if ext == "img" {
        match geoformats::hfa::read(p) {
            Ok(h) => {
                ri.crs = h.wkt.as_deref().and_then(crs::from_wkt).map(|mut c| {
                    if c.epsg.is_none() {
                        c.epsg = h.epsg_hint;
                        c.epsg_inferred = h.epsg_hint.is_some();
                    }
                    c
                });
                if ri.crs.is_none() {
                    if let Some(code) = h.epsg_hint {
                        ri.crs = Some(crs::CrsInfo {
                            name: crs::epsg_name(code).unwrap_or_else(|| format!("EPSG:{code}")),
                            epsg: Some(code),
                            epsg_inferred: true,
                            wkt: String::new(),
                        });
                    }
                }
                ri.hfa = Some(h);
            }
            Err(e) => ri.format = format!("ERDAS Imagine (unreadable: {e})"),
        }
    }
    if ext == "asc" {
        if let Ok((b, _)) = text::head(p, 2048) {
            let s = String::from_utf8_lossy(&b);
            for line in s.lines().take(7) {
                let mut it = line.split_whitespace();
                if let (Some(k), Some(v)) = (it.next(), it.next()) {
                    if k.chars()
                        .next()
                        .map(|c| c.is_ascii_alphabetic())
                        .unwrap_or(false)
                    {
                        ri.ascii_header.push((k.to_lowercase(), v.to_string()));
                    }
                }
            }
        }
    }
    // World file: any sidecar whose extension ends with 'w' (tfw, jgw, wld, ...)
    for sc in sidecars {
        let e = ext_of(sc);
        if e == "wld" || (e.len() >= 3 && e.ends_with('w')) {
            if let Ok(s) = std::fs::read_to_string(sc) {
                let v: Vec<f64> = s
                    .split_whitespace()
                    .filter_map(|x| x.parse().ok())
                    .collect();
                if v.len() >= 6 {
                    ri.world_file = Some([v[0], v[1], v[2], v[3], v[4], v[5]]);
                    break;
                }
            }
        }
    }
    // CRS from .prj or .aux.xml (<SRS>WKT</SRS>)
    for sc in sidecars {
        let name = sc
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if name.ends_with(".prj") {
            if let Ok(s) = std::fs::read_to_string(sc) {
                ri.crs = crs::from_wkt(&s);
            }
        } else if name.ends_with(".aux.xml") && ri.crs.is_none() {
            if let Ok(s) = std::fs::read_to_string(sc) {
                if let (Some(a), Some(b)) = (s.find("<SRS"), s.find("</SRS>")) {
                    if let Some(gt) = s[a..].find('>') {
                        let wkt = &s[a + gt + 1..b];
                        let wkt = wkt
                            .replace("&quot;", "\"")
                            .replace("&lt;", "<")
                            .replace("&gt;", ">")
                            .replace("&amp;", "&");
                        ri.crs = crs::from_wkt(&wkt);
                    }
                }
            }
        }
    }
    ri
}

fn lidar(p: &Path) -> Option<LidarInfo> {
    let (b, _) = text::head(p, 375).ok()?;
    if b.len() < 227 || &b[0..4] != b"LASF" {
        return None;
    }
    let u32_ = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let f64_ = |o: usize| f64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let (maj, min) = (b[24], b[25]);
    let mut n = u32_(107) as u64;
    if n == 0 && b.len() >= 255 && min >= 4 {
        n = u64::from_le_bytes(b[247..255].try_into().unwrap());
    }
    Some(LidarInfo {
        version: format!("{maj}.{min}"),
        point_format: b[104] & 0x3F,
        n_points: n,
        // header order: maxX, minX, maxY, minY, maxZ, minZ
        bbox: [
            f64_(187),
            f64_(203),
            f64_(219),
            f64_(179),
            f64_(195),
            f64_(211),
        ],
    })
}

#[cfg(test)]
mod tests {
    /// Smoke test on a real folder: `CARTELLA_SAMPLES=/path cargo test smoke -- --nocapture`
    #[test]
    fn smoke() {
        let Ok(dir) = std::env::var("CARTELLA_SAMPLES") else {
            return;
        };
        let mut raw = Vec::new();
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let md = e.metadata().unwrap();
            raw.push(crate::scan::RawEntry {
                name: e.file_name().to_string_lossy().into_owned(),
                path: e.path(),
                is_dir: md.is_dir(),
                size: if md.is_file() { md.len() } else { 0 },
                modified: md.modified().ok(),
                hidden: false,
            });
        }
        let items = crate::scan::group(raw, false);
        for it in &items {
            let d = super::load(it);
            let mut s = format!("{d:?}");
            s.truncate(900);
            println!(
                "\n=== {} [{}] +{} sidecars\n{}",
                it.name,
                it.type_label,
                it.sidecars.len(),
                s
            );
        }
    }
}
