//! GeoTIFF writer for single-band Float32 rasters: 256 × 256 tiles, Deflate with the
//! floating-point predictor, internal overviews (averages of 2 × 2 cells), NoData,
//! EPSG code in the GeoKeys. Rows are pushed top to bottom; the overviews are built on
//! the way, so the whole raster is never in memory. BigTIFF when it could exceed 4 GB.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

pub const TILE: usize = 256;

pub struct Spec {
    pub width: usize,
    pub height: usize,
    pub x0: f64,
    pub y1: f64,
    pub res_x: f64,
    pub res_y: f64,
    pub epsg: Option<u32>,
    pub geographic: bool,
    pub nodata: f64,
}

struct Level {
    w: usize,
    h: usize,
    /// rows waiting to form a row of tiles
    buf: Vec<f32>,
    rows: usize,
    /// rows written so far (whole tile rows)
    done_rows: usize,
    /// first row of a pair, waiting for the second one (for the next level)
    pending: Option<Vec<f32>>,
    offsets: Vec<u64>,
    counts: Vec<u64>,
}

pub struct Writer {
    f: BufWriter<File>,
    pos: u64,
    big: bool,
    spec: Spec,
    levels: Vec<Level>,
}

impl Writer {
    pub fn create(path: &Path, spec: Spec) -> Result<Writer, String> {
        let mut dims = vec![(spec.width, spec.height)];
        let (mut w, mut h) = (spec.width, spec.height);
        while w.max(h) > TILE {
            w = w.div_ceil(2);
            h = h.div_ceil(2);
            dims.push((w, h));
        }
        let raw: f64 = dims.iter().map(|d| d.0 as f64 * d.1 as f64 * 4.0).sum();
        let big = raw > 3.8e9;
        let f = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut f = BufWriter::with_capacity(1 << 20, f);
        let head: Vec<u8> = if big {
            vec![b'I', b'I', 43, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        } else {
            vec![b'I', b'I', 42, 0, 0, 0, 0, 0]
        };
        f.write_all(&head).map_err(|e| e.to_string())?;
        let levels = dims
            .into_iter()
            .map(|(w, h)| Level {
                w,
                h,
                buf: Vec::with_capacity(w * TILE),
                rows: 0,
                done_rows: 0,
                pending: None,
                offsets: Vec::new(),
                counts: Vec::new(),
            })
            .collect();
        Ok(Writer {
            f,
            pos: head.len() as u64,
            big,
            spec,
            levels,
        })
    }

    /// Push the next full-resolution row (NaN = NoData).
    pub fn push_row(&mut self, row: &[f32]) -> Result<(), String> {
        self.push(0, row.to_vec())
    }

    fn push(&mut self, li: usize, row: Vec<f32>) -> Result<(), String> {
        // next level: average of this row and the previous one, 2 × 2 cells
        if li + 1 < self.levels.len() {
            match self.levels[li].pending.take() {
                None => self.levels[li].pending = Some(row.clone()),
                Some(prev) => {
                    let half = reduce(&prev, Some(&row), self.levels[li + 1].w);
                    self.push(li + 1, half)?;
                }
            }
        }
        let lv = &mut self.levels[li];
        lv.buf.extend_from_slice(&row);
        lv.rows += 1;
        if lv.rows == TILE || lv.done_rows + lv.rows == lv.h {
            self.flush_tiles(li)?;
        }
        Ok(())
    }

    fn flush_tiles(&mut self, li: usize) -> Result<(), String> {
        let nd = self.spec.nodata as f32;
        let (w, rows) = (self.levels[li].w, self.levels[li].rows);
        let ntx = w.div_ceil(TILE);
        let buf = std::mem::take(&mut self.levels[li].buf);
        // compress the tiles of this row in parallel
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 8);
        let mut encoded: Vec<Vec<u8>> = vec![Vec::new(); ntx];
        let per = ntx.div_ceil(threads);
        std::thread::scope(|sc| {
            for (k, slot) in encoded.chunks_mut(per).enumerate() {
                let buf = &buf;
                sc.spawn(move || {
                    for (j, out) in slot.iter_mut().enumerate() {
                        let tx = k * per + j;
                        let mut t = vec![nd; TILE * TILE];
                        for r in 0..rows {
                            for c in 0..TILE {
                                let x = tx * TILE + c;
                                if x < w {
                                    let v = buf[r * w + x];
                                    t[r * TILE + c] = if v.is_finite() { v } else { nd };
                                }
                            }
                        }
                        *out = encode_tile(&t);
                    }
                });
            }
        });
        for e in encoded {
            self.f.write_all(&e).map_err(|e| e.to_string())?;
            let lv = &mut self.levels[li];
            lv.offsets.push(self.pos);
            lv.counts.push(e.len() as u64);
            self.pos += e.len() as u64;
        }
        let lv = &mut self.levels[li];
        lv.done_rows += rows;
        lv.rows = 0;
        lv.buf = Vec::with_capacity(w * TILE);
        Ok(())
    }

