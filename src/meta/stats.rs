//! Statistics: raster bands (streamed chunk by chunk), attribute fields, SEG-Y amplitudes.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

use super::{segy, shp, tiff as mtiff, Details};
use crate::scan::{ext_of, Item};

pub const HIST_BINS: usize = 64;
const SAMPLE_CAP: usize = 400_000;
const RASTER_TIME_BUDGET: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, Default)]
pub struct NumStats {
    pub total: u64,
    pub valid: u64,
    pub nodata: u64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub std: f64,
    pub median: f64,
    pub hist: Vec<u64>,
    pub sampled: bool,
}

/// Streaming accumulator: exact count/min/max/mean/std (Welford), reservoir sample for
/// histogram and median.
pub struct Acc {
    nodata: Option<f64>,
    total: u64,
    valid: u64,
    min: f64,
    max: f64,
    mean: f64,
    m2: f64,
    sample: Vec<f64>,
    rng: u64,
}

impl Acc {
    pub fn new(nodata: Option<f64>) -> Self {
        Self {
            nodata,
            total: 0,
            valid: 0,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            mean: 0.0,
            m2: 0.0,
            sample: Vec::new(),
            rng: 0x9E3779B97F4A7C15,
        }
    }

    #[inline]
    pub fn push(&mut self, v: f64) {
        self.total += 1;
        if !v.is_finite() || v.abs() > 1e35 {
            return;
        }
        if let Some(nd) = self.nodata {
            if v == nd || (nd.abs() > 1e30 && (v - nd).abs() <= nd.abs() * 1e-6) {
                return;
            }
        }
        self.valid += 1;
        self.min = self.min.min(v);
        self.max = self.max.max(v);
        let d = v - self.mean;
        self.mean += d / self.valid as f64;
        self.m2 += d * (v - self.mean);
        if self.sample.len() < SAMPLE_CAP {
            self.sample.push(v);
        } else {
            // xorshift reservoir sampling
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            let j = (self.rng % self.valid) as usize;
            if j < SAMPLE_CAP {
                self.sample[j] = v;
            }
        }
    }

