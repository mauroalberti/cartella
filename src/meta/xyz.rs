//! XYZ point files (x y z per line, any of space / tab / comma / semicolon):
//! points view colored by Z, and a DEM view (regular grid detected automatically,
//! otherwise points binned to a grid and small gaps filled).

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::Path;

use egui::ColorImage;

use super::stats::{Acc, NumStats};
use crate::render;

const MAX_BYTES: u64 = 400 * 1024 * 1024;
pub const MAX_POINTS: usize = 6_000_000;

#[derive(Clone, Debug)]
pub struct GridInfo {
    pub nx: usize,
    pub ny: usize,
    pub dx: f64,
    pub dy: f64,
}

#[derive(Clone, Debug)]
pub struct XyzInfo {
    pub n: u64,
    pub skipped: u64,
    pub bbox: [f64; 4],
    pub zr: [f64; 2],
    pub grid: Option<GridInfo>,
    pub header: Option<String>,
    pub truncated: bool,
    pub zstats: NumStats,
    pub text: super::text::TextInfo,
}

pub struct Points {
    pub pts: Vec<[f64; 3]>,
    pub skipped: u64,
    pub truncated: bool,
    pub header: Option<String>,
    /// Byte offset of each point's line (delimited text only; empty otherwise)
    pub offsets: Vec<u64>,
}

fn parse_line(l: &str) -> Option<[f64; 3]> {
    let mut it = l
        .split(|c: char| c == ',' || c == ';' || c == '|' || c.is_whitespace())
        .filter(|t| !t.is_empty());
    let x: f64 = it.next()?.parse().ok()?;
    let y: f64 = it.next()?.parse().ok()?;
    let z: f64 = it.next()?.parse().ok()?;
    (x.is_finite() && y.is_finite() && z.is_finite()).then_some([x, y, z])
}

pub fn read_points(path: &Path, max_points: usize) -> Result<Points, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut r = BufReader::with_capacity(1 << 20, std::io::Read::take(f, MAX_BYTES));
    let mut out = Points {
        pts: Vec::new(),
        skipped: 0,
        truncated: size > MAX_BYTES,
        header: None,
        offsets: Vec::new(),
    };
    let mut line = String::new();
    loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => {
                // non-UTF-8 line: skip it
                out.skipped += 1;
                continue;
            }
        }
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        match parse_line(l) {
            Some(p) => {
                out.pts.push(p);
                if out.pts.len() >= max_points {
                    out.truncated = true;
                    break;
                }
            }
            None => {
                if out.pts.is_empty() && out.header.is_none() && !l.starts_with('#') {
                    out.header = Some(l.chars().take(120).collect());
                }
                out.skipped += 1;
            }
        }
    }
    if out.pts.is_empty() {
        return Err("no numeric x y z lines found".into());
    }
    Ok(out)
}

pub fn bbox(pts: &[[f64; 3]]) -> ([f64; 4], [f64; 2]) {
    let mut b = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut z = [f64::INFINITY, f64::NEG_INFINITY];
    for p in pts {
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
        z[0] = z[0].min(p[2]);
        z[1] = z[1].max(p[2]);
    }
    (b, z)
}

/// Regular grid: number of distinct X × distinct Y ≈ number of points.
pub fn grid_of(pts: &[[f64; 3]]) -> Option<GridInfo> {
    if pts.len() < 9 {
        return None;
    }
    let q = |v: f64| (v * 1e6).round() as i64;
    let xs: HashSet<i64> = pts.iter().map(|p| q(p[0])).collect();
    if xs.len() > 200_000 {
        return None;
    }
    let ys: HashSet<i64> = pts.iter().map(|p| q(p[1])).collect();
    let (nx, ny) = (xs.len(), ys.len());
    if nx < 3 || ny < 3 {
        return None;
    }
    let cells = nx as f64 * ny as f64;
    let n = pts.len() as f64;
    // allow up to 30% missing cells (NoData not written) but not more points than cells
    if n > cells * 1.001 || n < cells * 0.7 {
        return None;
    }
    let (b, _) = bbox(pts);
    Some(GridInfo {
        nx,
        ny,
        dx: (b[2] - b[0]) / (nx - 1) as f64,
        dy: (b[3] - b[1]) / (ny - 1) as f64,
    })
}