    /// Write the directories and close the file.
    pub fn finish(mut self) -> Result<(), String> {
        // odd number of rows: the last one alone makes the last row of the next level
        for li in 0..self.levels.len() {
            if li + 1 < self.levels.len() {
                if let Some(prev) = self.levels[li].pending.take() {
                    let half = reduce(&prev, None, self.levels[li + 1].w);
                    self.push(li + 1, half)?;
                }
            }
        }
        for lv in &self.levels {
            if lv.done_rows != lv.h {
                return Err(format!("{} of {} rows written", lv.done_rows, lv.h));
            }
        }
        let mut ifd_offsets = Vec::new();
        let mut next_ptr_pos = Vec::new();
        for li in 0..self.levels.len() {
            let (off, nptr) = self.write_ifd(li)?;
            ifd_offsets.push(off);
            next_ptr_pos.push(nptr);
        }
        self.f.flush().map_err(|e| e.to_string())?;
        let mut f = self.f.into_inner().map_err(|e| e.to_string())?;
        let big = self.big;
        let put = |f: &mut File, at: u64, v: u64| -> Result<(), String> {
            f.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
            if big {
                f.write_all(&v.to_le_bytes())
            } else {
                f.write_all(&(v as u32).to_le_bytes())
            }
            .map_err(|e| e.to_string())
        };
        put(&mut f, if big { 8 } else { 4 }, ifd_offsets[0])?;
        for i in 0..ifd_offsets.len() - 1 {
            put(&mut f, next_ptr_pos[i], ifd_offsets[i + 1])?;
        }
        f.sync_all().ok();
        Ok(())
    }

    /// Returns (offset of the IFD, position of its next-IFD pointer).
    fn write_ifd(&mut self, li: usize) -> Result<(u64, u64), String> {
        let lv = &self.levels[li];
        let main = li == 0;
        let s = &self.spec;
        let mut tags: Vec<(u16, Val)> = vec![
            (254, Val::Long(vec![if main { 0 } else { 1 }])),
            (256, Val::Long(vec![lv.w as u64])),
            (257, Val::Long(vec![lv.h as u64])),
            (258, Val::Short(vec![32])),
            (259, Val::Short(vec![8])),
            (262, Val::Short(vec![1])),
            (277, Val::Short(vec![1])),
            (284, Val::Short(vec![1])),
            (317, Val::Short(vec![3])),
            (322, Val::Long(vec![TILE as u64])),
            (323, Val::Long(vec![TILE as u64])),
            (324, Val::Offs(lv.offsets.clone())),
            (325, Val::Offs(lv.counts.clone())),
            (339, Val::Short(vec![3])),
        ];
        if main {
            tags.push((33550, Val::Double(vec![s.res_x, s.res_y, 0.0])));
            tags.push((33922, Val::Double(vec![0.0, 0.0, 0.0, s.x0, s.y1, 0.0])));
            let mut keys: Vec<u64> = vec![1, 1, 0, 0];
            keys.extend([1024, 0, 1, if s.geographic { 2 } else { 1 }]);
            keys.extend([1025, 0, 1, 1]);
            if let Some(e) = s.epsg {
                keys.extend([if s.geographic { 2048 } else { 3072 }, 0, 1, e as u64]);
            }
            keys[3] = (keys.len() as u64 - 4) / 4;
            tags.push((34735, Val::Short(keys)));
        }
        let nd = if s.nodata.fract() == 0.0 && s.nodata.abs() < 1e15 {
            format!("{}", s.nodata as i64)
        } else {
            format!("{}", s.nodata)
        };
        tags.push((42113, Val::Ascii(nd)));
        // out-of-line values first
        let inline = if self.big { 8 } else { 4 };
        let mut placed: Vec<(u16, u16, u64, Vec<u8>)> = Vec::new(); // tag, type, count, inline bytes or offset
        for (tag, v) in &tags {
            let (ty, count, bytes) = v.encode(self.big);
            if bytes.len() <= inline {
                let mut b = bytes;
                b.resize(inline, 0);
                placed.push((*tag, ty, count, b));
            } else {
                if self.pos % 2 == 1 {
                    self.f.write_all(&[0]).map_err(|e| e.to_string())?;
                    self.pos += 1;
                }
                let at = self.pos;
                self.f.write_all(&bytes).map_err(|e| e.to_string())?;
                self.pos += bytes.len() as u64;
                let b = if self.big {
                    at.to_le_bytes().to_vec()
                } else {
                    (at as u32).to_le_bytes().to_vec()
                };
                placed.push((*tag, ty, count, b));
            }
        }
        if self.pos % 2 == 1 {
            self.f.write_all(&[0]).map_err(|e| e.to_string())?;
            self.pos += 1;
        }
        let ifd_at = self.pos;
        let mut out = Vec::new();
        if self.big {
            out.extend((placed.len() as u64).to_le_bytes());
        } else {
            out.extend((placed.len() as u16).to_le_bytes());
        }
        for (tag, ty, count, b) in &placed {
            out.extend(tag.to_le_bytes());
            out.extend(ty.to_le_bytes());
            if self.big {
                out.extend(count.to_le_bytes());
            } else {
                out.extend((*count as u32).to_le_bytes());
            }
            out.extend(b);
        }
        let next_at = ifd_at + out.len() as u64;
        out.extend(vec![0u8; inline]);
        self.f.write_all(&out).map_err(|e| e.to_string())?;
        self.pos += out.len() as u64;
        Ok((ifd_at, next_at))
    }
}

