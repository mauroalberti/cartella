//! Tiny software rasterizer (antialiased lines, even-odd polygon fill, dots) used
//! to build preview and locator images off the UI thread.

pub type Rgba = [u8; 4];

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    px: Vec<[f32; 4]>, // straight (non-premultiplied) RGBA, 0..1
}

impl Canvas {
    pub fn new(w: usize, h: usize, bg: Rgba) -> Self {
        let c = [
            bg[0] as f32 / 255.0,
            bg[1] as f32 / 255.0,
            bg[2] as f32 / 255.0,
            bg[3] as f32 / 255.0,
        ];
        Self {
            w,
            h,
            px: vec![c; w * h],
        }
    }

    #[inline]
    pub fn blend(&mut self, x: i64, y: i64, c: Rgba, cov: f32) {
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 || cov <= 0.0 {
            return;
        }
        let d = &mut self.px[y as usize * self.w + x as usize];
        let sa = (c[3] as f32 / 255.0) * cov.min(1.0);
        let da = d[3];
        let oa = sa + da * (1.0 - sa);
        if oa <= 0.0 {
            return;
        }
        for i in 0..3 {
            let s = c[i] as f32 / 255.0;
            d[i] = (s * sa + d[i] * da * (1.0 - sa)) / oa;
        }
        d[3] = oa;
    }

    pub fn set(&mut self, x: usize, y: usize, c: Rgba) {
        if x < self.w && y < self.h {
            self.px[y * self.w + x] = [
                c[0] as f32 / 255.0,
                c[1] as f32 / 255.0,
                c[2] as f32 / 255.0,
                c[3] as f32 / 255.0,
            ];
        }
    }

    /// Antialiased line (Xiaolin Wu), clipped to the canvas.
    pub fn line(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, c: Rgba) {
        let Some((x0, y0, x1, y1)) = clip(
            x0,
            y0,
            x1,
            y1,
            -2.0,
            -2.0,
            self.w as f64 + 2.0,
            self.h as f64 + 2.0,
        ) else {
            return;
        };
        let steep = (y1 - y0).abs() > (x1 - x0).abs();
        let (mut x0, mut y0, mut x1, mut y1) = if steep {
            (y0, x0, y1, x1)
        } else {
            (x0, y0, x1, y1)
        };
        if x0 > x1 {
            std::mem::swap(&mut x0, &mut x1);
            std::mem::swap(&mut y0, &mut y1);
        }
        let dx = x1 - x0;
        let grad = if dx.abs() < 1e-9 { 1.0 } else { (y1 - y0) / dx };
        let xs = x0.round() as i64;
        let xe = x1.round() as i64;
        let mut y = y0 + grad * (xs as f64 - x0);
        for x in xs..=xe {
            let fy = y.floor();
            let frac = (y - fy) as f32;
            let yi = fy as i64;
            if steep {
                self.blend(yi, x, c, 1.0 - frac);
                self.blend(yi + 1, x, c, frac);
            } else {
                self.blend(x, yi, c, 1.0 - frac);
                self.blend(x, yi + 1, c, frac);
            }
            y += grad;
        }
    }

    /// Thicker antialiased line: parallel Wu lines across the width.
    pub fn line_w(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, c: Rgba, width: f64) {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len = (dx * dx + dy * dy).sqrt();
        if width <= 1.0 || len < 1e-9 {
            self.line(x0, y0, x1, y1, c);
            return;
        }
        let (nx, ny) = (-dy / len, dx / len);
        let n = (width / 0.75).ceil() as i32;
        for i in 0..n {
            let o = (i as f64 - (n - 1) as f64 / 2.0) * (width / n as f64);
            let cc = [
                c[0],
                c[1],
                c[2],
                (c[3] as f64 * if i == 0 || i == n - 1 { 0.8 } else { 1.0 }) as u8,
            ];
            self.line(x0 + nx * o, y0 + ny * o, x1 + nx * o, y1 + ny * o, cc);
        }
    }

    pub fn polyline_w(&mut self, pts: &[(f64, f64)], c: Rgba, width: f64) {
        for w in pts.windows(2) {
            self.line_w(w[0].0, w[0].1, w[1].0, w[1].1, c, width);
        }
    }

