//! Data previews (vector geometry, raster, seismic section, point cloud) and the
//! locator maps. Runs in the background thread right after the metadata.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use egui::ColorImage;

use super::pick::{AttrSource, Dot, GridPick};
use super::{gpkg, segy, text, tiff as mtiff, Details};

thread_local! {
    static LAST_GRID: std::cell::RefCell<Option<GridPick>> = const { std::cell::RefCell::new(None) };
}

/// Value grid of the last single-band raster rendered on this thread.
fn take_grid() -> Option<GridPick> {
    LAST_GRID.with(|g| g.borrow_mut().take())
}

fn put_grid(g: GridPick) {
    LAST_GRID.with(|c| *c.borrow_mut() = Some(g));
}
use crate::proj::{self, Proj};
use crate::render::{self, Canvas, Rgba, View};
use crate::scan::{ext_of, Item};

pub const PREVIEW_W: usize = 760;
pub const LOCATOR_W: usize = 440;
pub const LOCATOR_H: usize = 230;
const MAX_VERTICES: usize = 3_000_000;
const MAX_VECTOR_BYTES: usize = 120 * 1024 * 1024;

#[derive(Default)]
pub struct Visuals {
    pub preview: Option<ColorImage>,
    /// Second view of the same data (e.g. XYZ as DEM), with labels for both views
    pub preview_alt: Option<ColorImage>,
    pub alt_labels: Option<(String, String)>,
    pub alt_note: Option<String>,
    /// Vector data kept for sharp re-rendering when zooming
    pub scene: Option<std::sync::Arc<VectorScene>>,
    /// Same, for the alternative view
    pub scene_alt: Option<std::sync::Arc<VectorScene>>,
    /// Values behind raster-like previews (for identify)
    pub grid: Option<std::sync::Arc<GridPick>>,
    pub grid_alt: Option<std::sync::Arc<GridPick>>,
    /// The preview is colored with a value ramp (offer the color-scale choice)
    pub uses_ramp: bool,
    /// Raster too large for an automatic preview: size and estimated rendering time
    pub large: Option<LargeRaster>,
    pub preview_note: Option<String>,
    pub legend: Vec<(String, Rgba)>,
    pub world: Option<ColorImage>,
    pub region: Option<ColorImage>,
    pub ll_bbox: Option<[f64; 4]>,
    pub location_note: Option<String>,
    /// Mosaic re-rendered from its sources when the preview is zoomed
    pub mosaic: Option<std::sync::Arc<super::mosaic::MosaicScene>>,
}

// ---------------------------------------------------------------- geometry model

#[derive(Default, Clone, Debug)]
pub struct Geoms {
    pub points: Vec<(f64, f64)>,
    pub lines: Vec<Vec<(f64, f64)>>,
    pub polys: Vec<Vec<Vec<(f64, f64)>>>,
    pub n_vertices: usize,
    pub n_features: usize,
    pub truncated: bool,
    /// Feature ordinal of each point / line / polygon
    pub fid_pts: Vec<u32>,
    pub fid_lines: Vec<u32>,
    pub fid_polys: Vec<u32>,
}

impl Geoms {
    pub fn bbox_pub(&self) -> Option<[f64; 4]> {
        self.bbox()
    }
    /// Assign `fid` to every geometry part added since the last call.
    pub fn tag(&mut self, fid: u32) {
        self.fid_pts.resize(self.points.len(), fid);
        self.fid_lines.resize(self.lines.len(), fid);
        self.fid_polys.resize(self.polys.len(), fid);
    }
    fn full(&self) -> bool {
        self.n_vertices >= MAX_VERTICES
    }
    fn bbox(&self) -> Option<[f64; 4]> {
        let mut b = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        let mut add = |p: &(f64, f64)| {
            if p.0.is_finite() && p.1.is_finite() {
                b[0] = b[0].min(p.0);
                b[1] = b[1].min(p.1);
                b[2] = b[2].max(p.0);
                b[3] = b[3].max(p.1);
            }
        };
        self.points.iter().for_each(&mut add);
        self.lines.iter().flatten().for_each(&mut add);
        self.polys.iter().flatten().flatten().for_each(&mut add);
        b[0].is_finite().then_some(b)
    }
}

pub const PALETTE: [(Rgba, Rgba); 6] = [
    ([60, 185, 105, 255], [60, 185, 105, 95]),
    ([70, 140, 235, 255], [70, 140, 235, 85]),
    ([235, 135, 50, 255], [235, 135, 50, 85]),
    ([150, 60, 170, 255], [150, 60, 170, 70]),
    ([200, 40, 60, 255], [200, 40, 60, 70]),
    ([90, 90, 90, 255], [90, 90, 90, 70]),
];

/// Vector layers with the view used for the base preview; can be re-rendered at any zoom.
pub struct VectorScene {
    pub layers: Vec<(Geoms, (Rgba, Rgba))>,
    /// Attribute source of each layer
    pub sources: Vec<AttrSource>,
    /// Individually colored points (XYZ / CSV point views)
    pub dots: Vec<Dot>,
    pub dot_r: f64,
    pub dot_source: AttrSource,
    pub view: View,
    pub w: usize,
    pub h: usize,
}

impl VectorScene {
    /// Render the window [u0, u0 + 1/zoom] × [v0, v0 + 1/zoom] of the base image at full size.
    pub fn render(&self, zoom: f64, u0: f64, v0: f64) -> ColorImage {
        let b = self.view;
        let v = View {
            x0: b.x0,
            y1: b.y1,
            sx: b.sx * zoom,
            sy: b.sy * zoom,
            ox: (b.ox - u0 * self.w as f64) * zoom,
            oy: (b.oy - v0 * self.h as f64) * zoom,
        };
        let mut cv = Canvas::new(self.w, self.h, [0, 0, 0, 0]);
        for (g, col) in &self.layers {
            draw_geoms(&mut cv, &v, g, *col);
        }
        let r = if zoom >= 4.0 {
            self.dot_r.max(2.4)
        } else {
            self.dot_r
        };
        let (w, h) = (self.w as f64 + r + 2.0, self.h as f64 + r + 2.0);
        for &Dot { x, y, c, .. } in &self.dots {
            let (px, py) = v.px(x, y);
            if px < -r - 2.0 || py < -r - 2.0 || px > w || py > h {
                continue;
            }
            if r > 0.0 {
                cv.dot(px, py, r, c);
            } else {
                cv.blend(px as i64, py as i64, c, 1.0);
            }
        }
        cv.into_image()
    }
}

fn draw_geoms(cv: &mut Canvas, v: &View, g: &Geoms, color: (Rgba, Rgba)) {
    for feat in &g.polys {
        let rings: Vec<Vec<(f64, f64)>> = feat
            .iter()
            .map(|r| r.iter().map(|&(x, y)| v.px(x, y)).collect())
            .collect();
        cv.fill_rings(&rings, color.1);
        for r in &rings {
            cv.polyline_w(r, color.0, 1.6);
        }
    }
    for l in &g.lines {
        let pts: Vec<(f64, f64)> = l.iter().map(|&(x, y)| v.px(x, y)).collect();
        cv.polyline_w(&pts, color.0, 1.8);
    }
    let n = g.points.len();
    let many = n > 20_000;
    let r = if n < 2_000 { 4.0 } else { 2.6 };
    for &(x, y) in &g.points {
        let (px, py) = v.px(x, y);
        if many {
            cv.blend(px as i64, py as i64, color.0, 1.0);
        } else {
            cv.dot(px, py, r + 1.0, [255, 255, 255, 230]);
            cv.dot(px, py, r, color.0);
        }
    }
}

/// Scattered points must cover at least this fraction of their bounding box
/// (after binning and gap filling) to be offered as an interpolated surface.
const MIN_SURFACE_COVERAGE: f32 = 0.3;

pub fn canvas_pub(b: [f64; 4], geographic: bool) -> (Canvas, View) {
    canvas_for(b, geographic)
}

fn canvas_for(b: [f64; 4], geographic: bool) -> (Canvas, View) {
    let ys = if geographic {
        1.0 / ((b[1] + b[3]) / 2.0).to_radians().cos().max(0.2)
    } else {
        1.0
    };
    let bw = (b[2] - b[0]).max(1e-9);
    let bh = ((b[3] - b[1]) * ys).max(1e-9);
    let aspect = (bh / bw).clamp(0.35, 1.3);
    let w = PREVIEW_W;
    let h = (w as f64 * aspect) as usize;
    let mut bb = b;
    if b[2] - b[0] < 1e-9 || b[3] - b[1] < 1e-9 {
        // single point / degenerate: pad
        let pad = ((b[2] - b[0]).max(b[3] - b[1])).max(1.0);
        bb = [b[0] - pad, b[1] - pad, b[2] + pad, b[3] + pad];
    }
    let cv = Canvas::new(w, h, [0, 0, 0, 0]);
    let v = View::fit(bb, w, h, 10.0, ys);
    (cv, v)
}

