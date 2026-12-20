//! Virtual mosaics in Cartella: built from the GeoTIFFs of a folder or of a selection,
//! kept in memory under a virtual path (`<folder>/mosaic_<folder>.vrt`) until the user
//! saves them as a VRT or a GeoTIFF. Saved VRTs are read back with the same code.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use egui::ColorImage;
use geoformats::mosaic::{source_from_tiff, Mosaic, Source};

use super::pick::GridPick;
use crate::scan::{ext_of, Item, Kind};

pub const LABEL: &str = "Virtual mosaic";

fn reg() -> &'static Mutex<HashMap<PathBuf, Arc<Mosaic>>> {
    static R: OnceLock<Mutex<HashMap<PathBuf, Arc<Mosaic>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn register(p: &Path, m: Arc<Mosaic>) {
    reg().lock().unwrap().insert(p.to_path_buf(), m);
}

pub fn get(p: &Path) -> Option<Arc<Mosaic>> {
    reg().lock().unwrap().get(p).cloned()
}

/// A mosaic that exists only in memory.
pub fn is_virtual(p: &Path) -> bool {
    get(p).is_some() && !p.exists()
}

/// Virtual mosaics placed in `dir` (shown in its listing).
pub fn in_dir(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = reg()
        .lock()
        .unwrap()
        .keys()
        .filter(|p| p.parent() == Some(dir) && !p.exists())
        .cloned()
        .collect();
    v.sort();
    v
}

/// Items that can go into a mosaic.
pub fn usable(it: &Item) -> bool {
    it.kind == Kind::Raster
        && !it.is_dir
        && matches!(ext_of(&it.path).as_str(), "tif" | "tiff")
        && !crate::vfs::inside(&it.path)
}

/// A free virtual path for a new mosaic in `dir`.
pub fn new_path(dir: &Path) -> PathBuf {
    let base = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mosaic".into());
    let base: String = base
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    for k in 1..1000 {
        let name = if k == 1 {
            format!("mosaic_{base}.vrt")
        } else {
            format!("mosaic_{base}_{k}.vrt")
        };
        let p = dir.join(name);
        if !p.exists() && get(&p).is_none() {
            return p;
        }
    }
    dir.join("mosaic.vrt")
}

fn source_of(it: &Item) -> Result<Source, String> {
    let sidecars: Vec<PathBuf> = it.sidecars.iter().map(|s| s.path.clone()).collect();
    let ri = super::raster_info(&it.path, &ext_of(&it.path), it.type_label, &sidecars);
    let mut s = match source_from_tiff(&it.path) {
        Ok(s) => s,
        Err(e) => {
            // georeferenced by a world file only
            let (Some(t), Some(wf)) = (ri.tiff.as_ref(), ri.world_file) else {
                return Err(e);
            };
            if t.bands != 1 || wf[1] != 0.0 || wf[2] != 0.0 || wf[3] >= 0.0 {
                return Err(e);
            }
            let bits = t.bits.first().copied().unwrap_or(8);
            Source {
                path: it.path.clone(),
                col0: 0,
                row0: 0,
                width: t.width as usize,
                height: t.height as usize,
                x0: wf[4] - wf[0] / 2.0,
                y1: wf[5] - wf[3] / 2.0,
                res_x: wf[0],
                res_y: -wf[3],
                nodata: t.nodata.as_deref().and_then(|s| s.trim().parse().ok()),
                data_type: geoformats::mosaic::gdal_type(bits, t.sample_format)
                    .unwrap_or("Float32")
                    .into(),
                epsg: None,
                wkt: None,
            }
        }
    };
    if let Some(c) = &ri.crs {
        if s.epsg.is_none() {
            s.epsg = c.epsg;
        }
        if !c.wkt.is_empty() {
            s.wkt = Some(c.wkt.clone());
        }
    }
    Ok(s)
}

/// Mosaic of `items` (GeoTIFFs, in name order). Files that cannot join are listed in
/// `skipped`; the first usable one sets CRS and pixel size.
pub fn build(items: &[Item]) -> Result<Mosaic, String> {
    let mut items: Vec<&Item> = items.iter().filter(|it| usable(it)).collect();
    items.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
    let mut srcs = Vec::new();
    let mut skipped = Vec::new();
    for it in items {
        match source_of(it) {
            Ok(s) => srcs.push(s),
            Err(e) => skipped.push((it.path.clone(), e)),
        }
    }
    if srcs.len() < 2 {
        return Err(match skipped.first() {
            Some((p, e)) if srcs.is_empty() => format!(
                "no usable raster ({}: {e})",
                p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
            ),
            _ => "at least two single-band georeferenced GeoTIFFs are needed".into(),
        });
    }
    let mut m = Mosaic::build(srcs)?;
    skipped.append(&mut m.skipped);
    m.skipped = skipped;
    Ok(m)
}

/// Read a VRT file as a mosaic.
pub fn load_vrt(p: &Path) -> Result<Mosaic, String> {
    let text = std::fs::read_to_string(p).map_err(|e| e.to_string())?;
    Mosaic::from_vrt(p, &text, &|src: &Path| {
        let t = geoformats::tiff::read(src).ok()?;
        let bits = t.bits.first().copied().unwrap_or(8);
        Some((
            geoformats::mosaic::gdal_type(bits, t.sample_format)?.to_string(),
            t.epsg,
        ))
    })
}