    pub fn finish(mut self) -> NumStats {
        let mut s = NumStats {
            total: self.total,
            valid: self.valid,
            nodata: self.total - self.valid,
            hist: vec![0; HIST_BINS],
            sampled: self.valid as usize > self.sample.len(),
            ..Default::default()
        };
        if self.valid == 0 {
            return s;
        }
        s.min = self.min;
        s.max = self.max;
        s.mean = self.mean;
        s.std = if self.valid > 1 {
            (self.m2 / (self.valid - 1) as f64).sqrt()
        } else {
            0.0
        };
        let span = (self.max - self.min).max(1e-12);
        for &v in &self.sample {
            let b = (((v - self.min) / span) * HIST_BINS as f64) as usize;
            s.hist[b.min(HIST_BINS - 1)] += 1;
        }
        let mid = self.sample.len() / 2;
        self.sample
            .select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
        s.median = self.sample[mid];
        s
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Number,
    Text,
    Date,
    Logical,
}

#[derive(Clone, Debug)]
pub struct FieldStats {
    pub name: String,
    pub kind: FieldKind,
    pub count: u64,
    pub nulls: u64,
    pub num: Option<NumStats>,
    pub distinct: usize,
    pub distinct_capped: bool,
    pub top: Vec<(String, u64)>,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct RasterStats {
    pub source: String,
    pub exact: bool,
    pub width: u64,
    pub height: u64,
    pub bands: Vec<NumStats>,
}

#[derive(Clone, Debug)]
pub enum Stats {
    Raster(RasterStats),
    Fields {
        source: String,
        fields: Vec<FieldStats>,
    },
    Amplitude {
        source: String,
        stats: NumStats,
    },
}

// ---------------------------------------------------------------- fields

const DISTINCT_CAP: usize = 20_000;

pub struct FieldAcc {
    name: String,
    kind: FieldKind,
    count: u64,
    nulls: u64,
    num: Option<Acc>,
    counts: HashMap<String, u64>,
    capped: bool,
}

impl FieldAcc {
    pub fn new(name: &str, kind: FieldKind) -> Self {
        let num = (kind == FieldKind::Number).then(|| Acc::new(None));
        Self {
            name: name.to_string(),
            kind,
            count: 0,
            nulls: 0,
            num,
            counts: HashMap::new(),
            capped: false,
        }
    }
    pub fn push(&mut self, v: Option<&str>) {
        self.count += 1;
        let Some(v) = v.map(str::trim).filter(|s| !s.is_empty()) else {
            self.nulls += 1;
            return;
        };
        if let Some(acc) = self.num.as_mut() {
            match v.parse::<f64>() {
                Ok(x) => acc.push(x),
                Err(_) => self.nulls += 1,
            }
        }
        if let Some(c) = self.counts.get_mut(v) {
            *c += 1;
        } else if self.counts.len() < DISTINCT_CAP {
            self.counts.insert(v.to_string(), 1);
        } else {
            self.capped = true;
        }
    }
    pub fn finish(self) -> FieldStats {
        let mut top: Vec<(String, u64)> =
            self.counts.iter().map(|(k, v)| (k.clone(), *v)).collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        top.truncate(12);
        FieldStats {
            name: self.name,
            kind: self.kind,
            count: self.count,
            nulls: self.nulls,
            num: self.num.map(Acc::finish),
            distinct: self.counts.len(),
            distinct_capped: self.capped,
            top,
        }
    }
}

fn dbf_kind(c: char) -> FieldKind {
    match c {
        'N' | 'F' | 'I' | 'O' | 'B' | '+' => FieldKind::Number,
        'D' | 'T' | '@' => FieldKind::Date,
        'L' => FieldKind::Logical,
        _ => FieldKind::Text,
    }
}

/// Full scan of a dBase file (up to `max_records`).
pub fn dbf_stats(path: &Path, info: &shp::DbfInfo, max_records: u64) -> Result<Stats, String> {
    let mut f = BufReader::new(File::open(path).map_err(|e| e.to_string())?);
    let mut h = [0u8; 32];
    f.read_exact(&mut h).map_err(|e| e.to_string())?;
    let header_len = u16::from_le_bytes([h[8], h[9]]) as u64;
    let rec_len = u16::from_le_bytes([h[10], h[11]]) as usize;
    f.seek(SeekFrom::Start(header_len))
        .map_err(|e| e.to_string())?;
    let enc =
        encoding_rs::Encoding::for_label(info.encoding.split(' ').next().unwrap_or("").as_bytes())
            .unwrap_or(encoding_rs::WINDOWS_1252);
    let mut accs: Vec<FieldAcc> = info
        .fields
        .iter()
        .map(|fd| FieldAcc::new(&fd.name, dbf_kind(fd.ftype)))
        .collect();
    let n = (info.n_records as u64).min(max_records);
    let mut rec = vec![0u8; rec_len];
    for _ in 0..n {
        if f.read_exact(&mut rec).is_err() {
            break;
        }
        if rec[0] == b'*' {
            continue;
        }
        let mut off = 1;
        for (fd, acc) in info.fields.iter().zip(accs.iter_mut()) {
            let end = (off + fd.len as usize).min(rec.len());
            let (s, _, _) = enc.decode(&rec[off.min(end)..end]);
            acc.push(Some(&s));
            off = end;
        }
    }
    let source = if (info.n_records as u64) > n {
        format!("First {} of {} records", n, info.n_records)
    } else {
        format!("All {} records", info.n_records)
    };
    Ok(Stats::Fields {
        source,
        fields: accs.into_iter().map(FieldAcc::finish).collect(),
    })
}

/// Column statistics of a GeoPackage / SQLite table (geometry column skipped).
pub fn gpkg_stats(
    path: &Path,
    table: &str,
    skip: Option<&str>,
    max_rows: usize,
) -> Result<Stats, String> {
    let c = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let mut cols: Vec<(String, String)> = Vec::new();
    {
        let mut st = c
            .prepare(&format!("PRAGMA table_info({})", q(table)))
            .map_err(|e| e.to_string())?;
        let it = st
            .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
            .map_err(|e| e.to_string())?;
        for (n, t) in it.flatten() {
            if Some(n.as_str()) != skip {
                cols.push((n, t.to_uppercase()));
            }
        }
    }
    let kind = |t: &str| {
        if t.contains("INT")
            || t.contains("REAL")
            || t.contains("FLOA")
            || t.contains("DOUB")
            || t.contains("NUM")
            || t.contains("DEC")
        {
            FieldKind::Number
        } else if t.contains("DATE") || t.contains("TIME") {
            FieldKind::Date
        } else if t.contains("BOOL") {
            FieldKind::Logical
        } else {
            FieldKind::Text
        }
    };
    let mut accs: Vec<FieldAcc> = cols
        .iter()
        .map(|(n, t)| FieldAcc::new(n, kind(t)))
        .collect();
    if cols.is_empty() {
        return Ok(Stats::Fields {
            source: String::new(),
            fields: vec![],
        });
    }
    let sel = cols.iter().map(|c| q(&c.0)).collect::<Vec<_>>().join(", ");
    let total: i64 = c
        .query_row(&format!("SELECT count(*) FROM {}", q(table)), [], |r| {
            r.get(0)
        })
        .unwrap_or(0);
    let mut st = c
        .prepare(&format!("SELECT {sel} FROM {} LIMIT {max_rows}", q(table)))
        .map_err(|e| e.to_string())?;
    let mut rows = st.query([]).map_err(|e| e.to_string())?;
    let mut n = 0u64;
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        n += 1;
        for (i, acc) in accs.iter_mut().enumerate() {
            use rusqlite::types::ValueRef as V;
            match r.get_ref(i) {
                Ok(V::Null) | Err(_) => acc.push(None),
                Ok(V::Integer(v)) => acc.push(Some(&v.to_string())),
                Ok(V::Real(v)) => acc.push(Some(&v.to_string())),
                Ok(V::Text(t)) => acc.push(Some(&String::from_utf8_lossy(t))),
                Ok(V::Blob(b)) => acc.push(Some(&format!("<blob {} B>", b.len()))),
            }
        }
    }
    let source = if (total as u64) > n {
        format!("First {n} of {total} rows of {table}")
    } else {
        format!("All {n} rows of {table}")
    };
    Ok(Stats::Fields {
        source,
        fields: accs.into_iter().map(FieldAcc::finish).collect(),
    })
}

// ---------------------------------------------------------------- raster

fn push_result(d: tiff::decoder::DecodingResult, bands: usize, accs: &mut [Acc]) {
    use tiff::decoder::DecodingResult as D;
    macro_rules! feed {
        ($v:expr) => {
            for (i, x) in $v.iter().enumerate() {
                let b = i % bands;
                if b < accs.len() {
                    accs[b].push(*x as f64);
                }
            }
        };
    }
    match d {
        D::U8(v) => feed!(v),
        D::U16(v) => feed!(v),
        D::U32(v) => feed!(v),
        D::U64(v) => feed!(v),
        D::I8(v) => feed!(v),
        D::I16(v) => feed!(v),
        D::I32(v) => feed!(v),
        D::I64(v) => feed!(v),
        D::F32(v) => feed!(v),
        D::F64(v) => feed!(v),
        D::F16(v) => {
            let v: Vec<f32> = v.into_iter().map(f32::from).collect();
            feed!(v)
        }
    }
}

pub fn tiff_stats(path: &Path, info: &mtiff::TiffInfo) -> Result<Stats, String> {
    use tiff::decoder::{ChunkType, Decoder, Limits};
    let f = File::open(path).map_err(|e| e.to_string())?;
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut dec = Decoder::new(BufReader::new(f))
        .map_err(|e| e.to_string())?
        .with_limits(Limits::unlimited());
    let nodata = info
        .nodata
        .as_ref()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .or_else(|| mtiff::implicit_nodata(path, info));
    let planar = info.planar == 2;
    let bands = if planar {
        1
    } else {
        info.bands.max(1) as usize
    };
    let nb = bands.min(16);

    // Very large file: statistics from the smallest decent overview (approximate).
    let mut source = "Full resolution".to_string();
    let mut exact = true;
    let mut ifd = 0usize;
    if size > 1_500 * 1024 * 1024 && info.n_ifds > 1 {
        let mut best: Option<(usize, u32)> = None;
        let mut i = 0;
        while dec.more_images() && i < 32 {
            if dec.next_image().is_err() {
                break;
            }
            i += 1;
            let (w, _) = dec.dimensions().map_err(|e| e.to_string())?;
            if w >= 512 && best.map(|b| w < b.1).unwrap_or(true) {
                best = Some((i, w));
            }
        }
        if let Some((i, _)) = best {
            ifd = i;
            exact = false;
        }
    }
    dec.seek_to_image(ifd).map_err(|e| e.to_string())?;
    let (w, h) = dec.dimensions().map_err(|e| e.to_string())?;
    if ifd > 0 {
        source = format!("Approximate, from overview {w} × {h}");
    }
    let n_chunks = match dec.get_chunk_type() {
        ChunkType::Strip => dec.strip_count().map_err(|e| e.to_string())?,
        ChunkType::Tile => dec.tile_count().map_err(|e| e.to_string())?,
    };
    let n_chunks = if planar {
        n_chunks / (info.bands.max(1) as u32)
    } else {
        n_chunks
    };
    let mut accs: Vec<Acc> = (0..nb).map(|_| Acc::new(nodata)).collect();
    let t0 = Instant::now();
    let mut done = 0u32;
    for c in 0..n_chunks {
        if t0.elapsed() > RASTER_TIME_BUDGET {
            break;
        }
        match dec.read_chunk(c) {
            Ok(d) => push_result(d, bands, &mut accs),
            Err(e) => return Err(e.to_string()),
        }
        done += 1;
    }
    if done < n_chunks {
        exact = false;
        source = format!(
            "Partial: {:.0}% of the image read (time limit)",
            100.0 * done as f64 / n_chunks.max(1) as f64
        );
    }
    if planar && info.bands > 1 {
        source.push_str(" · band 1 only (planar layout)");
    }
    Ok(Stats::Raster(RasterStats {
        source,
        exact,
        width: info.width,
        height: info.height,
        bands: accs.into_iter().map(Acc::finish).collect(),
    }))
}

pub fn values_stats(vals: &[f32], nodata: Option<f32>, w: u64, h: u64) -> Stats {
    let mut a = Acc::new(nodata.map(|v| v as f64));
    for &v in vals {
        a.push(v as f64);
    }
    Stats::Raster(RasterStats {
        source: "Full resolution".into(),
        exact: true,
        width: w,
        height: h,
        bands: vec![a.finish()],
    })
}

/// Statistics of every band of an ERDAS image, block by block at full resolution.
pub fn hfa_stats(path: &Path, hi: &geoformats::hfa::ImgInfo) -> Result<Stats, String> {
    let mut bands = Vec::new();
    for b in hi.bands.iter().take(16) {
        let mut a = Acc::new(b.nodata);
        geoformats::hfa::for_each_value(path, b, |v| a.push(v))?;
        bands.push(a.finish());
    }
    Ok(Stats::Raster(RasterStats {
        source: "Full resolution".into(),
        exact: true,
        width: hi.width() as u64,
        height: hi.height() as u64,
        bands,
    }))
}

pub fn segy_stats(path: &Path, s: &segy::SegyInfo) -> Result<Stats, String> {
    let bps = match s.format_code {
        1 | 2 | 5 => 4,
        3 => 2,
        8 => 1,
        _ => return Err("unsupported sample format".into()),
    };
    let ns = s.samples_per_trace as usize;
    let ntot = s.n_traces.unwrap_or(0) as usize;
    let ntr = ntot.min(2000);
    let tl = 240 + ns * bps;
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(3600 + 3200 * s.ext_headers.max(0) as u64))
        .map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; ntr * tl];
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    let mut acc = Acc::new(None);
    let le = s.little_endian;
    for t in buf.chunks(tl) {
        for i in 0..ns {
            let o = 240 + i * bps;
            let v = match s.format_code {
                1 => super::preview::ibm_to_f32([t[o], t[o + 1], t[o + 2], t[o + 3]]) as f64,
                2 => {
                    let a = [t[o], t[o + 1], t[o + 2], t[o + 3]];
                    (if le {
                        i32::from_le_bytes(a)
                    } else {
                        i32::from_be_bytes(a)
                    }) as f64
                }
                5 => {
                    let a = [t[o], t[o + 1], t[o + 2], t[o + 3]];
                    (if le {
                        f32::from_le_bytes(a)
                    } else {
                        f32::from_be_bytes(a)
                    }) as f64
                }
                3 => {
                    let a = [t[o], t[o + 1]];
                    (if le {
                        i16::from_le_bytes(a)
                    } else {
                        i16::from_be_bytes(a)
                    }) as f64
                }
                _ => t[o] as i8 as f64,
            };
            acc.push(v);
        }
    }
    let source = if ntr < ntot {
        format!("Amplitudes of the first {ntr} of {ntot} traces")
    } else {
        format!("Amplitudes of all {ntot} traces")
    };
    Ok(Stats::Amplitude {
        source,
        stats: acc.finish(),
    })
}