// ---------------------------------------------------------------- shapefile

pub fn read_shp_geoms(path: &Path) -> Result<Geoms, String> {
    let (b, truncated) = text::head(path, MAX_VECTOR_BYTES).map_err(|e| e.to_string())?;
    let mut g = Geoms {
        truncated,
        ..Default::default()
    };
    let le_i32 = |o: usize| i32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let le_f64 = |o: usize| f64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let mut pos = 100;
    while pos + 12 <= b.len() && !g.full() {
        let clen = i32::from_be_bytes(b[pos + 4..pos + 8].try_into().unwrap()) as usize * 2;
        let start = pos + 8;
        let end = start + clen;
        if end > b.len() || clen < 4 {
            g.truncated = true;
            break;
        }
        let st = le_i32(start);
        let r = start;
        g.n_features += 1;
        match st {
            1 | 11 | 21 if clen >= 20 => g.points.push((le_f64(r + 4), le_f64(r + 12))),
            8 | 18 | 28 if clen >= 40 => {
                let n = le_i32(r + 36).max(0) as usize;
                for i in 0..n {
                    let o = r + 40 + i * 16;
                    if o + 16 > end {
                        break;
                    }
                    g.points.push((le_f64(o), le_f64(o + 8)));
                }
                g.n_vertices += n;
            }
            3 | 13 | 23 | 5 | 15 | 25 | 31 if clen >= 44 => {
                let np = le_i32(r + 36).max(0) as usize;
                let n = le_i32(r + 40).max(0) as usize;
                let parts_at = r + 44;
                let pts_at = parts_at + 4 * np + if st == 31 { 4 * np } else { 0 };
                if pts_at + n * 16 > end {
                    pos = end;
                    continue;
                }
                let mut parts: Vec<Vec<(f64, f64)>> = Vec::with_capacity(np);
                for k in 0..np {
                    let s = le_i32(parts_at + 4 * k).max(0) as usize;
                    let e = if k + 1 < np {
                        le_i32(parts_at + 4 * (k + 1)).max(0) as usize
                    } else {
                        n
                    };
                    let mut part = Vec::with_capacity(e.saturating_sub(s));
                    for i in s..e.min(n) {
                        let o = pts_at + i * 16;
                        part.push((le_f64(o), le_f64(o + 8)));
                    }
                    parts.push(part);
                }
                g.n_vertices += n;
                if matches!(st, 3 | 13 | 23) {
                    g.lines.extend(parts);
                } else {
                    g.polys.push(parts);
                }
            }
            _ => {}
        }
        g.tag((g.n_features - 1) as u32);
        pos = end;
    }
    if g.full() {
        g.truncated = true;
    }
    Ok(g)
}

// ---------------------------------------------------------------- WKB / GeoPackage

struct Wkb<'a> {
    b: &'a [u8],
    pos: usize,
}

impl Wkb<'_> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.pos)?;
        self.pos += 1;
        Some(v)
    }
    fn u32(&mut self, le: bool) -> Option<u32> {
        let s: [u8; 4] = self.b.get(self.pos..self.pos + 4)?.try_into().ok()?;
        self.pos += 4;
        Some(if le {
            u32::from_le_bytes(s)
        } else {
            u32::from_be_bytes(s)
        })
    }
    fn f64(&mut self, le: bool) -> Option<f64> {
        let s: [u8; 8] = self.b.get(self.pos..self.pos + 8)?.try_into().ok()?;
        self.pos += 8;
        Some(if le {
            f64::from_le_bytes(s)
        } else {
            f64::from_be_bytes(s)
        })
    }
    fn coords(&mut self, le: bool, dims: usize, n: usize) -> Option<Vec<(f64, f64)>> {
        if n > 50_000_000 {
            return None;
        }
        let mut v = Vec::with_capacity(n.min(1 << 20));
        for _ in 0..n {
            let x = self.f64(le)?;
            let y = self.f64(le)?;
            for _ in 2..dims {
                self.f64(le)?;
            }
            v.push((x, y));
        }
        Some(v)
    }
    fn geom(&mut self, g: &mut Geoms) -> Option<()> {
        let le = self.u8()? == 1;
        let raw = self.u32(le)?;
        let mut dims = 2;
        if raw & 0x8000_0000 != 0 {
            dims += 1;
        }
        if raw & 0x4000_0000 != 0 {
            dims += 1;
        }
        if raw & 0x2000_0000 != 0 {
            self.u32(le)?; // EWKB SRID
        }
        let t = raw & 0x0FFF_FFFF;
        let (base, iso) = (t % 1000, t / 1000);
        dims += match iso {
            1 | 2 => 1,
            3 => 2,
            _ => 0,
        };
        match base {
            1 => {
                let c = self.coords(le, dims, 1)?;
                if c[0].0.is_finite() {
                    g.points.push(c[0]);
                }
                g.n_vertices += 1;
            }
            2 => {
                let n = self.u32(le)? as usize;
                let c = self.coords(le, dims, n)?;
                g.n_vertices += n;
                g.lines.push(c);
            }
            3 => {
                let nr = self.u32(le)? as usize;
                let mut rings = Vec::new();
                for _ in 0..nr {
                    let n = self.u32(le)? as usize;
                    g.n_vertices += n;
                    rings.push(self.coords(le, dims, n)?);
                }
                g.polys.push(rings);
            }
            4..=7 => {
                let n = self.u32(le)? as usize;
                for _ in 0..n {
                    self.geom(g)?;
                }
            }
            _ => return None,
        }
        Some(())
    }
}

pub fn parse_gpkg_blob(blob: &[u8], g: &mut Geoms) -> bool {
    let wkb = if blob.len() >= 8 && &blob[0..2] == b"GP" {
        let flags = blob[3];
        if flags & 0x10 != 0 {
            return true; // empty geometry
        }
        let env = match (flags >> 1) & 7 {
            1 => 32,
            2 | 3 => 48,
            4 => 64,
            _ => 0,
        };
        match blob.get(8 + env..) {
            Some(w) => w,
            None => return false,
        }
    } else {
        blob
    };
    Wkb { b: wkb, pos: 0 }.geom(g).is_some()
}

fn gpkg_layer_geoms(path: &Path, layer: &str, col: &str, limit: usize) -> Result<Geoms, String> {
    let c = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    let q = format!(
        "SELECT \"{}\" FROM \"{}\" LIMIT {}",
        col.replace('"', "\"\""),
        layer.replace('"', "\"\""),
        limit + 1
    );
    let mut st = c.prepare(&q).map_err(|e| e.to_string())?;
    let mut rows = st.query([]).map_err(|e| e.to_string())?;
    let mut g = Geoms::default();
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        if g.n_features >= limit || g.full() {
            g.truncated = true;
            break;
        }
        if let Ok(blob) = r.get_ref(0).and_then(|v| v.as_blob().map_err(Into::into)) {
            parse_gpkg_blob(blob, &mut g);
        }
        g.tag(g.n_features as u32);
        g.n_features += 1;
    }
    Ok(g)
}

// ---------------------------------------------------------------- raster

fn to_f32(d: tiff::decoder::DecodingResult) -> (Vec<f32>, bool) {
    use tiff::decoder::DecodingResult as D;
    match d {
        D::U8(v) => (v.into_iter().map(|x| x as f32).collect(), true),
        D::U16(v) => (v.into_iter().map(|x| x as f32).collect(), false),
        D::U32(v) => (v.into_iter().map(|x| x as f32).collect(), false),
        D::U64(v) => (v.into_iter().map(|x| x as f32).collect(), false),
        D::I8(v) => (v.into_iter().map(|x| x as f32).collect(), false),
        D::I16(v) => (v.into_iter().map(|x| x as f32).collect(), false),
        D::I32(v) => (v.into_iter().map(|x| x as f32).collect(), false),
        D::I64(v) => (v.into_iter().map(|x| x as f32).collect(), false),
        D::F32(v) => (v, false),
        D::F64(v) => (v.into_iter().map(|x| x as f32).collect(), false),
        D::F16(v) => (v.into_iter().map(f32::from).collect(), false),
    }
}