    pub fn polyline(&mut self, pts: &[(f64, f64)], c: Rgba) {
        for w in pts.windows(2) {
            self.line(w[0].0, w[0].1, w[1].0, w[1].1, c);
        }
    }

    /// Even-odd scanline fill of a set of rings (pixel coordinates).
    pub fn fill_rings(&mut self, rings: &[Vec<(f64, f64)>], c: Rgba) {
        struct Edge {
            ymin: f64,
            ymax: f64,
            x_at_ymin: f64,
            dxdy: f64,
        }
        let mut edges: Vec<Edge> = Vec::new();
        for r in rings {
            if r.len() < 3 {
                continue;
            }
            for i in 0..r.len() {
                let (a, b) = (r[i], r[(i + 1) % r.len()]);
                if (a.1 - b.1).abs() < 1e-12 {
                    continue;
                }
                let (lo, hi) = if a.1 < b.1 { (a, b) } else { (b, a) };
                edges.push(Edge {
                    ymin: lo.1,
                    ymax: hi.1,
                    x_at_ymin: lo.0,
                    dxdy: (hi.0 - lo.0) / (hi.1 - lo.1),
                });
            }
        }
        if edges.is_empty() {
            return;
        }
        edges.sort_by(|a, b| a.ymin.total_cmp(&b.ymin));
        let ystart = edges[0].ymin.max(0.0).floor() as i64;
        let yend = edges
            .iter()
            .map(|e| e.ymax)
            .fold(f64::MIN, f64::max)
            .min(self.h as f64)
            .ceil() as i64;
        let mut active: Vec<usize> = Vec::new();
        let mut next = 0;
        let mut xs: Vec<f64> = Vec::new();
        for y in ystart..yend {
            let sy = y as f64 + 0.5;
            while next < edges.len() && edges[next].ymin <= sy {
                active.push(next);
                next += 1;
            }
            active.retain(|&i| edges[i].ymax > sy);
            xs.clear();
            for &i in &active {
                let e = &edges[i];
                if e.ymin <= sy {
                    xs.push(e.x_at_ymin + (sy - e.ymin) * e.dxdy);
                }
            }
            xs.sort_by(|a, b| a.total_cmp(b));
            for pair in xs.chunks(2) {
                if pair.len() < 2 {
                    break;
                }
                let xa = pair[0].max(0.0).round() as i64;
                let xb = pair[1].min(self.w as f64).round() as i64;
                for x in xa..xb {
                    self.blend(x, y, c, 1.0);
                }
            }
        }
    }

    pub fn dot(&mut self, cx: f64, cy: f64, r: f64, c: Rgba) {
        let (x0, x1) = ((cx - r - 1.0).floor() as i64, (cx + r + 1.0).ceil() as i64);
        let (y0, y1) = ((cy - r - 1.0).floor() as i64, (cy + r + 1.0).ceil() as i64);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f64 + 0.5 - cx).powi(2) + (y as f64 + 0.5 - cy).powi(2)).sqrt();
                let cov = (r + 0.5 - d).clamp(0.0, 1.0) as f32;
                self.blend(x, y, c, cov);
            }
        }
    }

    pub fn rect_outline(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, c: Rgba) {
        self.line(x0, y0, x1, y0, c);
        self.line(x1, y0, x1, y1, c);
        self.line(x1, y1, x0, y1, c);
        self.line(x0, y1, x0, y0, c);
    }

    pub fn into_image(self) -> egui::ColorImage {
        let mut bytes = Vec::with_capacity(self.w * self.h * 4);
        for p in &self.px {
            for v in p {
                bytes.push((v.clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
        egui::ColorImage::from_rgba_unmultiplied([self.w, self.h], &bytes)
    }
}

/// Liang–Barsky segment clipping.
#[allow(clippy::too_many_arguments)]
fn clip(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    xmin: f64,
    ymin: f64,
    xmax: f64,
    ymax: f64,
) -> Option<(f64, f64, f64, f64)> {
    if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
        return None;
    }
    let (dx, dy) = (x1 - x0, y1 - y0);
    let mut t0 = 0.0f64;
    let mut t1 = 1.0f64;
    for (p, q) in [
        (-dx, x0 - xmin),
        (dx, xmax - x0),
        (-dy, y0 - ymin),
        (dy, ymax - y0),
    ] {
        if p.abs() < 1e-12 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return None;
                }
                t1 = t1.min(r);
            }
        }
    }
    Some((x0 + t0 * dx, y0 + t0 * dy, x0 + t1 * dx, y0 + t1 * dy))
}

