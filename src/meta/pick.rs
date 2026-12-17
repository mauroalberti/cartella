//! Click-to-identify in previews: hit testing on vector scenes and value grids,
//! and reading the attributes of the picked feature / row.

use std::io::{BufRead, Seek, SeekFrom};
use std::path::PathBuf;

use super::preview::{Geoms, VectorScene};
use super::text::Delim;
use crate::render::Rgba;

/// Where the attributes of a picked feature come from.
#[derive(Clone, Debug, Default)]
pub enum AttrSource {
    #[default]
    None,
    Dbf {
        path: PathBuf,
        cpg: Option<String>,
    },
    Gpkg {
        path: PathBuf,
        layer: String,
        geom_col: String,
    },
    Parquet {
        path: PathBuf,
        skip: Vec<String>,
    },
    /// Delimited text: `id` of a point is the byte offset of its line
    Csv {
        path: PathBuf,
        delim: Delim,
        header: Vec<String>,
    },
    /// Attributes held in memory (GeoJSON)
    Rows {
        names: std::sync::Arc<Vec<String>>,
        rows: std::sync::Arc<Vec<Vec<String>>>,
    },
}

/// A point drawn individually (XYZ / CSV views).
#[derive(Clone, Copy, Debug)]
pub struct Dot {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub c: Rgba,
    pub id: u64,
}

/// Values behind a raster-like preview, for reading the value under the pointer.
pub struct GridPick {
    pub vals: Vec<f32>,
    pub w: usize,
    pub h: usize,
    /// Part of the preview image covered by the grid: u0, v0, u1, v1 (0..1)
    pub uv: [f32; 4],
    /// Axis name and values at the left/right (top/bottom) edge of the grid
    pub x_axis: Option<(String, f64, f64)>,
    pub y_axis: Option<(String, f64, f64)>,
    pub label: String,
    /// The grid is a resampled version of the data
    pub approx: bool,
}

impl GridPick {
    /// Rows to show for image coordinates (u, v) in 0..1; None outside the grid.
    pub fn at(&self, u: f32, v: f32) -> Option<Vec<(String, String)>> {
        let fu = (u - self.uv[0]) / (self.uv[2] - self.uv[0]);
        let fv = (v - self.uv[1]) / (self.uv[3] - self.uv[1]);
        if !(0.0..1.0).contains(&fu) || !(0.0..1.0).contains(&fv) {
            return None;
        }
        let ix = ((fu * self.w as f32) as usize).min(self.w - 1);
        let iy = ((fv * self.h as f32) as usize).min(self.h - 1);
        let val = self.vals[iy * self.w + ix];
        let mut rows = Vec::new();
        let axis = |a: &(String, f64, f64), f: f32| a.1 + (a.2 - a.1) * f as f64;
        if let Some(a) = &self.x_axis {
            rows.push((a.0.clone(), fmt(axis(a, fu))));
        }
        if let Some(a) = &self.y_axis {
            rows.push((a.0.clone(), fmt(axis(a, fv))));
        }
        let mut name = self.label.clone();
        if self.approx {
            name.push_str(" (preview resolution)");
        }
        rows.push((
            name,
            if val.is_finite() {
                fmt(val as f64)
            } else {
                "NoData".into()
            },
        ));
        Some(rows)
    }
}

pub fn fmt(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{v:.0}")
    } else if v.abs() >= 1e5 {
        format!("{v:.3}")
    } else if v.abs() >= 1.0 {
        format!("{v:.4}")
    } else {
        format!("{v:.6}")
    }
}

pub enum Hit {
    Feature { layer: usize, fid: u32 },
    Dot(usize),
}

fn seg_dist2(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (qx, qy) = (a.0 + t * dx - p.0, a.1 + t * dy - p.1);
    qx * qx + qy * qy
}

fn in_poly(p: (f64, f64), rings: &[Vec<(f64, f64)>]) -> bool {
    let mut inside = false;
    for r in rings {
        if r.len() < 3 {
            continue;
        }
        let mut j = r.len() - 1;
        for i in 0..r.len() {
            let (a, b) = (r[i], r[j]);
            if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
                inside = !inside;
            }
            j = i;
        }
    }
    inside
}