fn percentiles(vals: &[f32], nodata: Option<f32>, lo: f32, hi: f32) -> Option<(f32, f32)> {
    let step = (vals.len() / 200_000).max(1);
    let mut s: Vec<f32> = vals
        .iter()
        .step_by(step)
        .copied()
        .filter(|v| v.is_finite() && Some(*v) != nodata && v.abs() < 1e30)
        .collect();
    if s.is_empty() {
        return None;
    }
    s.sort_by(|a, b| a.total_cmp(b));
    let a = s[((s.len() - 1) as f32 * lo) as usize];
    let b = s[((s.len() - 1) as f32 * hi) as usize];
    Some((a, if b > a { b } else { a + 1.0 }))
}

/// Render a raster band set (interleaved or band-sequential) to an image, with hillshade for single-band data.
#[allow(clippy::too_many_arguments)]
pub fn render_raster(
    vals: &[f32],
    w: usize,
    h: usize,
    bands: usize,
    band_seq: bool,
    is_u8: bool,
    nodata: Option<f32>,
    cell: f64,
) -> ColorImage {
    render_raster_sized(vals, w, h, bands, band_seq, is_u8, nodata, cell, PREVIEW_W)
}

#[allow(clippy::too_many_arguments)]
pub fn render_raster_sized(
    vals: &[f32],
    w: usize,
    h: usize,
    bands: usize,
    band_seq: bool,
    is_u8: bool,
    nodata: Option<f32>,
    cell: f64,
    max_side: usize,
) -> ColorImage {
    let scale = (w.max(h) as f64 / max_side as f64).max(1.0);
    let ow = ((w as f64 / scale) as usize).max(1);
    let oh = ((h as f64 / scale) as usize).max(1);
    let get = |b: usize, x: usize, y: usize| -> f32 {
        if band_seq {
            vals[b * w * h + y * w + x]
        } else {
            vals[(y * w + x) * bands + b]
        }
    };
    let mut cv = Canvas::new(ow, oh, [0, 0, 0, 0]);
    if bands >= 3 {
        let ranges: Vec<(f32, f32)> = (0..3)
            .map(|b| {
                if is_u8 {
                    (0.0, 255.0)
                } else {
                    let band: Vec<f32> = (0..w * h)
                        .step_by(((w * h) / 100_000).max(1))
                        .map(|i| get(b, i % w, i / w))
                        .collect();
                    percentiles(&band, nodata, 0.02, 0.98).unwrap_or((0.0, 255.0))
                }
            })
            .collect();
        for oy in 0..oh {
            for ox in 0..ow {
                let (x, y) = (
                    ((ox as f64 + 0.5) * scale) as usize,
                    ((oy as f64 + 0.5) * scale) as usize,
                );
                let (x, y) = (x.min(w - 1), y.min(h - 1));
                let mut c = [0u8; 4];
                let mut all_nd = true;
                for b in 0..3 {
                    let v = get(b, x, y);
                    if Some(v) != nodata {
                        all_nd = false;
                    }
                    let (lo, hi) = ranges[b];
                    c[b] = (((v - lo) / (hi - lo)).clamp(0.0, 1.0) * 255.0) as u8;
                }
                c[3] = if all_nd && nodata.is_some() { 0 } else { 255 };
                if bands >= 4 && is_u8 {
                    c[3] = get(3, x, y) as u8;
                }
                cv.set(ox, oy, c);
            }
        }
        return cv.into_image();
    }
    // single band, resampled first
    let mut grid = vec![f32::NAN; ow * oh];
    for oy in 0..oh {
        for ox in 0..ow {
            let (x, y) = (
                (((ox as f64 + 0.5) * scale) as usize).min(w - 1),
                (((oy as f64 + 0.5) * scale) as usize).min(h - 1),
            );
            let v = get(0, x, y);
            if v.is_finite() && Some(v) != nodata && v.abs() < 1e30 {
                grid[oy * ow + ox] = v;
            }
        }
    }
    let Some((lo, hi)) = percentiles(
        &grid,
        None,
        if is_u8 { 0.0 } else { 0.02 },
        if is_u8 { 1.0 } else { 0.98 },
    ) else {
        return cv.into_image();
    };
    put_grid(GridPick {
        vals: grid.clone(),
        w: ow,
        h: oh,
        uv: [0.0, 0.0, 1.0, 1.0],
        x_axis: None,
        y_axis: None,
        label: "Value".into(),
        approx: scale > 1.0,
    });
    shade(&grid, ow, oh, lo, hi, cell * scale, !is_u8)
}

/// Colour range of a value grid (2–98 % percentiles; full range for 8-bit data).
pub fn value_range(grid: &[f32], is_u8: bool) -> Option<(f32, f32)> {
    percentiles(
        grid,
        None,
        if is_u8 { 0.0 } else { 0.02 },
        if is_u8 { 1.0 } else { 0.98 },
    )
}

/// Colour a single-band grid (NaN = transparent): ramp between `lo` and `hi`, with
/// hillshade when `relief`. `cell` is the cell size in map units.
pub fn shade(grid: &[f32], ow: usize, oh: usize, lo: f32, hi: f32, cell: f64, relief: bool) -> ColorImage {
    let mut cv = Canvas::new(ow, oh, [0, 0, 0, 0]);
    let cell = cell.max(1e-9) as f32;
    for oy in 0..oh {
        for ox in 0..ow {
            let v = grid[oy * ow + ox];
            if !v.is_finite() {
                continue;
            }
            let t = (v - lo) / (hi - lo);
            let c = if relief {
                let at = |dx: i64, dy: i64| -> f32 {
                    let xx = (ox as i64 + dx).clamp(0, ow as i64 - 1) as usize;
                    let yy = (oy as i64 + dy).clamp(0, oh as i64 - 1) as usize;
                    let g = grid[yy * ow + xx];
                    if g.is_finite() {
                        g
                    } else {
                        v
                    }
                };
                let dzdx = (at(1, 0) - at(-1, 0)) / (2.0 * cell);
                let dzdy = (at(0, 1) - at(0, -1)) / (2.0 * cell);
                let slope = (dzdx * dzdx + dzdy * dzdy).sqrt().atan();
                let aspect = dzdy.atan2(-dzdx);
                let (zen, az) = (45f32.to_radians(), (360.0f32 - 315.0 + 90.0).to_radians());
                let shade = (zen.cos() * slope.cos()
                    + zen.sin() * slope.sin() * (az - aspect).cos())
                .clamp(0.0, 1.0);
                let base = render::ramp_terrain(t);
                let k = 0.45 + 0.55 * shade;
                [
                    (base[0] as f32 * k) as u8,
                    (base[1] as f32 * k) as u8,
                    (base[2] as f32 * k) as u8,
                    255,
                ]
            } else if render::ramp_index() > 0 {
                render::ramp_terrain(t)
            } else {
                let g = (t.clamp(0.0, 1.0) * 255.0) as u8;
                [g, g, g, 255]
            };
            cv.set(ox, oy, c);
        }
    }
    cv.into_image()
}

/// Progress / cancel flag of a full-resolution raster preview.
#[derive(Default)]
pub struct FullProgress {
    pub done: std::sync::atomic::AtomicU32,
    pub total: std::sync::atomic::AtomicU32,
    pub cancel: std::sync::atomic::AtomicBool,
}

#[derive(Clone, Debug)]
pub struct LargeRaster {
    pub w: usize,
    pub h: usize,
    /// Estimated seconds for a decimated full-resolution read
    pub est_secs: f64,
    /// Data blocks (strips / tiles) that have to be decoded
    pub chunks: u32,
}

pub enum TiffPrevError {
    TooLarge(LargeRaster),
    Other(String),
}

impl From<String> for TiffPrevError {
    fn from(s: String) -> Self {
        TiffPrevError::Other(s)
    }
}

impl From<&str> for TiffPrevError {
    fn from(s: &str) -> Self {
        TiffPrevError::Other(s.into())
    }
}

/// Decode a (Geo)TIFF to an image whose long side is about `target` px, using internal overviews.
pub fn tiff_image(
    path: &Path,
    info: &mtiff::TiffInfo,
    target: usize,
) -> Result<(ColorImage, String), String> {
    tiff_image_ex(path, info, target, None).map_err(|e| match e {
        TiffPrevError::TooLarge(l) => {
            format!(
                "{} × {} px without internal overviews: too large for a quick preview",
                l.w, l.h
            )
        }
        TiffPrevError::Other(s) => s,
    })
}