pub fn read(path: &Path) -> Result<XyzInfo, String> {
    let p = read_points(path, MAX_POINTS)?;
    let (bb, zr) = bbox(&p.pts);
    let mut acc = Acc::new(None);
    for q in &p.pts {
        acc.push(q[2]);
    }
    let grid = grid_of(&p.pts);
    let text = super::text::read(path)?;
    Ok(XyzInfo {
        n: p.pts.len() as u64,
        skipped: p.skipped,
        bbox: bb,
        zr,
        grid,
        header: p.header,
        truncated: p.truncated,
        zstats: acc.finish(),
        text,
    })
}

/// Points colored by Z (sampled to ~400k points).
/// Returns the image and a re-renderable scene (for sharp zooming).
pub fn points_image(
    pts: &[[f64; 3]],
    bb: [f64; 4],
    zr: [f64; 2],
    geographic: bool,
    offsets: &[u64],
    src: super::pick::AttrSource,
) -> (ColorImage, super::preview::VectorScene) {
    let (cv, view) = super::preview::canvas_pub(bb, geographic);
    let mut dots = Vec::new();
    let step = (pts.len() / 400_000).max(1);
    let span = (zr[1] - zr[0]).max(1e-12);
    let flat = zr[1] <= zr[0];
    let r = if pts.len() < 3_000 {
        3.0
    } else if pts.len() < 30_000 {
        1.6
    } else {
        0.0
    };
    for (i, p) in pts.iter().enumerate().step_by(step) {
        let c = if flat {
            [37, 120, 190, 255]
        } else {
            render::ramp_terrain(((p[2] - zr[0]) / span) as f32)
        };
        dots.push(super::pick::Dot {
            x: p[0],
            y: p[1],
            z: p[2],
            c,
            id: offsets.get(i).copied().unwrap_or(i as u64),
        });
    }
    let scene = super::preview::VectorScene {
        layers: Vec::new(),
        sources: Vec::new(),
        dots,
        dot_r: r,
        dot_source: src,
        view,
        w: cv.w,
        h: cv.h,
    };
    (scene.render(1.0, 0.0, 0.0), scene)
}

