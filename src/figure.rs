//! Publication-style figures (histogram) as SVG, rasterized to PNG with resvg
//! using the embedded IBM Plex Sans fonts.

use std::fmt::Write as _;
use std::sync::Arc;

use crate::meta::stats::NumStats;

const W: f64 = 900.0;
const H: f64 = 560.0;
const FONT: &str = "IBM Plex Sans, Arial, Helvetica, sans-serif";

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// "Nice" tick values covering [lo, hi] with about `n` intervals.
fn ticks(lo: f64, hi: f64, n: usize) -> Vec<f64> {
    if !(hi > lo) || !lo.is_finite() || !hi.is_finite() {
        return vec![lo];
    }
    let raw = (hi - lo) / n as f64;
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .iter()
        .map(|m| m * mag)
        .find(|s| *s >= raw)
        .unwrap_or(10.0 * mag);
    let mut v = (lo / step).ceil() * step;
    let mut out = Vec::new();
    while v <= hi + step * 1e-9 {
        out.push(if v.abs() < step * 1e-9 { 0.0 } else { v });
        v += step;
    }
    out
}

fn num(v: f64) -> String {
    let a = v.abs();
    if a != 0.0 && !(1e-3..1e7).contains(&a) {
        format!("{v:.3e}")
    } else if v == v.trunc() {
        format!("{v:.0}")
    } else if a >= 100.0 {
        format!("{v:.1}")
    } else if a >= 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.4}")
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Histogram figure: bars, axes with nice ticks, mean and median lines, summary box.
pub fn histogram_svg(title: &str, subtitle: &str, xlabel: &str, s: &NumStats) -> String {
    let (l, r, t, b) = (88.0, 28.0, 100.0, 72.0);
    let (pw, ph) = (W - l - r, H - t - b);
    let n = s.hist.len().max(1);
    let maxc = s.hist.iter().copied().max().unwrap_or(1).max(1) as f64;
    let span = (s.max - s.min).max(1e-12);
    let yt = ticks(0.0, maxc, 5);
    let ymax = yt.last().copied().unwrap_or(maxc).max(maxc * 1.05);
    let xs = |v: f64| l + (v - s.min) / span * pw;
    let ys = |c: f64| t + ph - c / ymax * ph;
    let mut o = String::new();
    let _ = write!(
        o,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}" font-family="{FONT}">"#
    );
    let _ = write!(o, r##"<rect width="{W}" height="{H}" fill="#ffffff"/>"##);
    // title
    let _ = write!(
        o,
        r##"<text x="{l}" y="36" font-size="20" font-weight="600" fill="#1f2328">{}</text>"##,
        esc(title)
    );
    let _ = write!(
        o,
        r##"<text x="{l}" y="60" font-size="13" fill="#57606a">{}</text>"##,
        esc(subtitle)
    );
    // grid + y ticks
    for c in &yt {
        let y = ys(*c);
        let _ = write!(
            o,
            r##"<line x1="{l}" y1="{y:.1}" x2="{:.1}" y2="{y:.1}" stroke="#e5e7eb" stroke-width="1"/>"##,
            l + pw
        );
        let _ = write!(
            o,
            r##"<text x="{:.1}" y="{:.1}" font-size="12" fill="#57606a" text-anchor="end">{}</text>"##,
            l - 8.0,
            y + 4.0,
            thousands(*c as u64)
        );
    }
    // bars
    let bw = pw / n as f64;
    for (i, c) in s.hist.iter().enumerate() {
        if *c == 0 {
            continue;
        }
        let x = l + i as f64 * bw;
        let y = ys(*c as f64);
        let _ = write!(
            o,
            r##"<rect x="{:.2}" y="{y:.2}" width="{:.2}" height="{:.2}" fill="#4a8fe7" stroke="#ffffff" stroke-width="0.6"/>"##,
            x,
            bw.max(0.5),
            t + ph - y
        );
    }
    // axes
    let _ = write!(
        o,
        r##"<line x1="{l}" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="#1f2328" stroke-width="1.2"/>"##,
        t + ph,
        l + pw,
        t + ph
    );
    let _ = write!(
        o,
        r##"<line x1="{l}" y1="{t}" x2="{l}" y2="{:.1}" stroke="#1f2328" stroke-width="1.2"/>"##,
        t + ph
    );
    for v in ticks(s.min, s.max, 6) {
        let x = xs(v);
        if x < l - 0.5 || x > l + pw + 0.5 {
            continue;
        }
        let _ = write!(
            o,
            r##"<line x1="{x:.1}" y1="{:.1}" x2="{x:.1}" y2="{:.1}" stroke="#1f2328" stroke-width="1"/>"##,
            t + ph,
            t + ph + 5.0
        );
        let _ = write!(
            o,
            r##"<text x="{x:.1}" y="{:.1}" font-size="12" fill="#57606a" text-anchor="middle">{}</text>"##,
            t + ph + 20.0,
            num(v)
        );
    }
    let _ = write!(
        o,
        r##"<text x="{:.1}" y="{:.1}" font-size="14" fill="#1f2328" text-anchor="middle">{}</text>"##,
        l + pw / 2.0,
        H - 18.0,
        esc(xlabel)
    );
    let _ = write!(
        o,
        r##"<text transform="translate(24 {:.1}) rotate(-90)" font-size="14" fill="#1f2328" text-anchor="middle">Count</text>"##,
        t + ph / 2.0
    );
    // mean / median
    for (v, name, col, dash) in [
        (s.mean, "mean", "#d73a2c", "6 4"),
        (s.median, "median", "#2b2b2b", "2 3"),
    ] {
        if !v.is_finite() || v < s.min || v > s.max {
            continue;
        }
        let x = xs(v);
        let _ = write!(
            o,
            r##"<line x1="{x:.1}" y1="{t}" x2="{x:.1}" y2="{:.1}" stroke="{col}" stroke-width="1.6" stroke-dasharray="{dash}"/>"##,
            t + ph
        );
        let (dx, anchor) = if name == "mean" {
            (4.0, "start")
        } else {
            (-4.0, "end")
        };
        let _ = write!(
            o,
            r##"<text x="{:.1}" y="{:.1}" font-size="12" fill="{col}" text-anchor="{anchor}">{name}</text>"##,
            x + dx,
            t + 12.0
        );
    }
    // summary line
    let summary = format!(
        "n = {}   ·   mean = {}   ·   std = {}   ·   median = {}   ·   min = {}   ·   max = {}",
        thousands(s.valid),
        num(s.mean),
        num(s.std),
        num(s.median),
        num(s.min),
        num(s.max)
    );
    let _ = write!(
        o,
        r##"<text x="{l}" y="{:.1}" font-size="12" fill="#57606a">{}</text>"##,
        t - 8.0,
        esc(&summary)
    );
    o.push_str("</svg>");
    o
}