/// Which strips / tiles hold the pixels sampled for a decimated preview.
fn sampled_chunks(
    w: usize,
    h: usize,
    cw: usize,
    ch: usize,
    strips: bool,
    n: u32,
    scale: f64,
) -> Vec<bool> {
    let ow = ((w as f64 / scale) as usize).max(1);
    let oh = ((h as f64 / scale) as usize).max(1);
    let rows: Vec<usize> = (0..oh)
        .map(|o| (((o as f64 + 0.5) * scale) as usize).min(h - 1))
        .collect();
    let cols: Vec<usize> = (0..ow)
        .map(|o| (((o as f64 + 0.5) * scale) as usize).min(w - 1))
        .collect();
    let across = w.div_ceil(cw).max(1);
    let mut need = vec![false; n as usize];
    for &r in &rows {
        if strips {
            if let Some(x) = need.get_mut(r / ch) {
                *x = true;
            }
        } else {
            let ty = r / ch;
            let mut last = usize::MAX;
            for &c in &cols {
                let tx = c / cw;
                if tx != last {
                    if let Some(x) = need.get_mut(ty * across + tx) {
                        *x = true;
                    }
                    last = tx;
                }
            }
        }
    }
    need
}

/// Decimated full-resolution read: only the strips / tiles containing sampled pixels.
#[allow(clippy::too_many_arguments)]
fn tiff_decimated<R: std::io::Read + std::io::Seek>(
    dec: &mut tiff::decoder::Decoder<R>,
    info: &mtiff::TiffInfo,
    path: &Path,
    w: usize,
    h: usize,
    target: usize,
    prog: &FullProgress,
) -> Result<(ColorImage, String), TiffPrevError> {
    use std::sync::atomic::Ordering;
    use tiff::decoder::ChunkType;
    let strips = matches!(dec.get_chunk_type(), ChunkType::Strip);
    let (cw, ch) = dec.chunk_dimensions();
    let (cw, ch) = (cw.max(1) as usize, ch.max(1) as usize);
    let planar = info.planar == 2 && info.bands > 1;
    let n_all = if strips {
        dec.strip_count()
    } else {
        dec.tile_count()
    }
    .map_err(|e| e.to_string())?;
    let n = if planar {
        n_all / info.bands.max(1) as u32
    } else {
        n_all
    };
    let bands_in = if planar {
        1
    } else {
        info.bands.max(1) as usize
    };
    let bands = bands_in.min(4);
    let scale = (w.max(h) as f64 / target as f64).max(1.0);
    let ow = ((w as f64 / scale) as usize).max(1);
    let oh = ((h as f64 / scale) as usize).max(1);
    let need = sampled_chunks(w, h, cw, ch, strips, n, scale);
    let total = need.iter().filter(|x| **x).count() as u32;
    prog.total.store(total, Ordering::Relaxed);
    let across = w.div_ceil(cw).max(1);
    let mut out = vec![f32::NAN; ow * oh * bands];
    let mut is_u8 = false;
    let mut done = 0u32;
    for c in 0..n {
        if !need[c as usize] {
            continue;
        }
        if prog.cancel.load(Ordering::Relaxed) {
            return Err(TiffPrevError::Other("Cancelled".into()));
        }
        let (x0, y0) = if strips {
            (0, c as usize * ch)
        } else {
            ((c as usize % across) * cw, (c as usize / across) * ch)
        };
        let (dw, dh) = dec.chunk_data_dimensions(c);
        let (dw, dh) = (dw as usize, dh as usize);
        let (vals, u8f) = to_f32(dec.read_chunk(c).map_err(|e| e.to_string())?);
        is_u8 = u8f;
        // tiles may be padded to the full tile size
        let stride = if vals.len() >= cw * ch * bands_in && !strips {
            cw
        } else {
            dw
        };
        let oy0 = ((y0 as f64 / scale) - 0.5).floor().max(0.0) as usize;
        let oy1 = ((((y0 + dh) as f64) / scale) + 0.5).ceil().min(oh as f64) as usize;
        let ox0 = ((x0 as f64 / scale) - 0.5).floor().max(0.0) as usize;
        let ox1 = ((((x0 + dw) as f64) / scale) + 0.5).ceil().min(ow as f64) as usize;
        for oy in oy0..oy1 {
            let sy = (((oy as f64 + 0.5) * scale) as usize).min(h - 1);
            if sy < y0 || sy >= y0 + dh {
                continue;
            }
            for ox in ox0..ox1 {
                let sx = (((ox as f64 + 0.5) * scale) as usize).min(w - 1);
                if sx < x0 || sx >= x0 + dw {
                    continue;
                }
                let si = ((sy - y0) * stride + (sx - x0)) * bands_in;
                for b in 0..bands {
                    if let Some(v) = vals.get(si + b) {
                        out[(oy * ow + ox) * bands + b] = *v;
                    }
                }
            }
        }
        done += 1;
        prog.done.store(done, Ordering::Relaxed);
    }
    let nodata = info
        .nodata
        .as_ref()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .or_else(|| mtiff::implicit_nodata(path, info).map(|v| v as f32));
    let mut cell = info.pixel_scale.map(|p| p[0]).unwrap_or(1.0) * (w as f64 / ow as f64);
    if info
        .epsg
        .map(|e| (4000..5000).contains(&e))
        .unwrap_or(false)
        || info.model_type == Some(2)
    {
        cell *= 111_000.0;
    }
    let is_u8 = is_u8 || info.photometric == 2;
    let img = render_raster_sized(&out, ow, oh, bands, false, is_u8, nodata, cell, target);
    let mut note = format!(
        "Full resolution, every {:.0}th pixel ({ow} × {oh})",
        scale.round()
    );
    if planar {
        note.push_str(" · band 1 only");
    }
    Ok((img, note))
}

/// Estimate the time of a decimated read by decoding a few sampled blocks.
fn estimate_decimated<R: std::io::Read + std::io::Seek>(
    dec: &mut tiff::decoder::Decoder<R>,
    info: &mtiff::TiffInfo,
    w: usize,
    h: usize,
    target: usize,
    file_size: u64,
) -> LargeRaster {
    use tiff::decoder::ChunkType;
    let strips = matches!(dec.get_chunk_type(), ChunkType::Strip);
    let (cw, ch) = dec.chunk_dimensions();
    let (cw, ch) = (cw.max(1) as usize, ch.max(1) as usize);
    let n_all = if strips {
        dec.strip_count()
    } else {
        dec.tile_count()
    }
    .unwrap_or(1);
    let planar = info.planar == 2 && info.bands > 1;
    let n = if planar {
        n_all / info.bands.max(1) as u32
    } else {
        n_all
    };
    let scale = (w.max(h) as f64 / target as f64).max(1.0);
    let need = sampled_chunks(w, h, cw, ch, strips, n, scale);
    let idx: Vec<u32> = (0..n).filter(|c| need[*c as usize]).collect();
    let total = idx.len() as u32;
    let bps =
        (info.bits.first().copied().unwrap_or(8).max(8) as usize / 8) * info.bands.max(1) as usize;
    let chunk_bytes = cw * ch * bps;
    let mut est = None;
    if chunk_bytes < 96 * 1024 * 1024 && !idx.is_empty() {
        let probe: Vec<u32> = [0, idx.len() / 2, idx.len() - 1]
            .iter()
            .map(|&i| idx[i])
            .collect();
        let t0 = std::time::Instant::now();
        let mut ok = 0;
        for c in &probe {
            if dec.read_chunk(*c).is_ok() {
                ok += 1;
            }
        }
        if ok > 0 {
            est = Some(t0.elapsed().as_secs_f64() / ok as f64 * total as f64);
        }
    }
    let est_secs = est.unwrap_or_else(|| {
        // fallback: share of the file to read at ~80 MB/s
        file_size as f64 * (total as f64 / n.max(1) as f64) / 80e6
    });
    LargeRaster {
        w,
        h,
        est_secs: est_secs.max(0.5),
        chunks: total,
    }
}