/// World-to-pixel transform with uniform scale (y up in world, down on screen).
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub x0: f64,
    pub y1: f64,
    pub sx: f64,
    pub sy: f64,
    pub ox: f64,
    pub oy: f64,
}

impl View {
    /// Fit `bbox` into a w×h canvas with margin, keeping aspect (`y_scale` stretches y, e.g. 1/cos(lat)).
    pub fn fit(b: [f64; 4], w: usize, h: usize, margin: f64, y_scale: f64) -> View {
        let bw = (b[2] - b[0]).max(1e-9);
        let bh = ((b[3] - b[1]) * y_scale).max(1e-9);
        let s = ((w as f64 - 2.0 * margin) / bw).min((h as f64 - 2.0 * margin) / bh);
        let ox = (w as f64 - bw * s) / 2.0;
        let oy = (h as f64 - bh * s) / 2.0;
        View {
            x0: b[0],
            y1: b[3],
            sx: s,
            sy: s * y_scale,
            ox,
            oy,
        }
    }
    #[inline]
    pub fn px(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.ox + (x - self.x0) * self.sx,
            self.oy + (self.y1 - y) * self.sy,
        )
    }
}

// ---------------------------------------------------------------- world basemap

pub struct World {
    pub land: Vec<Vec<(f64, f64)>>,
    pub borders: Vec<Vec<(f64, f64)>>,
}

static WORLD_BIN: &[u8] = include_bytes!("../assets/world.bin");

pub fn world() -> &'static World {
    static W: std::sync::OnceLock<World> = std::sync::OnceLock::new();
    W.get_or_init(|| {
        let b = WORLD_BIN;
        let mut pos = 4; // "GBW1"
        let read_set = |pos: &mut usize| {
            let n = u32::from_le_bytes(b[*pos..*pos + 4].try_into().unwrap()) as usize;
            *pos += 4;
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                let m = u16::from_le_bytes([b[*pos], b[*pos + 1]]) as usize;
                *pos += 2;
                let mut l = Vec::with_capacity(m);
                for _ in 0..m {
                    let x = i16::from_le_bytes([b[*pos], b[*pos + 1]]) as f64 / 100.0;
                    let y = i16::from_le_bytes([b[*pos + 2], b[*pos + 3]]) as f64 / 100.0;
                    *pos += 4;
                    l.push((x, y));
                }
                out.push(l);
            }
            out
        };
        let land = read_set(&mut pos);
        let borders = read_set(&mut pos);
        World { land, borders }
    })
}

const SEA: Rgba = [205, 222, 236, 255];
const LAND: Rgba = [241, 238, 228, 255];
const COAST: Rgba = [120, 135, 150, 255];
const BORDER: Rgba = [165, 160, 155, 255];
const HILITE: Rgba = [220, 40, 40, 255];
const HILITE_FILL: Rgba = [220, 40, 40, 70];

fn draw_basemap(cv: &mut Canvas, v: &View, lon_shift: f64) {
    let w = world();
    let tr = |l: &Vec<(f64, f64)>| -> Vec<(f64, f64)> {
        l.iter().map(|&(x, y)| v.px(x + lon_shift, y)).collect()
    };
    let rings: Vec<Vec<(f64, f64)>> = w.land.iter().map(tr).collect();
    cv.fill_rings(&rings, LAND);
    for b in &w.borders {
        cv.polyline(&tr(b), BORDER);
    }
    for r in &rings {
        cv.polyline(r, COAST);
        if let (Some(a), Some(b)) = (r.first(), r.last()) {
            cv.line(b.0, b.1, a.0, a.1, COAST);
        }
    }
}

