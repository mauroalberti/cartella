//! Shapefile header (.shp/.shx) and dBase (.dbf) readers. Only headers and the
//! first rows are read, so this stays instant even on network shares.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use encoding_rs::Encoding;

use geocrs::crs::{self, CrsInfo};

#[derive(Clone, Debug)]
pub struct ShpInfo {
    pub geom_type: String,
    pub n_features: Option<u64>,
    pub bbox: Option<[f64; 4]>,
    pub zrange: Option<[f64; 2]>,
    pub crs: Option<CrsInfo>,
    pub dbf: Option<DbfInfo>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DbfField {
    pub name: String,
    pub ftype: char,
    pub len: u8,
    pub dec: u8,
}

#[derive(Clone, Debug)]
pub struct DbfInfo {
    pub n_records: u32,
    pub fields: Vec<DbfField>,
    pub rows: Vec<Vec<String>>,
    pub encoding: String,
}

pub fn shape_type_name(t: i32) -> &'static str {
    match t {
        0 => "Null",
        1 => "Point",
        3 => "Polyline",
        5 => "Polygon",
        8 => "MultiPoint",
        11 => "Point Z",
        13 => "Polyline Z",
        15 => "Polygon Z",
        18 => "MultiPoint Z",
        21 => "Point M",
        23 => "Polyline M",
        25 => "Polygon M",
        28 => "MultiPoint M",
        31 => "MultiPatch",
        _ => "Unknown",
    }
}

/// Find a sibling file with the same stem and given extension, case-insensitively.
pub fn sibling(path: &Path, ext: &str, siblings: &[PathBuf]) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_string_lossy().to_lowercase();
    let want = format!("{stem}.{ext}");
    siblings
        .iter()
        .find(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_lowercase() == want)
                .unwrap_or(false)
        })
        .cloned()
}

pub fn read_shapefile(shp: &Path, sidecars: &[PathBuf], preview_rows: usize) -> ShpInfo {
    let mut info = ShpInfo {
        geom_type: "?".into(),
        n_features: None,
        bbox: None,
        zrange: None,
        crs: None,
        dbf: None,
        warnings: Vec::new(),
    };

    match read_exact_at(shp, 0, 100) {
        Ok(h) => {
            let code = i32::from_be_bytes(h[0..4].try_into().unwrap());
            if code != 9994 {
                info.warnings.push("Not a valid .shp header".into());
            }
            let st = i32::from_le_bytes(h[32..36].try_into().unwrap());
            info.geom_type = shape_type_name(st).into();
            let f = |o: usize| f64::from_le_bytes(h[o..o + 8].try_into().unwrap());
            let bb = [f(36), f(44), f(52), f(60)];
            if bb.iter().all(|v| v.is_finite()) && !(bb == [0.0; 4]) {
                info.bbox = Some(bb);
            }
            let (zmin, zmax) = (f(68), f(76));
            if ((11..=18).contains(&st) || st == 31) && zmin.is_finite() && zmax.is_finite() {
                info.zrange = Some([zmin, zmax]);
            }
        }
        Err(e) => info.warnings.push(format!(".shp: {e}")),
    }

    if let Some(shx) = sibling(shp, "shx", sidecars) {
        if let Ok(md) = std::fs::metadata(&shx) {
            if md.len() >= 100 {
                info.n_features = Some((md.len() - 100) / 8);
            }
        }
    } else {
        info.warnings.push("Missing .shx".into());
    }

    if let Some(prj) = sibling(shp, "prj", sidecars) {
        if let Ok(s) = std::fs::read(&prj) {
            info.crs = crs::from_wkt(&String::from_utf8_lossy(&s));
        }
    } else {
        info.warnings.push("Missing .prj (no CRS)".into());
    }

    let cpg = sibling(shp, "cpg", sidecars)
        .and_then(|p| std::fs::read(p).ok())
        .map(|b| String::from_utf8_lossy(&b).trim().to_string());

    if let Some(dbf) = sibling(shp, "dbf", sidecars) {
        match read_dbf(&dbf, cpg.as_deref(), preview_rows) {
            Ok(d) => {
                if let Some(n) = info.n_features {
                    if n != d.n_records as u64 {
                        info.warnings.push(format!(
                            "Record count mismatch: .shx {n} vs .dbf {}",
                            d.n_records
                        ));
                    }
                } else {
                    info.n_features = Some(d.n_records as u64);
                }
                info.dbf = Some(d);
            }
            Err(e) => info.warnings.push(format!(".dbf: {e}")),
        }
    } else {
        info.warnings.push("Missing .dbf".into());
    }
    info
}