/// Like `tiff_image`; for large rasters without overviews either returns an estimate
/// (`full` = None) or renders a decimated full-resolution read.
pub fn tiff_image_ex(
    path: &Path,
    info: &mtiff::TiffInfo,
    target: usize,
    prog: Option<&FullProgress>,
) -> Result<(ColorImage, String), TiffPrevError> {
    use tiff::decoder::{Decoder, Limits};
    use tiff::tags::Tag;
    let f = File::open(path).map_err(|e| e.to_string())?;
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut dec = Decoder::new(BufReader::new(f))
        .map_err(|e| e.to_string())?
        .with_limits(Limits::unlimited());
    let mut cands = Vec::new();
    let mut idx = 0usize;
    loop {
        let (w, h) = dec.dimensions().map_err(|e| e.to_string())?;
        let sub = dec
            .find_tag_unsigned::<u32>(Tag::NewSubfileType)
            .ok()
            .flatten()
            .unwrap_or(0);
        if sub & 4 == 0 {
            cands.push((idx, w as usize, h as usize));
        }
        if !dec.more_images() || idx >= 32 {
            break;
        }
        if dec.next_image().is_err() {
            break;
        }
        idx += 1;
    }
    let full = cands.first().copied().ok_or("no image")?;
    let mut chosen = full;
    for &c in cands.iter().skip(1) {
        if c.1.max(c.2) >= target * 6 / 10 && c.1 < chosen.1 {
            chosen = c;
        }
    }
    if chosen.0 == 0 && (full.1 * full.2 > 30_000_000 || size > 400 * 1024 * 1024) {
        dec.seek_to_image(0).map_err(|e| e.to_string())?;
        return match prog {
            Some(p) => tiff_decimated(&mut dec, info, path, full.1, full.2, target, p),
            None => Err(TiffPrevError::TooLarge(estimate_decimated(
                &mut dec, info, full.1, full.2, target, size,
            ))),
        };
    }
    dec.seek_to_image(chosen.0).map_err(|e| e.to_string())?;
    let (w, h) = (chosen.1, chosen.2);
    let data = dec.read_image().map_err(|e| e.to_string())?;
    let (vals, is_u8) = to_f32(data);
    let bands = (vals.len() / (w * h).max(1)).max(1);
    let band_seq = info.planar == 2 && bands > 1;
    let nodata = info
        .nodata
        .as_ref()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .or_else(|| mtiff::implicit_nodata(path, info).map(|v| v as f32));
    let mut cell = info.pixel_scale.map(|p| p[0]).unwrap_or(1.0) * (full.1 as f64 / w as f64);
    if info
        .epsg
        .map(|e| (4000..5000).contains(&e))
        .unwrap_or(false)
        || info.model_type == Some(2)
    {
        cell *= 111_000.0;
    }
    let is_u8 = is_u8 || info.photometric == 2;
    let img = render_raster_sized(&vals, w, h, bands, band_seq, is_u8, nodata, cell, target);
    let note = if chosen.0 != 0 {
        format!("From internal overview {w} × {h}")
    } else {
        String::new()
    };
    Ok((img, note))
}

/// Pixel bytes above which an ERDAS image without overviews gets no automatic
/// preview (every block has to be read).
const HFA_MAX_PREVIEW_BYTES: u64 = 600 * 1024 * 1024;

/// Preview of an ERDAS Imagine image: RGB from the first three bands when they are
/// 8-bit, otherwise the first band with the colour ramp; sampled to about 1400 px.
fn hfa_image(path: &Path, hi: &geoformats::hfa::ImgInfo) -> Result<(ColorImage, String), String> {
    use geoformats::hfa::{self, PixelType};
    let b0 = hi.bands.first().ok_or("no bands")?;
    let (w, h) = (b0.width, b0.height);
    let bytes = (w as u64 * h as u64 * b0.pixel_type.bits() as u64).div_ceil(8);
    if bytes > HFA_MAX_PREVIEW_BYTES {
        return Err(format!(
            "{} × {} pixels, {} MB per band without overviews: too large for an automatic preview",
            w,
            h,
            bytes / (1024 * 1024)
        ));
    }
    let rgb = hi.bands.len() >= 3
        && hi.bands[..3]
            .iter()
            .all(|b| b.pixel_type == PixelType::U8 && b.width == w && b.height == h);
    let step = w.max(h).div_ceil(1400).max(1);
    let nb = if rgb { 3 } else { 1 };
    let mut vals = Vec::new();
    let (mut sw, mut sh) = (0, 0);
    for b in &hi.bands[..nb] {
        let (v, ww, hh) = hfa::read_band_sampled(path, b, step)?;
        vals.extend(v);
        sw = ww;
        sh = hh;
    }
    let cell = hi.transform().map(|t| t[1] * step as f64).unwrap_or(step as f64);
    let nodata = if rgb { None } else { b0.nodata.map(|v| v as f32) };
    let img = render_raster(&vals, sw, sh, nb, true, b0.pixel_type == PixelType::U8, nodata, cell);
    let mut note = format!("{} × {} px", w, h);
    if step > 1 {
        note.push_str(&format!(" · shown 1:{step}"));
    }
    if rgb {
        note.push_str(" · bands 1-2-3 as RGB");
    } else if hi.bands.len() > 1 {
        note.push_str(&format!(" · band 1 of {}", hi.bands.len()));
    }
    Ok((img, note))
}

pub struct AsciiGrid {
    pub ncols: usize,
    pub nrows: usize,
    pub xll: f64,
    pub yll: f64,
    pub cell: f64,
    pub nodata: Option<f32>,
    pub vals: Vec<f32>,
}

pub fn read_ascii_grid(path: &Path) -> Result<AsciiGrid, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > 150 * 1024 * 1024 {
        return Err("ASCII grid too large for preview".into());
    }
    let s = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut it = s.split_whitespace().peekable();
    let (mut ncols, mut nrows, mut xll, mut yll, mut cell, mut nodata) =
        (0usize, 0usize, 0.0, 0.0, 1.0, None);
    let mut center = (false, false);
    while let Some(k) = it.peek() {
        if !k
            .chars()
            .next()
            .map(|c| c.is_ascii_alphabetic())
            .unwrap_or(false)
        {
            break;
        }
        let k = it.next().unwrap().to_ascii_lowercase();
        let v = it.next().unwrap_or("0");
        match k.as_str() {
            "ncols" => ncols = v.parse().unwrap_or(0),
            "nrows" => nrows = v.parse().unwrap_or(0),
            "xllcorner" => xll = v.parse().unwrap_or(0.0),
            "yllcorner" => yll = v.parse().unwrap_or(0.0),
            "xllcenter" => {
                xll = v.parse().unwrap_or(0.0);
                center.0 = true
            }
            "yllcenter" => {
                yll = v.parse().unwrap_or(0.0);
                center.1 = true
            }
            "cellsize" => cell = v.parse().unwrap_or(1.0),
            "nodata_value" => nodata = v.parse().ok(),
            _ => {}
        }
    }
    if center.0 {
        xll -= cell / 2.0;
    }
    if center.1 {
        yll -= cell / 2.0;
    }
    if ncols == 0 || nrows == 0 {
        return Err("invalid ASCII grid header".into());
    }
    let vals: Vec<f32> = it
        .take(ncols * nrows)
        .map(|t| t.parse().unwrap_or(f32::NAN))
        .collect();
    if vals.len() < ncols * nrows {
        return Err("ASCII grid: not enough values".into());
    }
    Ok(AsciiGrid {
        ncols,
        nrows,
        xll,
        yll,
        cell,
        nodata,
        vals,
    })
}

// ---------------------------------------------------------------- SEG-Y section

pub fn ibm_to_f32(b: [u8; 4]) -> f32 {
    let v = u32::from_be_bytes(b);
    if v & 0x00FF_FFFF == 0 {
        return 0.0;
    }
    let sign = if v >> 31 == 1 { -1.0 } else { 1.0 };
    let exp = ((v >> 24) & 0x7F) as i32 - 64;
    let mant = (v & 0x00FF_FFFF) as f64 / 16_777_216.0;
    (sign * mant * 16f64.powi(exp)) as f32
}