fn draw_bbox(cv: &mut Canvas, v: &View, ll: [f64; 4]) {
    let (x0, y0) = v.px(ll[0], ll[3]);
    let (x1, y1) = v.px(ll[2], ll[1]);
    if (x1 - x0) < 4.0 && (y1 - y0) < 4.0 {
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let r = (cv.w as f64 / 60.0).max(3.5);
        cv.dot(cx, cy, r + 1.5, [255, 255, 255, 255]);
        cv.dot(cx, cy, r, HILITE);
    } else {
        cv.fill_rings(&[vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]], HILITE_FILL);
        cv.rect_outline(x0, y0, x1, y1, HILITE);
        cv.rect_outline(x0 - 1.0, y0 - 1.0, x1 + 1.0, y1 + 1.0, HILITE);
    }
}

/// Two locator images: whole world, and a regional zoom around `ll` (lon/lat bbox).
pub fn locator(ll: [f64; 4], w: usize, h: usize) -> (egui::ColorImage, egui::ColorImage) {
    // World (plate carrée, lat -60..85)
    let wb = [-180.0, -60.0, 180.0, 85.0];
    let mut cv = Canvas::new(w, h, SEA);
    let v = View::fit(wb, w, h, 0.0, 1.0);
    draw_basemap(&mut cv, &v, 0.0);
    draw_bbox(&mut cv, &v, ll);
    let world_img = cv.into_image();

    // Region
    let cx = (ll[0] + ll[2]) / 2.0;
    let cy = ((ll[1] + ll[3]) / 2.0).clamp(-80.0, 80.0);
    let half_h = (((ll[3] - ll[1]) / 2.0) * 4.0).clamp(1.2, 40.0);
    let coslat = cy.to_radians().cos().max(0.2);
    let aspect = w as f64 / h as f64;
    let half_w = (half_h * aspect / coslat).max((ll[2] - ll[0]) * 2.5);
    let rb = [cx - half_w, cy - half_h, cx + half_w, cy + half_h];
    let mut cv = Canvas::new(w, h, SEA);
    let v = View::fit(rb, w, h, 0.0, 1.0 / coslat);
    draw_basemap(&mut cv, &v, 0.0);
    if rb[0] < -180.0 {
        draw_basemap(&mut cv, &v, -360.0);
    }
    if rb[2] > 180.0 {
        draw_basemap(&mut cv, &v, 360.0);
    }
    draw_bbox(&mut cv, &v, ll);
    (world_img, cv.into_image())
}

// ---------------------------------------------------------------- color ramps

use std::sync::atomic::{AtomicU8, Ordering};

/// Color scale chosen by the user for value-colored previews (0 = automatic).
static RAMP: AtomicU8 = AtomicU8::new(0);

pub const RAMPS: [&str; 10] = [
    "Auto",
    "Terrain",
    "Viridis",
    "Magma",
    "Turbo",
    "Spectral",
    "Red-Yellow-Blue",
    "Blue-White-Red",
    "Blues",
    "Greys",
];

pub fn set_ramp(i: usize) {
    RAMP.store(i.min(RAMPS.len() - 1) as u8, Ordering::Relaxed);
}

pub fn ramp_index() -> usize {
    RAMP.load(Ordering::Relaxed) as usize
}

fn interp(stops: &[[u8; 3]], t: f32) -> Rgba {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let f = t * (stops.len() - 1) as f32;
    let i = (f.floor() as usize).min(stops.len() - 2);
    let k = f - i as f32;
    let (a, b) = (stops[i], stops[i + 1]);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * k).round() as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2]), 255]
}

