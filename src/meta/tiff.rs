//! Minimal TIFF / BigTIFF tag reader for GeoTIFF metadata. Reads only the IFDs,
//! never pixel data.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Clone, Debug, Default)]
pub struct TiffInfo {
    pub width: u64,
    pub height: u64,
    pub bands: u64,
    pub bits: Vec<u64>,
    pub sample_format: u64,
    pub compression: u64,
    pub planar: u64,
    pub photometric: u64,
    pub tiled: bool,
    pub bigtiff: bool,
    pub pixel_scale: Option<[f64; 3]>,
    pub tiepoint: Option<[f64; 6]>,
    pub gcps: Vec<[f64; 6]>,
    pub transform: Option<Vec<f64>>,
    pub epsg: Option<u32>,
    pub model_type: Option<u16>,
    pub citation: Option<String>,
    pub nodata: Option<String>,
    pub n_ifds: usize,
}

struct R {
    f: File,
    le: bool,
    big: bool,
}

impl R {
    fn u16b(&self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        if self.le {
            u16::from_le_bytes(a)
        } else {
            u16::from_be_bytes(a)
        }
    }
    fn u32b(&self, b: &[u8]) -> u32 {
        let a: [u8; 4] = b[..4].try_into().unwrap();
        if self.le {
            u32::from_le_bytes(a)
        } else {
            u32::from_be_bytes(a)
        }
    }
    fn u64b(&self, b: &[u8]) -> u64 {
        let a: [u8; 8] = b[..8].try_into().unwrap();
        if self.le {
            u64::from_le_bytes(a)
        } else {
            u64::from_be_bytes(a)
        }
    }
    fn read_at(&mut self, off: u64, len: usize) -> std::io::Result<Vec<u8>> {
        self.f.seek(SeekFrom::Start(off))?;
        let mut b = vec![0u8; len];
        self.f.read_exact(&mut b)?;
        Ok(b)
    }
}

#[derive(Clone)]
struct Entry {
    tag: u16,
    typ: u16,
    count: u64,
    raw: Vec<u8>, // inline value bytes (4 or 8)
}

fn type_size(t: u16) -> usize {
    match t {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 | 16 | 17 | 18 => 8,
        _ => 1,
    }
}

const MAX_VALUES: u64 = 1 << 16;

fn value_bytes(r: &mut R, e: &Entry) -> std::io::Result<Vec<u8>> {
    let n = e.count.min(MAX_VALUES) as usize * type_size(e.typ);
    let inline = if r.big { 8 } else { 4 };
    if (e.count as usize) * type_size(e.typ) <= inline {
        Ok(e.raw[..n.min(inline)].to_vec())
    } else {
        let off = if r.big {
            r.u64b(&e.raw)
        } else {
            r.u32b(&e.raw) as u64
        };
        r.read_at(off, n)
    }
}

fn as_u64s(r: &mut R, e: &Entry) -> Vec<u64> {
    let Ok(b) = value_bytes(r, e) else {
        return vec![];
    };
    let sz = type_size(e.typ);
    b.chunks(sz)
        .filter(|c| c.len() == sz)
        .map(|c| match e.typ {
            1 | 7 => c[0] as u64,
            3 => r.u16b(c) as u64,
            4 | 13 => r.u32b(c) as u64,
            16 | 18 => r.u64b(c),
            _ => 0,
        })
        .collect()
}

fn as_f64s(r: &mut R, e: &Entry) -> Vec<f64> {
    let Ok(b) = value_bytes(r, e) else {
        return vec![];
    };
    let sz = type_size(e.typ);
    b.chunks(sz)
        .filter(|c| c.len() == sz)
        .map(|c| match e.typ {
            12 => f64::from_bits(r.u64b(c)),
            11 => f32::from_bits(r.u32b(c)) as f64,
            3 => r.u16b(c) as f64,
            4 => r.u32b(c) as f64,
            _ => f64::NAN,
        })
        .collect()
}

fn as_ascii(r: &mut R, e: &Entry) -> String {
    let Ok(b) = value_bytes(r, e) else {
        return String::new();
    };
    String::from_utf8_lossy(&b)
        .trim_end_matches('\0')
        .to_string()
}

fn read_ifd(r: &mut R, off: u64) -> std::io::Result<(Vec<Entry>, u64)> {
    let (cnt, esz, hdr) = if r.big {
        let b = r.read_at(off, 8)?;
        (r.u64b(&b), 20usize, 8u64)
    } else {
        let b = r.read_at(off, 2)?;
        (r.u16b(&b) as u64, 12usize, 2u64)
    };
    let cnt = cnt.min(4096);
    let ptr_size = if r.big { 8 } else { 4 };
    let b = r.read_at(off + hdr, cnt as usize * esz + ptr_size)?;
    let mut entries = Vec::with_capacity(cnt as usize);
    for i in 0..cnt as usize {
        let e = &b[i * esz..(i + 1) * esz];
        let tag = r.u16b(&e[0..2]);
        let typ = r.u16b(&e[2..4]);
        let (count, raw) = if r.big {
            (r.u64b(&e[4..12]), e[12..20].to_vec())
        } else {
            (r.u32b(&e[4..8]) as u64, e[8..12].to_vec())
        };
        entries.push(Entry {
            tag,
            typ,
            count,
            raw,
        });
    }
    let tail = &b[cnt as usize * esz..];
    let next = if r.big {
        r.u64b(tail)
    } else {
        r.u32b(tail) as u64
    };
    Ok((entries, next))
}

