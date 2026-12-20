//! XYZ point files (x y z per line, any of space / tab / comma / semicolon) and
//! the points of delimited text: reading, bounding box, regular-grid detection.

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::Path;

const MAX_BYTES: u64 = 400 * 1024 * 1024;
pub const MAX_POINTS: usize = 6_000_000;

#[derive(Clone, Debug)]
pub struct GridInfo {
    pub nx: usize,
    pub ny: usize,
    pub dx: f64,
    pub dy: f64,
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