fn read_exact_at(p: &Path, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut f = File::open(p)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf)?;
    Ok(buf)
}

fn encoding_from_cpg(cpg: &str) -> Option<&'static Encoding> {
    let c = cpg.trim().to_ascii_lowercase();
    if c.is_empty() {
        return None;
    }
    if let Some(e) = Encoding::for_label(c.as_bytes()) {
        return Some(e);
    }
    let digits: String = c.chars().filter(|ch| ch.is_ascii_digit()).collect();
    match digits.as_str() {
        "65001" => Some(encoding_rs::UTF_8),
        d if d.starts_with("8859") && d.len() > 4 => {
            Encoding::for_label(format!("iso-8859-{}", &d[4..]).as_bytes())
        }
        d if d.len() == 4 && d.starts_with("125") => {
            Encoding::for_label(format!("windows-{d}").as_bytes())
        }
        "1250" | "1251" | "1252" | "1253" | "1254" | "1255" | "1256" | "1257" | "1258" => {
            Encoding::for_label(format!("windows-{digits}").as_bytes())
        }
        "936" => Some(encoding_rs::GBK),
        "932" => Some(encoding_rs::SHIFT_JIS),
        _ => None,
    }
}

fn encoding_from_ldid(ldid: u8) -> Option<&'static Encoding> {
    match ldid {
        0x57 | 0x03 => Some(encoding_rs::WINDOWS_1252),
        0xC8 => Some(encoding_rs::WINDOWS_1250),
        0xC9 => Some(encoding_rs::WINDOWS_1251),
        0x4D => Some(encoding_rs::GBK),
        0x13 => Some(encoding_rs::SHIFT_JIS),
        _ => None,
    }
}

pub fn read_dbf(path: &Path, cpg: Option<&str>, preview_rows: usize) -> Result<DbfInfo, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut h = [0u8; 32];
    f.read_exact(&mut h).map_err(|e| e.to_string())?;
    let n_records = u32::from_le_bytes(h[4..8].try_into().unwrap());
    let header_len = u16::from_le_bytes(h[8..10].try_into().unwrap()) as usize;
    let rec_len = u16::from_le_bytes(h[10..12].try_into().unwrap()) as usize;
    let ldid = h[29];
    if header_len < 33 || rec_len == 0 {
        return Err("invalid dBase header".into());
    }
    let mut desc = vec![0u8; header_len - 32];
    f.read_exact(&mut desc).map_err(|e| e.to_string())?;

    let mut fields = Vec::new();
    for chunk in desc.chunks(32) {
        if chunk[0] == 0x0D || chunk.len() < 32 {
            break;
        }
        let name_end = chunk[..11].iter().position(|&b| b == 0).unwrap_or(11);
        fields.push(DbfField {
            name: String::from_utf8_lossy(&chunk[..name_end])
                .trim()
                .to_string(),
            ftype: chunk[11] as char,
            len: chunk[16],
            dec: chunk[17],
        });
    }

    let n = (preview_rows as u32).min(n_records) as usize;
    let mut raw = vec![0u8; n * rec_len];
    f.seek(SeekFrom::Start(header_len as u64))
        .map_err(|e| e.to_string())?;
    let got = read_up_to(&mut f, &mut raw).map_err(|e| e.to_string())?;
    raw.truncate(got - got % rec_len);

    let (enc, enc_name) = match cpg
        .and_then(encoding_from_cpg)
        .or_else(|| encoding_from_ldid(ldid))
    {
        Some(e) => (e, e.name().to_string()),
        None => {
            // Guess: valid UTF-8 with non-ASCII bytes -> UTF-8, else Windows-1252.
            if std::str::from_utf8(&raw).is_ok() {
                (encoding_rs::UTF_8, "UTF-8 (guessed)".to_string())
            } else {
                (
                    encoding_rs::WINDOWS_1252,
                    "windows-1252 (guessed)".to_string(),
                )
            }
        }
    };

    let mut rows = Vec::new();
    for rec in raw.chunks(rec_len) {
        if rec[0] == b'*' {
            continue; // deleted
        }
        let mut off = 1;
        let mut row = Vec::with_capacity(fields.len());
        for fd in &fields {
            let end = (off + fd.len as usize).min(rec.len());
            let (s, _, _) = enc.decode(&rec[off.min(end)..end]);
            let mut v = s.trim().to_string();
            if fd.ftype == 'L' {
                v = match v.as_str() {
                    "T" | "t" | "Y" | "y" => "true".into(),
                    "F" | "f" | "N" | "n" => "false".into(),
                    _ => v,
                };
            }
            row.push(v);
            off = end;
        }
        rows.push(row);
    }
    Ok(DbfInfo {
        n_records,
        fields,
        rows,
        encoding: enc_name,
    })
}