fn segy_section(path: &Path, s: &segy::SegyInfo) -> Result<(ColorImage, String), String> {
    let fmt = s.format_code;
    let bps = match fmt {
        1 | 2 | 5 => 4,
        3 => 2,
        8 => 1,
        _ => return Err(format!("sample format {fmt} not supported for preview")),
    };
    let ns = s.samples_per_trace as usize;
    let ntot = s.n_traces.unwrap_or(0) as usize;
    if ns == 0 || ntot == 0 {
        return Err("no traces".into());
    }
    let ntr = ntot.min(2000);
    let trace_len = 240 + ns * bps;
    let start = 3600 + 3200 * (s.ext_headers.max(0) as u64);
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; ntr * trace_len];
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    let le = s.little_endian;
    let sample = |t: &[u8], i: usize| -> f32 {
        let o = 240 + i * bps;
        match fmt {
            1 => ibm_to_f32([t[o], t[o + 1], t[o + 2], t[o + 3]]),
            2 => {
                let a = [t[o], t[o + 1], t[o + 2], t[o + 3]];
                (if le {
                    i32::from_le_bytes(a)
                } else {
                    i32::from_be_bytes(a)
                }) as f32
            }
            5 => {
                let a = [t[o], t[o + 1], t[o + 2], t[o + 3]];
                if le {
                    f32::from_le_bytes(a)
                } else {
                    f32::from_be_bytes(a)
                }
            }
            3 => {
                let a = [t[o], t[o + 1]];
                (if le {
                    i16::from_le_bytes(a)
                } else {
                    i16::from_be_bytes(a)
                }) as f32
            }
            _ => t[o] as i8 as f32,
        }
    };
    let ow = PREVIEW_W;
    let oh = (PREVIEW_W as f64 * 0.62) as usize;
    let mut grid = vec![0f32; ow * oh];
    for ox in 0..ow {
        let tr = ox * ntr / ow;
        let t = &buf[tr * trace_len..(tr + 1) * trace_len];
        for oy in 0..oh {
            grid[oy * ow + ox] = sample(t, oy * ns / oh);
        }
    }
    let abs: Vec<f32> = grid.iter().map(|v| v.abs()).collect();
    let clip = percentiles(&abs, None, 0.98, 0.98)
        .map(|p| p.0)
        .filter(|c| *c > 0.0)
        .unwrap_or(1.0);
    let mut cv = Canvas::new(ow, oh, [255, 255, 255, 255]);
    for oy in 0..oh {
        for ox in 0..ow {
            cv.set(ox, oy, render::ramp_seismic(grid[oy * ow + ox] / clip));
        }
    }
    let dt = s.sample_interval_us as f64 / 1000.0;
    put_grid(GridPick {
        vals: grid,
        w: ow,
        h: oh,
        uv: [0.0, 0.0, 1.0, 1.0],
        x_axis: Some(("Trace".into(), 1.0, ntr as f64 + 1.0)),
        y_axis: Some(if dt > 0.0 {
            ("Time / depth (ms)".into(), 0.0, ns as f64 * dt)
        } else {
            ("Sample".into(), 0.0, ns as f64)
        }),
        label: "Amplitude".into(),
        approx: false,
    });
    let note = if ntr < ntot {
        format!("First {ntr} of {ntot} traces")
    } else {
        format!("{ntot} traces")
    };
    Ok((cv.into_image(), note))
}

// ---------------------------------------------------------------- LAS point cloud

fn las_points(path: &Path) -> Result<(Vec<(f64, f64, f64)>, [f64; 6]), String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut h = vec![0u8; 375];
    let n = f.read(&mut h).map_err(|e| e.to_string())?;
    if n < 227 || &h[0..4] != b"LASF" {
        return Err("not a LAS file".into());
    }
    let u32_ = |o: usize| u32::from_le_bytes(h[o..o + 4].try_into().unwrap());
    let f64_ = |o: usize| f64::from_le_bytes(h[o..o + 8].try_into().unwrap());
    let offset = u32_(96) as u64;
    let rec = u16::from_le_bytes([h[105], h[106]]) as u64;
    let mut npts = u32_(107) as u64;
    if npts == 0 && n >= 255 {
        npts = u64::from_le_bytes(h[247..255].try_into().unwrap());
    }
    let (sx, sy, sz) = (f64_(131), f64_(139), f64_(147));
    let (ox, oy, oz) = (f64_(155), f64_(163), f64_(171));
    let bbox = [
        f64_(187),
        f64_(203),
        f64_(219),
        f64_(179),
        f64_(195),
        f64_(211),
    ];
    if rec < 12 || npts == 0 {
        return Err("no points".into());
    }
    let chunks = 400u64.min(npts.div_ceil(500));
    let per = 500u64;
    let mut out = Vec::new();
    for c in 0..chunks {
        let first = c * npts / chunks;
        let cnt = per.min(npts - first);
        if f.seek(SeekFrom::Start(offset + first * rec)).is_err() {
            break;
        }
        let mut b = vec![0u8; (cnt * rec) as usize];
        if f.read_exact(&mut b).is_err() {
            break;
        }
        for r in b.chunks(rec as usize) {
            let xi = i32::from_le_bytes(r[0..4].try_into().unwrap()) as f64;
            let yi = i32::from_le_bytes(r[4..8].try_into().unwrap()) as f64;
            let zi = i32::from_le_bytes(r[8..12].try_into().unwrap()) as f64;
            out.push((xi * sx + ox, yi * sy + oy, zi * sz + oz));
        }
    }
    Ok((out, bbox))
}

// ---------------------------------------------------------------- entry point

fn sidecar_prj(item: &Item) -> Option<String> {
    item.sidecars
        .iter()
        .find(|s| s.name.to_lowercase().ends_with(".prj"))
        .and_then(|s| std::fs::read_to_string(&s.path).ok())
}

fn locate(v: &mut Visuals, bbox: Option<[f64; 4]>, p: Option<Proj>) {
    let Some(b) = bbox.filter(|b| b.iter().all(|x| x.is_finite())) else {
        return;
    };
    let p = match p {
        Some(p) => Some(p),
        None if proj::looks_geographic(b) => Some(Proj::Geographic),
        None => None,
    };
    let Some(p) = p else {
        v.location_note = Some("Coordinate system not recognized: location not shown".into());
        return;
    };
    match proj::bbox_to_ll(&p, b) {
        Some(mut ll) => {
            if ll[0] > 180.0 {
                ll[0] -= 360.0;
                ll[2] -= 360.0;
            }
            let (w, r) = render::locator(ll, LOCATOR_W, LOCATOR_H);
            v.world = Some(w);
            v.region = Some(r);
            v.ll_bbox = Some(ll);
        }
        None => v.location_note = Some("Could not convert the extent to longitude/latitude".into()),
    }
}

fn r_cols(r: &super::RasterInfo) -> u64 {
    r.tiff.as_ref().map(|t| t.width as u64).unwrap_or(0)
}

fn r_rows(r: &super::RasterInfo) -> u64 {
    r.tiff.as_ref().map(|t| t.height as u64).unwrap_or(0)
}

fn vector_preview(v: &mut Visuals, layers: Vec<(String, Geoms, AttrSource)>, geographic: bool) {
    let mut bbox: Option<[f64; 4]> = None;
    for (_, g, _) in &layers {
        if let Some(b) = g.bbox() {
            bbox = Some(match bbox {
                None => b,
                Some(a) => [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ],
            });
        }
    }
    let Some(b) = bbox else { return };
    let (mut cv, view) = canvas_for(b, geographic);
    for (i, (name, g, _)) in layers.iter().enumerate() {
        let col = PALETTE[i % PALETTE.len()];
        draw_geoms(&mut cv, &view, g, col);
        if layers.len() > 1 {
            v.legend.push((name.clone(), col.0));
        }
    }
    let nf: usize = layers.iter().map(|l| l.1.n_features).sum();
    let sources: Vec<AttrSource> = layers.iter().map(|l| l.2.clone()).collect();
    let trunc = layers.iter().any(|l| l.1.truncated);
    let (w, h) = (cv.w, cv.h);
    v.preview = Some(cv.into_image());
    v.scene = Some(std::sync::Arc::new(VectorScene {
        layers: layers
            .into_iter()
            .enumerate()
            .map(|(i, (_, g, _))| (g, PALETTE[i % PALETTE.len()]))
            .collect(),
        sources,
        dots: Vec::new(),
        dot_r: 0.0,
        dot_source: AttrSource::None,
        view,
        w,
        h,
    }));
    v.preview_note = Some(if trunc {
        format!("Partial preview: first {nf} features")
    } else {
        format!("{nf} features")
    });
}

pub fn visuals(item: &Item, d: &Details) -> Visuals {
    visuals_ex(item, d, None)
}