pub fn parquet_stats(
    path: &Path,
    pq: &super::parquet::ParquetInfo,
    max_rows: usize,
) -> Result<Stats, String> {
    let skip: Vec<String> = pq.geo.iter().map(|g| g.name.clone()).collect();
    let mut accs: Vec<FieldAcc> = Vec::new();
    let mut n = 0u64;
    super::parquet::for_each_row(path, &skip, max_rows, |row| {
        if accs.is_empty() {
            accs = row
                .iter()
                .map(|(name, _, numeric)| {
                    FieldAcc::new(
                        name,
                        if *numeric {
                            FieldKind::Number
                        } else {
                            FieldKind::Text
                        },
                    )
                })
                .collect();
        }
        for (acc, (_, v, _)) in accs.iter_mut().zip(row.iter()) {
            acc.push(Some(v.as_str()));
        }
        n += 1;
    })?;
    let source = if (n as i64) < pq.n_rows {
        format!("First {} of {} rows", n, pq.n_rows)
    } else {
        format!("All {n} rows")
    };
    Ok(Stats::Fields {
        source,
        fields: accs.into_iter().map(FieldAcc::finish).collect(),
    })
}

/// Statistics computed automatically after the details (GeoPackage stats are per layer, on demand).
pub fn compute(item: &Item, d: &Details) -> Option<Result<Stats, String>> {
    match d {
        Details::Shapefile(s) => {
            let dbf = shp::sibling(
                &item.path,
                "dbf",
                &item
                    .sidecars
                    .iter()
                    .map(|s| s.path.clone())
                    .collect::<Vec<_>>(),
            )?;
            s.dbf.as_ref().map(|info| dbf_stats(&dbf, info, 2_000_000))
        }
        Details::Dbf(info) => Some(dbf_stats(&item.path, info, 2_000_000)),
        Details::Raster(r) => {
            if let Some(t) = &r.tiff {
                Some(tiff_stats(&item.path, t))
            } else if let Some(hi) = &r.hfa {
                Some(hfa_stats(&item.path, hi))
            } else if let Some(m) = &r.mosaic {
                Some(Ok(super::mosaic::stats(m)))
            } else if ext_of(&item.path) == "asc" {
                Some(
                    super::preview::read_ascii_grid(&item.path)
                        .map(|g| values_stats(&g.vals, g.nodata, g.ncols as u64, g.nrows as u64)),
                )
            } else {
                None
            }
        }
        Details::Segy(s) => Some(segy_stats(&item.path, s)),
        Details::Parquet(pq) => Some(parquet_stats(&item.path, pq, 300_000)),
        Details::GeoJson(gj) => {
            let mut accs: Vec<FieldAcc> = gj
                .fields
                .iter()
                .map(|(n, t)| {
                    FieldAcc::new(
                        n,
                        match *t {
                            "Number" => FieldKind::Number,
                            "Boolean" => FieldKind::Logical,
                            _ => FieldKind::Text,
                        },
                    )
                })
                .collect();
            for r in gj.rows.iter() {
                for (a, v) in accs.iter_mut().zip(r) {
                    a.push(Some(v.as_str()));
                }
            }
            Some(Ok(Stats::Fields {
                source: format!("All {} features", gj.n_features),
                fields: accs.into_iter().map(FieldAcc::finish).collect(),
            }))
        }
        Details::Xyz(x) => Some(Ok(Stats::Amplitude {
            source: if x.truncated {
                format!("Z of the first {} points", x.n)
            } else {
                format!("Z of all {} points", x.n)
            },
            stats: x.zstats.clone(),
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acc_basic() {
        let mut a = Acc::new(Some(-9999.0));
        for v in [1.0, 2.0, 3.0, 4.0, -9999.0, f64::NAN] {
            a.push(v);
        }
        let s = a.finish();
        assert_eq!(s.total, 6);
        assert_eq!(s.valid, 4);
        assert_eq!(s.nodata, 2);
        assert_eq!(s.min, 1.0);
        assert_eq!(s.max, 4.0);
        assert!((s.mean - 2.5).abs() < 1e-12);
        assert!((s.std - 1.2909944).abs() < 1e-6);
        assert_eq!(s.hist.iter().sum::<u64>(), 4);
    }

    #[test]
    fn field_acc() {
        let mut f = FieldAcc::new("x", FieldKind::Number);
        for v in ["1", "2", "", "2", "abc"] {
            f.push(Some(v));
        }
        let s = f.finish();
        assert_eq!(s.count, 5);
        assert_eq!(s.nulls, 2);
        assert_eq!(s.num.as_ref().unwrap().valid, 3);
        assert_eq!(s.top[0], ("2".to_string(), 2));
    }
}