pub fn read(path: &Path) -> Result<TiffInfo, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut h = [0u8; 16];
    let got = f.read(&mut h).map_err(|e| e.to_string())?;
    if got < 8 {
        return Err("file too small".into());
    }
    let le = match &h[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return Err("not a TIFF file".into()),
    };
    let mut r = R { f, le, big: false };
    let magic = r.u16b(&h[2..4]);
    let first = match magic {
        42 => r.u32b(&h[4..8]) as u64,
        43 => {
            r.big = true;
            r.u64b(&h[8..16])
        }
        _ => return Err("not a TIFF file".into()),
    };

    let (entries, mut next) = read_ifd(&mut r, first).map_err(|e| e.to_string())?;
    let mut info = TiffInfo {
        bigtiff: r.big,
        n_ifds: 1,
        bands: 1,
        sample_format: 1,
        ..Default::default()
    };

    let find = |t: u16| entries.iter().find(|e| e.tag == t).cloned();
    if let Some(e) = find(256) {
        info.width = as_u64s(&mut r, &e).first().copied().unwrap_or(0);
    }
    if let Some(e) = find(257) {
        info.height = as_u64s(&mut r, &e).first().copied().unwrap_or(0);
    }
    if let Some(e) = find(258) {
        info.bits = as_u64s(&mut r, &e);
    }
    if let Some(e) = find(259) {
        info.compression = as_u64s(&mut r, &e).first().copied().unwrap_or(1);
    }
    if let Some(e) = find(277) {
        info.bands = as_u64s(&mut r, &e).first().copied().unwrap_or(1);
    }
    if let Some(e) = find(339) {
        info.sample_format = as_u64s(&mut r, &e).first().copied().unwrap_or(1);
    }
    if let Some(e) = find(284) {
        info.planar = as_u64s(&mut r, &e).first().copied().unwrap_or(1);
    }
    if let Some(e) = find(262) {
        info.photometric = as_u64s(&mut r, &e).first().copied().unwrap_or(1);
    }
    info.tiled = find(322).is_some();
    if let Some(e) = find(33550) {
        let v = as_f64s(&mut r, &e);
        if v.len() >= 3 {
            info.pixel_scale = Some([v[0], v[1], v[2]]);
        }
    }
    if let Some(e) = find(33922) {
        let v = as_f64s(&mut r, &e);
        if v.len() >= 6 {
            info.tiepoint = Some([v[0], v[1], v[2], v[3], v[4], v[5]]);
        }
        if v.len() >= 18 {
            info.gcps = v
                .chunks_exact(6)
                .map(|c| [c[0], c[1], c[2], c[3], c[4], c[5]])
                .collect();
        }
    }
    if let Some(e) = find(34264) {
        info.transform = Some(as_f64s(&mut r, &e));
    }
    if let Some(e) = find(42113) {
        let s = as_ascii(&mut r, &e);
        if !s.trim().is_empty() {
            info.nodata = Some(s.trim().to_string());
        }
    }
    let ascii_params = find(34737)
        .map(|e| as_ascii(&mut r, &e))
        .unwrap_or_default();
    if let Some(e) = find(34735) {
        let k = as_u64s(&mut r, &e);
        if k.len() >= 4 {
            let n = k[3] as usize;
            let mut proj = None;
            let mut geog = None;
            for i in 0..n {
                let b = 4 + i * 4;
                if b + 3 >= k.len() {
                    break;
                }
                let (id, loc, cnt, val) = (k[b], k[b + 1], k[b + 2], k[b + 3]);
                match (id, loc) {
                    (1024, 0) => info.model_type = Some(val as u16),
                    (3072, 0) => proj = Some(val as u32),
                    (2048, 0) => geog = Some(val as u32),
                    (1026, 34737) | (3073, 34737) | (2049, 34737) if info.citation.is_none() => {
                        let s: String = ascii_params
                            .chars()
                            .skip(val as usize)
                            .take(cnt as usize)
                            .collect();
                        let s = s.trim_end_matches('|').trim().to_string();
                        if !s.is_empty() {
                            info.citation = Some(s);
                        }
                    }
                    _ => {}
                }
            }
            let valid = |c: Option<u32>| c.filter(|&c| c != 0 && c != 32767);
            info.epsg = valid(proj).or(valid(geog));
        }
    }
    // Count remaining IFDs (overviews / masks), cheaply.
    let mut guard = 0;
    while next != 0 && guard < 32 {
        match read_ifd(&mut r, next) {
            Ok((_, n)) => {
                info.n_ifds += 1;
                next = n;
            }
            Err(_) => break,
        }
        guard += 1;
    }
    Ok(info)
}

pub fn compression_name(c: u64) -> &'static str {
    match c {
        1 => "None",
        2 => "CCITT RLE",
        3 | 4 => "CCITT fax",
        5 => "LZW",
        6 | 7 => "JPEG",
        8 | 32946 => "Deflate",
        32773 => "PackBits",
        34887 => "LERC",
        34925 => "LZMA",
        50000 => "ZSTD",
        50001 => "WebP",
        50002 => "JPEG-XL",
        _ => "Other",
    }
}

pub fn data_type_name(bits: u64, sample_format: u64) -> String {
    let kind = match sample_format {
        2 => "Int",
        3 => "Float",
        _ => "UInt",
    };
    format!("{kind}{bits}")
}

/// NoData not written in the file but implied by the product (Landsat Collection 2: 0 = fill).
pub fn implicit_nodata(path: &Path, info: &TiffInfo) -> Option<f64> {
    let name = path.file_name()?.to_string_lossy().to_uppercase();
    let landsat = ["LC0", "LE0", "LT0", "LO0", "LM0"]
        .iter()
        .any(|p| name.starts_with(p));
    (landsat && info.nodata.is_none() && info.sample_format != 3).then_some(0.0)
}