fn hit_geoms(g: &Geoms, p: (f64, f64), tol: f64) -> Option<u32> {
    let t2 = tol * tol;
    let near = |q: &(f64, f64)| (q.0 - p.0).powi(2) + (q.1 - p.1).powi(2);
    let best = g
        .points
        .iter()
        .enumerate()
        .map(|(i, q)| (i, near(q)))
        .filter(|(_, d)| *d <= t2)
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((i, _)) = best {
        return g.fid_pts.get(i).copied();
    }
    let mut best: Option<(usize, f64)> = None;
    for (i, l) in g.lines.iter().enumerate() {
        for w in l.windows(2) {
            let d = seg_dist2(p, w[0], w[1]);
            if d <= t2 && best.map(|b| d < b.1).unwrap_or(true) {
                best = Some((i, d));
            }
        }
    }
    if let Some((i, _)) = best {
        return g.fid_lines.get(i).copied();
    }
    // polygon outlines first (near an edge), then interiors; last drawn wins
    for (i, rings) in g.polys.iter().enumerate().rev() {
        if in_poly(p, rings) {
            return g.fid_polys.get(i).copied();
        }
    }
    None
}

impl VectorScene {
    /// Hit test at world coordinates with a tolerance in world units.
    pub fn hit(&self, x: f64, y: f64, tol: f64) -> Option<Hit> {
        if !self.dots.is_empty() {
            let t2 = tol * tol;
            return self
                .dots
                .iter()
                .enumerate()
                .map(|(i, d)| (i, (d.x - x).powi(2) + (d.y - y).powi(2)))
                .filter(|(_, d)| *d <= t2)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| Hit::Dot(i));
        }
        for (li, (g, _)) in self.layers.iter().enumerate().rev() {
            if let Some(fid) = hit_geoms(g, (x, y), tol) {
                return Some(Hit::Feature { layer: li, fid });
            }
        }
        None
    }
}

/// Read the attributes of record `id` (feature ordinal, or byte offset for CSV).
pub fn fetch(src: &AttrSource, id: u64) -> Result<Vec<(String, String)>, String> {
    match src {
        AttrSource::None => Ok(Vec::new()),
        AttrSource::Dbf { path, cpg } => {
            let mut out = Vec::new();
            let (fields, _) =
                super::shp::dbf_for_each(path, cpg.as_deref(), id, 1, true, |_, r| {
                    out = r.to_vec();
                    false
                })?;
            Ok(fields.into_iter().map(|f| f.name).zip(out).collect())
        }
        AttrSource::Gpkg {
            path,
            layer,
            geom_col,
        } => {
            let mut out = Vec::new();
            super::gpkg::for_each_row(path, layer, Some(geom_col), id, 1, |names, r| {
                out = names.iter().cloned().zip(r.iter().cloned()).collect();
                false
            })?;
            Ok(out)
        }
        AttrSource::Parquet { path, skip } => super::parquet::read_row(path, id, skip),
        AttrSource::Rows { names, rows } => Ok(rows
            .get(id as usize)
            .map(|r| names.iter().cloned().zip(r.iter().cloned()).collect())
            .unwrap_or_default()),
        AttrSource::Csv {
            path,
            delim,
            header,
        } => {
            let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
            f.seek(SeekFrom::Start(id)).map_err(|e| e.to_string())?;
            let mut line = Vec::new();
            std::io::BufReader::new(f)
                .read_until(b'\n', &mut line)
                .map_err(|e| e.to_string())?;
            let l = String::from_utf8_lossy(&line);
            let l = l.trim_end_matches(['\r', '\n']);
            let vals: Vec<String> = match delim {
                Delim::Char(c) => super::text::split_quoted(l, *c),
                Delim::Whitespace => l.split_whitespace().map(|s| s.to_string()).collect(),
            };
            Ok(header
                .iter()
                .cloned()
                .zip(vals.into_iter().map(|v| v.trim().to_string()))
                .collect())
        }
    }
}