/// Color for t in [0, 1] with ramp `i` (index into RAMPS; 0/1 = terrain).
pub fn ramp_by(i: usize, t: f32) -> Rgba {
    match i {
        2 => interp(
            &[
                [68, 1, 84],
                [72, 40, 120],
                [62, 74, 137],
                [49, 104, 142],
                [38, 130, 142],
                [31, 158, 137],
                [53, 183, 121],
                [109, 205, 89],
                [180, 222, 44],
                [253, 231, 37],
            ],
            t,
        ),
        3 => interp(
            &[
                [0, 0, 4],
                [28, 16, 68],
                [79, 18, 123],
                [129, 37, 129],
                [181, 54, 122],
                [229, 80, 100],
                [251, 135, 97],
                [254, 194, 135],
                [252, 253, 191],
            ],
            t,
        ),
        4 => interp(
            &[
                [48, 18, 59],
                [70, 107, 227],
                [40, 187, 236],
                [50, 241, 151],
                [164, 252, 60],
                [237, 208, 58],
                [251, 128, 34],
                [210, 49, 5],
                [122, 4, 3],
            ],
            t,
        ),
        5 => interp(
            &[
                [94, 79, 162],
                [50, 136, 189],
                [102, 194, 165],
                [171, 221, 164],
                [230, 245, 152],
                [254, 224, 139],
                [253, 174, 97],
                [244, 109, 67],
                [213, 62, 79],
                [158, 1, 66],
            ],
            t,
        ),
        6 => interp(
            &[
                [49, 54, 149],
                [69, 117, 180],
                [116, 173, 209],
                [171, 217, 233],
                [255, 255, 191],
                [254, 224, 144],
                [253, 174, 97],
                [244, 109, 67],
                [215, 48, 39],
                [165, 0, 38],
            ],
            t,
        ),
        7 => interp(
            &[
                [5, 48, 97],
                [33, 102, 172],
                [146, 197, 222],
                [247, 247, 247],
                [244, 165, 130],
                [178, 24, 43],
                [103, 0, 31],
            ],
            t,
        ),
        8 => interp(
            &[
                [247, 251, 255],
                [198, 219, 239],
                [107, 174, 214],
                [33, 113, 181],
                [8, 48, 107],
            ],
            t,
        ),
        9 => interp(&[[0, 0, 0], [255, 255, 255]], t),
        _ => terrain(t),
    }
}

/// Value ramp honoring the user's choice (terrain when automatic).
pub fn ramp_terrain(t: f32) -> Rgba {
    ramp_by(ramp_index(), t)
}

fn terrain(t: f32) -> Rgba {
    const STOPS: [(f32, [f32; 3]); 6] = [
        (0.0, [40.0, 90.0, 170.0]),
        (0.18, [80.0, 160.0, 120.0]),
        (0.4, [170.0, 200.0, 110.0]),
        (0.62, [210.0, 180.0, 110.0]),
        (0.82, [160.0, 110.0, 80.0]),
        (1.0, [245.0, 245.0, 245.0]),
    ];
    let t = t.clamp(0.0, 1.0);
    for w in STOPS.windows(2) {
        let (a, b) = (w[0], w[1]);
        if t <= b.0 {
            let k = (t - a.0) / (b.0 - a.0);
            return [
                (a.1[0] + (b.1[0] - a.1[0]) * k) as u8,
                (a.1[1] + (b.1[1] - a.1[1]) * k) as u8,
                (a.1[2] + (b.1[2] - a.1[2]) * k) as u8,
                255,
            ];
        }
    }
    [245, 245, 245, 255]
}

/// Seismic red-white-blue for t in [-1, 1].
pub fn ramp_seismic(t: f32) -> Rgba {
    let t = if t.is_finite() {
        t.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let r = ramp_index();
    if r > 0 {
        return ramp_by(r, (t + 1.0) / 2.0);
    }
    if t >= 0.0 {
        let k = 1.0 - t;
        [
            (255.0 * (0.55 + 0.45 * k)) as u8,
            (255.0 * k) as u8,
            (255.0 * k) as u8,
            255,
        ]
    } else {
        let k = 1.0 + t;
        [
            (255.0 * k) as u8,
            (255.0 * k) as u8,
            (255.0 * (0.55 + 0.45 * k)) as u8,
            255,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_decodes() {
        let w = world();
        assert!(w.land.len() > 1000);
        assert!(w.borders.len() > 100);
        let (wi, ri) = locator([15.6, 40.2, 15.9, 40.4], 300, 150);
        assert_eq!(wi.size, [300, 150]);
        assert_eq!(ri.size, [300, 150]);
    }

    #[test]
    fn clip_works() {
        assert!(clip(-10.0, -10.0, -5.0, -5.0, 0.0, 0.0, 10.0, 10.0).is_none());
        let c = clip(-10.0, 5.0, 20.0, 5.0, 0.0, 0.0, 10.0, 10.0).unwrap();
        assert!((c.0 - 0.0).abs() < 1e-9 && (c.2 - 10.0).abs() < 1e-9);
    }
}