enum Val {
    Short(Vec<u64>),
    Long(Vec<u64>),
    /// tile offsets / byte counts: LONG, or LONG8 in BigTIFF
    Offs(Vec<u64>),
    Double(Vec<f64>),
    Ascii(String),
}

impl Val {
    fn encode(&self, big: bool) -> (u16, u64, Vec<u8>) {
        match self {
            Val::Short(v) => (3, v.len() as u64, v.iter().flat_map(|x| (*x as u16).to_le_bytes()).collect()),
            Val::Long(v) => (4, v.len() as u64, v.iter().flat_map(|x| (*x as u32).to_le_bytes()).collect()),
            Val::Offs(v) if big => (16, v.len() as u64, v.iter().flat_map(|x| x.to_le_bytes()).collect()),
            Val::Offs(v) => (4, v.len() as u64, v.iter().flat_map(|x| (*x as u32).to_le_bytes()).collect()),
            Val::Double(v) => (12, v.len() as u64, v.iter().flat_map(|x| x.to_le_bytes()).collect()),
            Val::Ascii(s) => {
                let mut b = s.as_bytes().to_vec();
                b.push(0);
                (2, b.len() as u64, b)
            }
        }
    }
}

/// Average 2 × 2 cells (NoData-aware): rows `a` and `b` (b absent for an odd last row).
fn reduce(a: &[f32], b: Option<&[f32]>, out_w: usize) -> Vec<f32> {
    let w = a.len();
    (0..out_w)
        .map(|i| {
            let (mut s, mut n) = (0f64, 0u32);
            for x in [2 * i, 2 * i + 1] {
                if x >= w {
                    continue;
                }
                for v in [Some(a[x]), b.map(|b| b[x])].into_iter().flatten() {
                    if v.is_finite() {
                        s += v as f64;
                        n += 1;
                    }
                }
            }
            if n > 0 {
                (s / n as f64) as f32
            } else {
                f32::NAN
            }
        })
        .collect()
}

/// Floating-point predictor (TIFF Technical Note 3) + zlib.
fn encode_tile(t: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(t.len() * 4);
    let mut row = vec![0u8; TILE * 4];
    for r in 0..TILE {
        let src = &t[r * TILE..(r + 1) * TILE];
        // byte planes, most significant byte first
        for (i, v) in src.iter().enumerate() {
            let b = v.to_be_bytes();
            for k in 0..4 {
                row[k * TILE + i] = b[k];
            }
        }
        for i in (1..row.len()).rev() {
            row[i] = row[i].wrapping_sub(row[i - 1]);
        }
        bytes.extend_from_slice(&row);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
    z.write_all(&bytes).unwrap();
    z.finish().unwrap()
}

/// Write the window of `m` covering the whole mosaic. `rows_done` counts output rows;
/// setting `cancel` stops (the partial file is removed).
pub fn write_mosaic(
    m: &crate::mosaic::Mosaic,
    out: &Path,
    rows_done: &std::sync::atomic::AtomicU64,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let geographic = m.epsg.map(|e| (4000..5000).contains(&e)).unwrap_or(false)
        || m.wkt.as_deref().map(|w| w.trim_start().starts_with("GEOGCS")).unwrap_or(false);
    let nodata = if m.nodata.is_finite() { m.nodata } else { -9999.0 };
    let mut w = Writer::create(
        out,
        Spec {
            width: m.width,
            height: m.height,
            x0: m.x0,
            y1: m.y1,
            res_x: m.res_x,
            res_y: m.res_y,
            epsg: m.epsg,
            geographic,
            nodata,
        },
    )?;
    let band = TILE;
    let mut y = 0;
    let res = (|| -> Result<(), String> {
        while y < m.height {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            let n = band.min(m.height - y);
            let win = [
                m.x0,
                m.y1 - (y + n) as f64 * m.res_y,
                m.x0 + m.width as f64 * m.res_x,
                m.y1 - y as f64 * m.res_y,
            ];
            let vals = m.render(win, m.width, n, true);
            for r in 0..n {
                w.push_row(&vals[r * m.width..(r + 1) * m.width])?;
            }
            y += n;
            rows_done.store(y as u64, Ordering::Relaxed);
        }
        w.finish()
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(out);
    } else if m.epsg.is_none() {
        // CRS without EPSG code: GDAL reads it from the .aux.xml
        if let Some(wkt) = m.wkt.as_deref() {
            let aux = format!(
                "<PAMDataset>\n  <SRS dataAxisToSRSAxisMapping=\"1,2\">{}</SRS>\n</PAMDataset>\n",
                wkt.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
            );
            let mut p = out.as_os_str().to_owned();
            p.push(".aux.xml");
            let _ = std::fs::write(p, aux);
        }
    }
    res
}