/// Like `visuals`, optionally forcing a full-resolution (decimated) read of large rasters.
pub fn visuals_ex(item: &Item, d: &Details, full: Option<&FullProgress>) -> Visuals {
    let mut v = Visuals::default();
    let ext = ext_of(&item.path);
    match d {
        Details::Shapefile(s) => {
            let p = s.crs.as_ref().and_then(|c| proj::from_wkt(&c.wkt, c.epsg));
            let geographic = matches!(p, Some(Proj::Geographic));
            match read_shp_geoms(&item.path) {
                Ok(g) => {
                    let side: Vec<std::path::PathBuf> =
                        item.sidecars.iter().map(|s| s.path.clone()).collect();
                    let src = match super::shp::sibling(&item.path, "dbf", &side) {
                        Some(dbf) => AttrSource::Dbf {
                            path: dbf,
                            cpg: super::shp::sibling(&item.path, "cpg", &side)
                                .and_then(|c| std::fs::read_to_string(c).ok()),
                        },
                        None => AttrSource::None,
                    };
                    vector_preview(&mut v, vec![(item.name.clone(), g, src)], geographic)
                }
                Err(e) => v.preview_note = Some(format!("Preview not available: {e}")),
            }
            locate(&mut v, s.bbox, p);
        }
        Details::GeoPackage(g) => {
            let feats: Vec<&gpkg::GpkgLayer> = g
                .layers
                .iter()
                .filter(|l| l.geom_col.is_some() && l.data_type == "features")
                .filter(|l| item.sub.as_ref().map(|s| s == &l.name).unwrap_or(true))
                .collect();
            let mut sets = Vec::new();
            let per_layer = (200_000 / feats.len().max(1)).max(5_000);
            for l in feats.iter().take(12) {
                if let Ok(gs) = gpkg_layer_geoms(
                    &item.path,
                    &l.name,
                    l.geom_col.as_deref().unwrap(),
                    per_layer,
                ) {
                    let src = AttrSource::Gpkg {
                        path: item.path.clone(),
                        layer: l.name.clone(),
                        geom_col: l.geom_col.clone().unwrap_or_default(),
                    };
                    sets.push((l.name.clone(), gs, src));
                }
            }
            let first = feats.first();
            let p = first.and_then(|l| {
                l.srs_code.and_then(proj::from_epsg).or_else(|| {
                    l.srs_def
                        .as_deref()
                        .and_then(|w| proj::from_wkt(w, l.srs_code))
                })
            });
            let geographic = matches!(p, Some(Proj::Geographic));
            vector_preview(&mut v, sets, geographic);
            // extent: union of layers sharing the first layer's CRS
            let code = first.and_then(|l| l.srs_code);
            let mut bb: Option<[f64; 4]> = None;
            for l in feats.iter().filter(|l| l.srs_code == code) {
                if let Some(b) = l.bbox {
                    bb = Some(match bb {
                        None => b,
                        Some(a) => [
                            a[0].min(b[0]),
                            a[1].min(b[1]),
                            a[2].max(b[2]),
                            a[3].max(b[3]),
                        ],
                    });
                }
            }
            locate(&mut v, bb, p);
        }
        Details::Raster(r) => {
            let prj = sidecar_prj(item);
            let p = r
                .tiff
                .as_ref()
                .and_then(|t| t.epsg)
                .and_then(proj::from_epsg)
                .or_else(|| prj.as_deref().and_then(|w| proj::from_wkt(w, None)))
                .or_else(|| r.crs.as_ref().and_then(|c| proj::from_wkt(&c.wkt, c.epsg)));
            let mut bbox = None;
            let mut gpick: Option<GridPick> = None;
            take_grid();
            if let Some(t) = &r.tiff {
                match tiff_image_ex(&item.path, t, 1400, full) {
                    Err(TiffPrevError::TooLarge(l)) => v.large = Some(l),
                    Err(TiffPrevError::Other(e)) => {
                        v.preview_note = Some(format!("Preview not available: {e}"))
                    }
                    Ok((img, note)) => {
                        v.preview = Some(img);
                        gpick = take_grid().map(|mut g| {
                            g.approx = g.w < t.width as usize;
                            g
                        });
                        v.preview_note = (!note.is_empty()).then_some(note);
                    }
                }
                if let (Some(ps), Some(tp)) = (t.pixel_scale, t.tiepoint) {
                    let x0 = tp[3] - tp[0] * ps[0];
                    let y1 = tp[4] + tp[1] * ps[1];
                    bbox = Some([
                        x0,
                        y1 - t.height as f64 * ps[1],
                        x0 + t.width as f64 * ps[0],
                        y1,
                    ]);
                } else if t.gcps.len() >= 3 {
                    // Ground control points (e.g. Sentinel-1 GRD): extent of the GCPs
                    let xs = t.gcps.iter().map(|g| g[3]);
                    let ys = t.gcps.iter().map(|g| g[4]);
                    bbox = Some([
                        xs.clone().fold(f64::INFINITY, f64::min),
                        ys.clone().fold(f64::INFINITY, f64::min),
                        xs.fold(f64::NEG_INFINITY, f64::max),
                        ys.fold(f64::NEG_INFINITY, f64::max),
                    ]);
                } else if let Some(wf) = r.world_file {
                    let x0 = wf[4] - wf[0] / 2.0;
                    let y1 = wf[5] - wf[3] / 2.0;
                    bbox = Some([
                        x0,
                        y1 + t.height as f64 * wf[3],
                        x0 + t.width as f64 * wf[0],
                        y1,
                    ]);
                }
            } else if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "gif") {
                match crate::background::decode_std(&item.path, PREVIEW_W) {
                    Ok((img, (w, h))) => {
                        v.preview = Some(img);
                        v.preview_note = Some(format!("{w} × {h} px"));
                        if let Some(wf) = r.world_file {
                            let x0 = wf[4] - wf[0] / 2.0;
                            let y1 = wf[5] - wf[3] / 2.0;
                            bbox = Some([x0, y1 + h as f64 * wf[3], x0 + w as f64 * wf[0], y1]);
                        }
                    }
                    Err(e) => v.preview_note = Some(format!("Preview not available: {e}")),
                }
            } else if let Some(m) = &r.mosaic {
                let (img, g, scene, note) = super::mosaic::preview(m, 1400);
                v.preview = Some(img);
                v.preview_note = Some(note);
                gpick = Some(g);
                bbox = Some(m.bbox());
                v.mosaic = Some(std::sync::Arc::new(scene));
            } else if let Some(hi) = &r.hfa {
                match hfa_image(&item.path, hi) {
                    Ok((img, note)) => {
                        v.preview = Some(img);
                        v.preview_note = Some(note);
                        gpick = take_grid();
                        bbox = hi.bbox();
                    }
                    Err(e) => v.preview_note = Some(format!("Preview not available: {e}")),
                }
            } else if ext == "asc" {
                match read_ascii_grid(&item.path) {
                    Ok(gr) => {
                        v.preview = Some(render_raster(
                            &gr.vals, gr.ncols, gr.nrows, 1, false, false, gr.nodata, gr.cell,
                        ));
                        gpick = take_grid();
                        bbox = Some([
                            gr.xll,
                            gr.yll,
                            gr.xll + gr.ncols as f64 * gr.cell,
                            gr.yll + gr.nrows as f64 * gr.cell,
                        ]);
                    }
                    Err(e) => v.preview_note = Some(format!("Preview not available: {e}")),
                }
            }
            if let Some(mut g) = gpick {
                let gcp_only = r
                    .tiff
                    .as_ref()
                    .map(|t| t.pixel_scale.is_none() && !t.gcps.is_empty())
                    .unwrap_or(false);
                if let (Some(b), false) = (bbox, gcp_only) {
                    g.x_axis = Some(("X".into(), b[0], b[2]));
                    g.y_axis = Some(("Y".into(), b[3], b[1]));
                } else {
                    g.x_axis = Some(("Column".into(), 0.0, r_cols(r) as f64));
                    g.y_axis = Some(("Row".into(), 0.0, r_rows(r) as f64));
                }
                v.uses_ramp = true;
                v.grid = Some(std::sync::Arc::new(g));
            }
            locate(&mut v, bbox, p);
        }
        Details::Segy(s) => match segy_section(&item.path, s) {
            Ok((img, note)) => {
                v.preview = Some(img);
                v.uses_ramp = true;
                v.grid = take_grid().map(std::sync::Arc::new);
                v.preview_note = Some(note);
            }
            Err(e) => v.preview_note = Some(format!("Preview not available: {e}")),
        },
        Details::Parquet(pq) => {
            if let Some(gc) = pq.primary_geo() {
                let p = gc.epsg.and_then(proj::from_epsg).or_else(|| {
                    gc.crs_wkt_or_json
                        .as_deref()
                        .filter(|s| s.contains('['))
                        .and_then(|w| proj::from_wkt(w, None))
                });
                let geographic = matches!(p, Some(Proj::Geographic));
                let mut g = Geoms::default();
                match super::parquet::read_geoms(&item.path, gc, 200_000, &mut g) {
                    Ok(()) => {
                        if (g.n_features as i64) < pq.n_rows {
                            g.truncated = true;
                        }
                        let bb = gc.bbox.or_else(|| g.bbox());
                        if g.n_vertices == 0 {
                            v.preview_note = Some(format!(
                                "No drawable geometries (encoding '{}')",
                                gc.encoding
                            ));
                        } else {
                            let src = AttrSource::Parquet {
                                path: item.path.clone(),
                                skip: pq.geo.iter().map(|c| c.name.clone()).collect(),
                            };
                            vector_preview(&mut v, vec![(item.name.clone(), g, src)], geographic);
                        }
                        locate(&mut v, bb, p);
                    }
                    Err(e) => v.preview_note = Some(format!("Preview not available: {e}")),
                }
            }
        }
        Details::Xyz(x) => {
            let p = sidecar_prj(item).and_then(|w| proj::from_wkt(&w, None));
            let geographic = matches!(p, Some(Proj::Geographic))
                || (p.is_none() && proj::looks_geographic(x.bbox));
            if let Ok(pts) = super::xyz::read_points(&item.path, super::xyz::MAX_POINTS) {
                let (dem, note, coverage, gpick) =
                    super::xyz::dem_image(&pts.pts, x.bbox, x.grid.as_ref(), geographic);
                let (pimg, pscene) = super::xyz::points_image(
                    &pts.pts,
                    x.bbox,
                    x.zr,
                    geographic,
                    &[],
                    AttrSource::None,
                );
                let pscene = Some(std::sync::Arc::new(pscene));
                let gpick = Some(std::sync::Arc::new(gpick));
                v.uses_ramp = true;
                // DEM first for regular grids, points first for scattered data
                if x.grid.is_none() && coverage < MIN_SURFACE_COVERAGE {
                    v.preview = Some(pimg);
                    v.scene = pscene;
                    v.preview_note = Some(format!(
                        "{} points colored by Z (too sparse / linear for a surface)",
                        x.n
                    ));
                } else if x.grid.is_some() {
                    v.preview = Some(dem);
                    v.grid = gpick;
                    v.preview_alt = Some(pimg);
                    v.scene_alt = pscene;
                    v.alt_labels = Some(("DEM".into(), "Points".into()));
                    v.preview_note = Some(note);
                    v.alt_note = Some(format!("{} points colored by Z", x.n));
                } else {
                    v.preview = Some(pimg);
                    v.scene = pscene;
                    v.preview_alt = Some(dem);
                    v.grid_alt = gpick;
                    v.alt_labels = Some(("Points".into(), "DEM".into()));
                    v.preview_note = Some(format!("{} points colored by Z", x.n));
                    v.alt_note = Some(note);
                }
            }
            locate(&mut v, Some(x.bbox), p);
        }
        Details::GeoJson(gj) => {
            let p = gj.epsg.and_then(proj::from_epsg);
            let geographic = matches!(p, Some(Proj::Geographic)) && !gj.crs_suspect();
            if gj.geoms.n_vertices > 0 {
                let src = AttrSource::Rows {
                    names: std::sync::Arc::new(gj.field_names()),
                    rows: gj.rows.clone(),
                };
                vector_preview(
                    &mut v,
                    vec![(item.name.clone(), (*gj.geoms).clone(), src)],
                    geographic,
                );
            } else {
                v.preview_note = Some("No geometries".into());
            }
            let p = if gj.crs_suspect() { None } else { p };
            locate(&mut v, gj.bbox, p);
        }
        Details::Pdf(p) => match super::pdf::first_page(&item.path, 1100.0) {
            Ok(img) => {
                v.preview = Some(img);
                v.preview_note = Some(if p.pages > 1 {
                    format!("Page 1 of {}", p.pages)
                } else {
                    "Single page".into()
                });
            }
            Err(e) => v.preview_note = Some(format!("Preview not available: {e}")),
        },
        Details::Text(t) => {
            let (Some(c), Some(d)) = (&t.coords, t.delim) else {
                return v;
            };
            match super::text::read_coord_points(&item.path, d, c, super::xyz::MAX_POINTS) {
                Ok(p) if !p.pts.is_empty() => {
                    let (bb, zr) = super::xyz::bbox(&p.pts);
                    let prj = sidecar_prj(item).and_then(|w| proj::from_wkt(&w, None));
                    let prj = if c.lonlat {
                        Some(Proj::Geographic)
                    } else {
                        prj
                    };
                    let geographic = matches!(prj, Some(Proj::Geographic))
                        || (prj.is_none() && proj::looks_geographic(bb));
                    let n = p.pts.len();
                    let mut note = format!(
                        "{n} points · X = {}, Y = {}",
                        c.names.0.trim(),
                        c.names.1.trim()
                    );
                    if let Some(z) = &c.names.2 {
                        note.push_str(&format!(", colored by {}", z.trim()));
                    }
                    if p.truncated {
                        note.push_str(&format!(" (first {n} rows)"));
                    }
                    if p.skipped > 0 {
                        note.push_str(&format!(" · {} rows without coordinates", p.skipped));
                    }
                    let zr = if c.z.is_some() { zr } else { [0.0, 0.0] };
                    let header = t
                        .table
                        .as_ref()
                        .and_then(|r| r.first().cloned())
                        .unwrap_or_default();
                    let src = AttrSource::Csv {
                        path: item.path.clone(),
                        delim: d,
                        header,
                    };
                    v.uses_ramp = c.z.is_some();
                    let (img, sc) =
                        super::xyz::points_image(&p.pts, bb, zr, geographic, &p.offsets, src);
                    v.preview = Some(img);
                    v.scene = Some(std::sync::Arc::new(sc));
                    v.preview_note = Some(note);
                    if c.z.is_some() && n >= 16 {
                        let grid = super::xyz::grid_of(&p.pts);
                        let (dem, dnote, coverage, gpick) =
                            super::xyz::dem_image(&p.pts, bb, grid.as_ref(), geographic);
                        if grid.is_some() || coverage >= MIN_SURFACE_COVERAGE {
                            v.preview_alt = Some(dem);
                            v.grid_alt = Some(std::sync::Arc::new(gpick));
                            v.alt_labels = Some(("Points".into(), "Surface".into()));
                            v.alt_note = Some(dnote);
                        }
                    }
                    locate(&mut v, Some(bb), prj);
                }
                Ok(_) => v.preview_note = Some("No valid coordinates found".into()),
                Err(e) => v.preview_note = Some(format!("Preview not available: {e}")),
            }
        }
        Details::Lidar(_) => {
            if let Ok((pts, bb)) = las_points(&item.path) {
                let b = [bb[0], bb[1], bb[3], bb[4]];
                let (mut cv, view) = canvas_for(b, false);
                let (zlo, zhi) = (bb[2], bb[5].max(bb[2] + 1e-6));
                for (x, y, z) in &pts {
                    let (px, py) = view.px(*x, *y);
                    cv.blend(
                        px as i64,
                        py as i64,
                        render::ramp_terrain(((z - zlo) / (zhi - zlo)) as f32),
                        1.0,
                    );
                }
                v.preview = Some(cv.into_image());
                v.preview_note = Some(format!("Sample of {} points", pts.len()));
                v.uses_ramp = true;
                locate(&mut v, Some(b), None);
            }
        }
        _ => {}
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wkb_point_and_polygon() {
        // GP header (no envelope) + LE WKB point(1,2)
        let mut b = vec![b'G', b'P', 0, 0x01, 0, 0, 0, 0];
        b.push(1);
        b.extend(1u32.to_le_bytes());
        b.extend(1f64.to_le_bytes());
        b.extend(2f64.to_le_bytes());
        let mut g = Geoms::default();
        assert!(parse_gpkg_blob(&b, &mut g));
        assert_eq!(g.points, vec![(1.0, 2.0)]);
        // ISO polygon Z (1003) one ring of 4 pts
        let mut w = vec![1u8];
        w.extend(1003u32.to_le_bytes());
        w.extend(1u32.to_le_bytes());
        w.extend(4u32.to_le_bytes());
        for (x, y) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0)] {
            w.extend(f64::to_le_bytes(x));
            w.extend(f64::to_le_bytes(y));
            w.extend(f64::to_le_bytes(5.0));
        }
        let mut g = Geoms::default();
        assert!(parse_gpkg_blob(&w, &mut g));
        assert_eq!(g.polys.len(), 1);
        assert_eq!(g.polys[0][0].len(), 4);
    }

    #[test]
    fn ibm_float() {
        // 0x42640000 = 100.0 in IBM float
        assert!((ibm_to_f32([0x42, 0x64, 0x00, 0x00]) - 100.0).abs() < 1e-4);
        assert!((ibm_to_f32([0xC1, 0x10, 0x00, 0x00]) + 1.0).abs() < 1e-6);
    }
}