/// Rasterize an SVG made by this module to PNG at `scale` (2 = 1800×1120 px).
pub fn svg_to_png(svg: &str, scale: f32) -> Result<Vec<u8>, String> {
    use resvg::{tiny_skia, usvg};
    let mut db = usvg::fontdb::Database::new();
    db.load_font_data(include_bytes!("../assets/fonts/GB-Sans-Regular.ttf").to_vec());
    db.load_font_data(include_bytes!("../assets/fonts/GB-Sans-SemiBold.ttf").to_vec());
    let opt = usvg::Options {
        font_family: "IBM Plex Sans".into(),
        fontdb: Arc::new(db),
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(svg, &opt).map_err(|e| e.to_string())?;
    let size = tree.size();
    let (w, h) = (
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    );
    let mut pm = tiny_skia::Pixmap::new(w, h).ok_or("invalid size")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pm.as_mut(),
    );
    pm.encode_png().map_err(|e| e.to_string())
}

/// Write a figure to `path`: SVG for .svg, PNG (2× resolution) otherwise.
pub fn save(svg: &str, path: &std::path::Path) -> Result<(), String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let bytes = if ext == "svg" {
        svg.as_bytes().to_vec()
    } else {
        svg_to_png(svg, 2.0)?
    };
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_png() {
        let s = NumStats {
            total: 1000,
            valid: 1000,
            nodata: 0,
            min: 120.0,
            max: 1850.5,
            mean: 760.2,
            std: 210.0,
            median: 740.0,
            hist: (0..64)
                .map(|i| ((i as f64 - 30.0).powi(2) * -0.01).exp() as u64 * 50 + i)
                .collect(),
            sampled: false,
        };
        let svg = histogram_svg("dem.tif", "Band 1 · 1,000 cells", "Elevation", &s);
        let png = svg_to_png(&svg, 1.0).unwrap();
        assert!(png.len() > 1000);
        if let Ok(p) = std::env::var("FIG_OUT") {
            std::fs::write(p, png).unwrap();
        }
    }
}