/// A VRT on disk for programs that need a file (QGIS) while the mosaic is virtual.
pub fn temp_vrt(p: &Path, m: &Mosaic) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("cartella-mosaic");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let out = dir.join(p.file_name().unwrap_or_default());
    std::fs::write(&out, m.to_vrt(&out)).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Window of the mosaic re-rendered when the preview is zoomed.
pub struct MosaicScene {
    pub m: Arc<Mosaic>,
    /// extent shown by the base preview
    pub bbox: [f64; 4],
    pub w: usize,
    pub h: usize,
    pub lo: f32,
    pub hi: f32,
    pub relief: bool,
}

impl MosaicScene {
    /// Zoom where one preview pixel shows about one data cell (a bit more is allowed).
    pub fn max_zoom(&self) -> f32 {
        let px = (self.bbox[2] - self.bbox[0]) / self.w as f64;
        ((px / self.m.res_x) * 2.0).clamp(1.0, 512.0) as f32
    }

    pub fn render(&self, zoom: f64, u0: f64, v0: f64) -> (ColorImage, GridPick) {
        let bw = self.bbox[2] - self.bbox[0];
        let bh = self.bbox[3] - self.bbox[1];
        let win = [
            self.bbox[0] + u0 * bw,
            self.bbox[3] - (v0 + 1.0 / zoom) * bh,
            self.bbox[0] + (u0 + 1.0 / zoom) * bw,
            self.bbox[3] - v0 * bh,
        ];
        let grid = self.m.render(win, self.w, self.h, false);
        let cell = (win[2] - win[0]) / self.w as f64;
        let img = super::preview::shade(&grid, self.w, self.h, self.lo, self.hi, cell, self.relief);
        let g = GridPick {
            vals: grid,
            w: self.w,
            h: self.h,
            uv: [
                u0 as f32,
                v0 as f32,
                (u0 + 1.0 / zoom) as f32,
                (v0 + 1.0 / zoom) as f32,
            ],
            x_axis: Some(("X".into(), win[0], win[2])),
            y_axis: Some(("Y".into(), win[3], win[1])),
            label: "Value".into(),
            approx: cell > self.m.res_x * 1.01,
        };
        (img, g)
    }
}

/// Preview of the whole mosaic, long side `target` px.
pub fn preview(m: &Arc<Mosaic>, target: usize) -> (ColorImage, GridPick, MosaicScene, String) {
    let b = m.bbox();
    let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
    let scale = (m.width.max(m.height) as f64 / target as f64).max(1.0);
    let (w, h) = if bw >= bh {
        let w = ((m.width as f64 / scale).round() as usize).max(1);
        (w, ((w as f64 * bh / bw).round() as usize).max(1))
    } else {
        let h = ((m.height as f64 / scale).round() as usize).max(1);
        (((h as f64 * bw / bh).round() as usize).max(1), h)
    };
    let grid = m.render(b, w, h, false);
    let is_byte = m.data_type == "Byte";
    let (lo, hi) = super::preview::value_range(&grid, is_byte).unwrap_or((0.0, 1.0));
    let cell = bw / w as f64;
    let relief = !is_byte;
    let img = super::preview::shade(&grid, w, h, lo, hi, cell, relief);
    let g = GridPick {
        vals: grid,
        w,
        h,
        uv: [0.0, 0.0, 1.0, 1.0],
        x_axis: None,
        y_axis: None,
        label: "Value".into(),
        approx: scale > 1.0,
    };
    let note = format!(
        "{} × {} cells · {} sources · shown 1:{:.0}{}",
        m.width,
        m.height,
        m.sources.len(),
        scale.max(1.0),
        if scale > 1.5 { " (zoom in for detail)" } else { "" }
    );
    let scene = MosaicScene {
        m: m.clone(),
        bbox: b,
        w,
        h,
        lo,
        hi,
        relief,
    };
    (img, g, scene, note)
}

/// Statistics on the mosaic grid (exact up to 16 M cells, resampled above).
pub fn stats(m: &Mosaic) -> super::stats::Stats {
    const MAX: f64 = 16e6;
    let cells = m.width as f64 * m.height as f64;
    let f = (cells / MAX).sqrt().max(1.0);
    let (w, h) = (
        ((m.width as f64 / f) as usize).max(1),
        ((m.height as f64 / f) as usize).max(1),
    );
    let vals = m.render(m.bbox(), w, h, f <= 1.0);
    let mut s = super::stats::values_stats(&vals, None, m.width as u64, m.height as u64);
    if let super::stats::Stats::Raster(r) = &mut s {
        if f > 1.0 {
            r.source = format!("Mosaic resampled to {w} × {h} cells");
            r.exact = false;
            // cell counts refer to the mosaic grid
            let k = cells / (w as f64 * h as f64);
            for b in &mut r.bands {
                b.valid = (b.valid as f64 * k).round() as u64;
                b.total = cells as u64;
                b.nodata = b.total.saturating_sub(b.valid);
                b.sampled = true;
            }
        } else {
            r.source = "Mosaic grid, full resolution".into();
        }
    }
    s
}