/// DEM: exact for regular grids; otherwise mean per cell + gap filling.
pub fn dem_image(
    pts: &[[f64; 3]],
    bb: [f64; 4],
    grid: Option<&GridInfo>,
    geographic: bool,
) -> (ColorImage, String, f32, super::pick::GridPick) {
    let (w, h, cx, cy, note) = match grid {
        Some(g) => (
            g.nx,
            g.ny,
            g.dx.max(1e-12),
            g.dy.max(1e-12),
            format!(
                "Regular grid {} × {}, spacing {:.3} × {:.3}",
                g.nx, g.ny, g.dx, g.dy
            ),
        ),
        None => {
            let area = ((bb[2] - bb[0]) * (bb[3] - bb[1])).max(1e-12);
            let mut cell = (area / pts.len() as f64).sqrt() * 1.4;
            let maxside = 1200.0;
            cell = cell
                .max((bb[2] - bb[0]) / maxside)
                .max((bb[3] - bb[1]) / maxside);
            let w = (((bb[2] - bb[0]) / cell).floor() as usize + 1).max(2);
            let h = (((bb[3] - bb[1]) / cell).floor() as usize + 1).max(2);
            (
                w,
                h,
                cell,
                cell,
                format!("Scattered points binned to {w} × {h} cells of {cell:.3} (gaps filled)"),
            )
        }
    };
    let regular = grid.is_some();
    let mut sum = vec![0f64; w * h];
    let mut cnt = vec![0u32; w * h];
    for p in pts {
        let (fx, fy) = ((p[0] - bb[0]) / cx, (bb[3] - p[1]) / cy);
        let (ix, iy) = if regular {
            (fx.round() as i64, fy.round() as i64)
        } else {
            (fx.floor() as i64, fy.floor() as i64)
        };
        if ix < 0 || iy < 0 || ix >= w as i64 || iy >= h as i64 {
            continue;
        }
        let k = iy as usize * w + ix as usize;
        sum[k] += p[2];
        cnt[k] += 1;
    }
    let mut vals: Vec<f32> = sum
        .iter()
        .zip(&cnt)
        .map(|(s, &c)| {
            if c > 0 {
                (s / c as f64) as f32
            } else {
                f32::NAN
            }
        })
        .collect();
    if !regular {
        // fill small holes: up to 3 passes of neighbour averaging
        for _ in 0..3 {
            let prev = vals.clone();
            for y in 0..h {
                for x in 0..w {
                    let k = y * w + x;
                    if !prev[k].is_nan() {
                        continue;
                    }
                    let (mut s, mut n) = (0f32, 0);
                    for (dx, dy) in [
                        (-1i64, 0i64),
                        (1, 0),
                        (0, -1),
                        (0, 1),
                        (-1, -1),
                        (1, 1),
                        (-1, 1),
                        (1, -1),
                    ] {
                        let (xx, yy) = (x as i64 + dx, y as i64 + dy);
                        if xx >= 0 && yy >= 0 && xx < w as i64 && yy < h as i64 {
                            let v = prev[yy as usize * w + xx as usize];
                            if !v.is_nan() {
                                s += v;
                                n += 1;
                            }
                        }
                    }
                    if n >= 3 {
                        vals[k] = s / n as f32;
                    }
                }
            }
        }
    }
    let coverage = if regular {
        1.0
    } else {
        vals.iter().filter(|v| !v.is_nan()).count() as f32 / vals.len().max(1) as f32
    };
    let cell = if geographic { cx * 111_000.0 } else { cx };
    let img = super::preview::render_raster(&vals, w, h, 1, false, false, None, cell);
    // Resample into the same frame used by the points view, so both show the same extent
    let (mut cv, view) = super::preview::canvas_pub(bb, geographic);
    let (iw, ih) = (img.size[0], img.size[1]);
    let half = if regular { 0.5 } else { 0.0 };
    for py in 0..cv.h {
        let y = view.y1 - (py as f64 + 0.5 - view.oy) / view.sy;
        let fy = (bb[3] - y) / cy + half;
        if fy < 0.0 || fy >= h as f64 {
            continue;
        }
        let iy = ((fy / h as f64 * ih as f64) as usize).min(ih - 1);
        for px in 0..cv.w {
            let x = view.x0 + (px as f64 + 0.5 - view.ox) / view.sx;
            let fx = (x - bb[0]) / cx + half;
            if fx < 0.0 || fx >= w as f64 {
                continue;
            }
            let ix = ((fx / w as f64 * iw as f64) as usize).min(iw - 1);
            let c = img.pixels[iy * iw + ix];
            if c.a() > 0 {
                cv.set(px, py, [c.r(), c.g(), c.b(), c.a()]);
            }
        }
    }
    let (cw, ch) = (cv.w as f64, cv.h as f64);
    let (left, top) = (bb[0] - half * cx, bb[3] + half * cy);
    let (right, bottom) = (left + w as f64 * cx, top - h as f64 * cy);
    let (u0, v0) = view.px(left, top);
    let (u1, v1) = view.px(right, bottom);
    let pick = super::pick::GridPick {
        vals,
        w,
        h,
        uv: [
            (u0 / cw) as f32,
            (v0 / ch) as f32,
            (u1 / cw) as f32,
            (v1 / ch) as f32,
        ],
        x_axis: Some(("X".into(), left, right)),
        y_axis: Some(("Y".into(), top, bottom)),
        label: if regular {
            "Z".into()
        } else {
            "Z (cell mean / interpolated)".into()
        },
        approx: false,
    };
    (cv.into_image(), note, coverage, pick)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grid_detect() {
        let mut pts = Vec::new();
        for j in 0..10 {
            for i in 0..20 {
                pts.push([
                    100.0 + i as f64 * 5.0,
                    200.0 + j as f64 * 5.0,
                    (i + j) as f64,
                ]);
            }
        }
        let g = grid_of(&pts).unwrap();
        assert_eq!((g.nx, g.ny), (20, 10));
        assert!((g.dx - 5.0).abs() < 1e-9);
        let scattered: Vec<[f64; 3]> = (0..500)
            .map(|i| {
                [
                    (i * 37 % 101) as f64 + 0.13 * i as f64,
                    (i * 53 % 97) as f64,
                    1.0,
                ]
            })
            .collect();
        assert!(grid_of(&scattered).is_none());
        assert_eq!(parse_line("1.5;2.5;3"), Some([1.5, 2.5, 3.0]));
        assert_eq!(parse_line("x y z"), None);
    }
}