fn read_up_to(f: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = f.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

pub fn field_type_name(c: char) -> &'static str {
    match c {
        'C' => "Text",
        'N' => "Number",
        'F' => "Float",
        'D' => "Date",
        'L' => "Logical",
        'M' => "Memo",
        'I' => "Integer",
        'O' => "Double",
        'T' | '@' => "DateTime",
        _ => "?",
    }
}

/// Stream dBase records `start..start+limit` (deleted records included only when
/// `with_deleted`), decoded to strings. Returns the field list and the encoding used.
pub fn dbf_for_each(
    path: &Path,
    cpg: Option<&str>,
    start: u64,
    limit: u64,
    with_deleted: bool,
    mut f: impl FnMut(u64, &[String]) -> bool,
) -> Result<(Vec<DbfField>, String), String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut h = [0u8; 32];
    file.read_exact(&mut h).map_err(|e| e.to_string())?;
    let n_records = u32::from_le_bytes(h[4..8].try_into().unwrap()) as u64;
    let header_len = u16::from_le_bytes(h[8..10].try_into().unwrap()) as usize;
    let rec_len = u16::from_le_bytes(h[10..12].try_into().unwrap()) as usize;
    if header_len < 33 || rec_len == 0 {
        return Err("invalid dBase header".into());
    }
    let mut desc = vec![0u8; header_len - 32];
    file.read_exact(&mut desc).map_err(|e| e.to_string())?;
    let mut fields = Vec::new();
    for chunk in desc.chunks(32) {
        if chunk[0] == 0x0D || chunk.len() < 32 {
            break;
        }
        let name_end = chunk[..11].iter().position(|&b| b == 0).unwrap_or(11);
        fields.push(DbfField {
            name: String::from_utf8_lossy(&chunk[..name_end])
                .trim()
                .to_string(),
            ftype: chunk[11] as char,
            len: chunk[16],
            dec: chunk[17],
        });
    }
    let end = n_records.min(start.saturating_add(limit));
    if start >= end {
        return Ok((fields, String::new()));
    }
    file.seek(SeekFrom::Start(header_len as u64 + start * rec_len as u64))
        .map_err(|e| e.to_string())?;
    let per = ((1 << 20) / rec_len).max(1) as u64;
    let mut enc: Option<&'static Encoding> = cpg
        .and_then(encoding_from_cpg)
        .or_else(|| encoding_from_ldid(h[29]));
    let mut buf = vec![0u8; per as usize * rec_len];
    let mut i = start;
    let mut row = Vec::with_capacity(fields.len());
    while i < end {
        let n = per.min(end - i) as usize;
        let got = read_up_to(&mut file, &mut buf[..n * rec_len]).map_err(|e| e.to_string())?;
        if got < rec_len {
            break;
        }
        let e = *enc.get_or_insert_with(|| {
            if std::str::from_utf8(&buf[..got]).is_ok() {
                encoding_rs::UTF_8
            } else {
                encoding_rs::WINDOWS_1252
            }
        });
        for rec in buf[..got - got % rec_len].chunks(rec_len) {
            let idx = i;
            i += 1;
            if rec[0] == b'*' && !with_deleted {
                continue;
            }
            row.clear();
            let mut off = 1;
            for fd in &fields {
                let stop = (off + fd.len as usize).min(rec.len());
                let (s, _, _) = e.decode(&rec[off.min(stop)..stop]);
                let mut v = s.trim().to_string();
                if fd.ftype == 'L' {
                    v = match v.as_str() {
                        "T" | "t" | "Y" | "y" => "true".into(),
                        "F" | "f" | "N" | "n" => "false".into(),
                        _ => v,
                    };
                }
                row.push(v);
                off = stop;
            }
            if !f(idx, &row) {
                return Ok((fields, e.name().to_string()));
            }
        }
        if got < n * rec_len {
            break;
        }
    }
    Ok((
        fields,
        enc.map(|e| e.name().to_string()).unwrap_or_default(),
    ))
}
