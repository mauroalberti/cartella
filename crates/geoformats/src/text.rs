//! Text preview with encoding detection and delimiter sniffing.

use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const PREVIEW_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delim {
    Char(char),
    Whitespace,
}

impl Delim {
    pub fn label(self) -> String {
        match self {
            Delim::Char('\t') => "Tab".into(),
            Delim::Char(';') => "Semicolon ;".into(),
            Delim::Char(',') => "Comma ,".into(),
            Delim::Char('|') => "Pipe |".into(),
            Delim::Char(c) => format!("'{c}'"),
            Delim::Whitespace => "Whitespace".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct TextInfo {
    pub encoding: String,
    pub text: String,
    pub truncated: bool,
    pub lines_shown: usize,
    pub delim: Option<Delim>,
    pub table: Option<Vec<Vec<String>>>,
    /// Coordinate columns recognised from the header (x/y[/z], lon/lat, easting/northing…)
    pub coords: Option<CoordCols>,
}

#[derive(Clone, Debug)]
pub struct CoordCols {
    pub x: usize,
    pub y: usize,
    pub z: Option<usize>,
    pub names: (String, String, Option<String>),
    /// Columns named lon/lat (geographic coordinates)
    pub lonlat: bool,
}

/// Normalize a header name: lowercase, no quotes, units in brackets / after a space removed.
fn norm_name(s: &str) -> String {
    let s = s.trim().trim_matches('"').trim_matches('\'').to_lowercase();
    let s = s
        .split(['(', '[', '{'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    s.replace([' ', '-', '.'], "_")
        .trim_matches('_')
        .to_string()
}

const LON: &[&str] = &[
    "lon",
    "long",
    "longitude",
    "lng",
    "longitudine",
    "x_lon",
    "lon_dd",
    "longitude_dd",
    "decimallongitude",
    "lon_wgs84",
];
const LAT: &[&str] = &[
    "lat",
    "latitude",
    "latitudine",
    "y_lat",
    "lat_dd",
    "latitude_dd",
    "decimallatitude",
    "lat_wgs84",
];
const XS: &[&str] = &[
    "x", "easting", "east", "est", "e", "x_coord", "coord_x", "xcoord", "x_utm", "utm_x", "utm_e",
    "utm_east", "point_x", "x_m", "xm", "x_proj", "x_gb", "x_wgs84",
];
const YS: &[&str] = &[
    "y",
    "northing",
    "north",
    "nord",
    "n",
    "y_coord",
    "coord_y",
    "ycoord",
    "y_utm",
    "utm_y",
    "utm_n",
    "utm_north",
    "point_y",
    "y_m",
    "ym",
    "y_proj",
    "y_gb",
    "y_wgs84",
];
const ZS: &[&str] = &[
    "z",
    "elev",
    "elevation",
    "quota",
    "height",
    "altitude",
    "alt",
    "h",
    "depth",
    "prof",
    "profondita",
    "z_m",
    "zm",
    "z_coord",
    "coord_z",
    "zcoord",
    "point_z",
    "dem",
    "dtm",
    "elev_m",
    "quota_m",
    "q",
];

pub fn parse_num(s: &str) -> Option<f64> {
    let t = s.trim().trim_matches('"');
    let v: f64 = match t.parse() {
        Ok(v) => v,
        Err(_) if t.contains(',') && !t.contains('.') => t.replace(',', ".").parse().ok()?,
        Err(_) => return None,
    };
    v.is_finite().then_some(v)
}

/// Find coordinate columns in a parsed table whose first row is a header.
pub fn detect_coords(rows: &[Vec<String>]) -> Option<CoordCols> {
    let header = rows.first()?;
    if header.iter().any(|h| parse_num(h).is_some()) {
        return None;
    }
    let names: Vec<String> = header.iter().map(|h| norm_name(h)).collect();
    let find = |set: &[&str]| names.iter().position(|n| set.contains(&n.as_str()));
    let (x, y, lonlat) = match (find(LON), find(LAT)) {
        (Some(a), Some(b)) => (a, b, true),
        _ => (find(XS)?, find(YS)?, false),
    };
    if x == y {
        return None;
    }
    let z = find(ZS).filter(|&z| z != x && z != y);
    let data = &rows[1..];
    if data.is_empty() {
        return None;
    }
    let numeric = |c: usize| {
        data.iter()
            .filter(|r| r.get(c).and_then(|v| parse_num(v)).is_some())
            .count()
            * 10
            >= data.len() * 8
    };
    if !numeric(x) || !numeric(y) {
        return None;
    }
    let z = z.filter(|&z| numeric(z));
    if lonlat {
        let ok = data.iter().take(200).all(|r| {
            match (
                r.get(x).and_then(|v| parse_num(v)),
                r.get(y).and_then(|v| parse_num(v)),
            ) {
                (Some(a), Some(b)) => a.abs() <= 360.0 && b.abs() <= 90.0,
                _ => true,
            }
        });
        if !ok {
            return None;
        }
    }
    Some(CoordCols {
        x,
        y,
        z,
        names: (
            header[x].clone(),
            header[y].clone(),
            z.map(|z| header[z].clone()),
        ),
        lonlat,
    })
}

/// Stream the whole file and collect the coordinate columns (z = 0 when absent).
pub fn read_coord_points(
    path: &Path,
    d: Delim,
    c: &CoordCols,
    max_points: usize,
) -> Result<crate::points::Points, String> {
    use std::io::BufRead;
    let f = File::open(path).map_err(|e| e.to_string())?;
    let r = std::io::BufReader::with_capacity(1 << 20, f.take(400 * 1024 * 1024));
    let mut out = crate::points::Points {
        pts: Vec::new(),
        skipped: 0,
        truncated: false,
        header: Some(match &c.names.2 {
            Some(z) => format!("{} {} {}", c.names.0, c.names.1, z),
            None => format!("{} {}", c.names.0, c.names.1),
        }),
        offsets: Vec::new(),
    };
    let mut first = true;
    let mut pos = 0u64;
    for line in r.split(b'\n') {
        let line = line.map_err(|e| e.to_string())?;
        let at = pos;
        pos += line.len() as u64 + 1;
        let l = String::from_utf8_lossy(&line);
        let l = l.trim_end_matches('\r');
        if l.trim().is_empty() || l.trim_start().starts_with('#') {
            continue;
        }
        if first {
            first = false;
            continue; // header
        }
        let f: Vec<String> = match d {
            Delim::Char(ch) => split_quoted(l, ch),
            Delim::Whitespace => l.split_whitespace().map(|s| s.to_string()).collect(),
        };
        let g = |i: usize| f.get(i).and_then(|v| parse_num(v));
        match (g(c.x), g(c.y)) {
            (Some(x), Some(y)) => {
                let z = c.z.and_then(g).unwrap_or(0.0);
                out.pts.push([x, y, z]);
                out.offsets.push(at);
                if out.pts.len() >= max_points {
                    out.truncated = true;
                    break;
                }
            }
            _ => out.skipped += 1,
        }
    }
    Ok(out)
}

/// Read the start of a file. Returns (bytes, file_was_truncated).
pub fn head(path: &Path, n: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let f = File::open(path)?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut buf = Vec::with_capacity(n.min(len as usize));
    f.take(n as u64).read_to_end(&mut buf)?;
    let truncated = (len as usize) > buf.len();
    Ok((buf, truncated))
}

/// Heuristic: is this byte buffer text?
pub fn is_text(b: &[u8]) -> bool {
    if b.starts_with(&[0xFF, 0xFE])
        || b.starts_with(&[0xFE, 0xFF])
        || b.starts_with(&[0xEF, 0xBB, 0xBF])
    {
        return true;
    }
    let sample = &b[..b.len().min(8192)];
    if sample.is_empty() {
        return true;
    }
    if sample.contains(&0) {
        return false;
    }
    let ctrl = sample
        .iter()
        .filter(|&&c| c < 0x20 && c != b'\n' && c != b'\r' && c != b'\t' && c != 0x0C && c != 0x1A)
        .count();
    ctrl * 100 < sample.len()
}

pub fn decode(bytes: &[u8]) -> (String, String) {
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let (s, _) = enc.decode_without_bom_handling(&bytes[bom_len..]);
        return (s.into_owned(), format!("{} (BOM)", enc.name()));
    }
    let mut det = chardetng::EncodingDetector::new();
    det.feed(bytes, true);
    let enc = det.guess(None, true);
    let (s, _) = enc.decode_without_bom_handling(bytes);
    let name = if enc == encoding_rs::UTF_8 && bytes.is_ascii() {
        "ASCII".to_string()
    } else {
        enc.name().to_string()
    };
    (s.into_owned(), name)
}

pub fn read(path: &Path) -> Result<TextInfo, String> {
    let (bytes, truncated) = head(path, PREVIEW_BYTES).map_err(|e| e.to_string())?;
    let (mut text, encoding) = decode(&bytes);
    if truncated {
        // drop the last partial line
        if let Some(p) = text.rfind('\n') {
            text.truncate(p + 1);
        }
    }
    let lines_shown = text.lines().count();
    let delim = sniff_delim(&text);
    let table = delim.map(|d| parse_table(&text, d, 500));
    let coords = table.as_deref().and_then(detect_coords);
    Ok(TextInfo {
        coords,
        encoding,
        text,
        truncated,
        lines_shown,
        delim,
        table,
    })
}

fn data_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(|l| l.trim_end_matches('\r')).filter(|l| {
        !l.trim().is_empty() && !l.trim_start().starts_with('#') && !l.trim_start().starts_with('~')
    })
}

pub fn sniff_delim(text: &str) -> Option<Delim> {
    let lines: Vec<&str> = data_lines(text).take(40).collect();
    if lines.len() < 2 {
        return None;
    }
    let mut best: Option<(Delim, usize)> = None;
    for d in ['\t', ';', ',', '|'] {
        let counts: Vec<usize> = lines.iter().map(|l| split_quoted(l, d).len()).collect();
        if let Some(cols) = consistent(&counts) {
            if cols >= 2 && best.map(|(_, c)| cols > c).unwrap_or(true) {
                best = Some((Delim::Char(d), cols));
            }
        }
    }
    if best.is_some() {
        return best.map(|b| b.0);
    }
    let counts: Vec<usize> = lines.iter().map(|l| l.split_whitespace().count()).collect();
    match consistent(&counts) {
        Some(c) if c >= 2 => Some(Delim::Whitespace),
        _ => None,
    }
}

/// The most common count if at least 80% of lines share it (header may differ).
fn consistent(counts: &[usize]) -> Option<usize> {
    let mut freq = std::collections::HashMap::new();
    for &c in counts {
        *freq.entry(c).or_insert(0usize) += 1;
    }
    let (&mode, &n) = freq.iter().max_by_key(|(c, n)| (**n, **c))?;
    if n * 10 >= counts.len() * 8 {
        Some(mode)
    } else {
        None
    }
}

pub fn split_quoted(line: &str, d: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut inq = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            if inq && chars.peek() == Some(&'"') {
                cur.push('"');
                chars.next();
            } else {
                inq = !inq;
            }
        } else if c == d && !inq {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

pub fn parse_table(text: &str, d: Delim, max_rows: usize) -> Vec<Vec<String>> {
    text.lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .take(max_rows)
        .map(|l| match d {
            Delim::Char(c) => split_quoted(l, c)
                .into_iter()
                .map(|s| s.trim().to_string())
                .collect(),
            Delim::Whitespace => l.split_whitespace().map(|s| s.to_string()).collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delims() {
        assert_eq!(sniff_delim("a;b;c\n1;2;3\n4;5;6\n"), Some(Delim::Char(';')));
        assert_eq!(
            sniff_delim("x,y,\"z,1\"\n1,2,3\n4,5,6\n"),
            Some(Delim::Char(','))
        );
        assert_eq!(
            sniff_delim("# comment\n 1.0  2.0  3.0\n 4.0 5.0 6.0\n"),
            Some(Delim::Whitespace)
        );
        assert_eq!(sniff_delim("hello world, how are you\nfine thanks\n"), None);
    }

    #[test]
    fn latin1() {
        let (s, enc) = decode(b"Citt\xe0 di Potenza; profondit\xe0 1200 m\n");
        assert!(s.contains("Città"), "{s} / {enc}");
    }
}

#[cfg(test)]
mod coord_tests {
    use super::*;

    #[test]
    fn coord_columns() {
        let t = "id;Est (m);Nord (m);Quota\nP1;1,5;2,5;3\nP2;4;5;6\n";
        let c = detect_coords(&parse_table(t, Delim::Char(';'), 10)).unwrap();
        assert_eq!((c.x, c.y, c.z, c.lonlat), (1, 2, Some(3), false));
        let t = "name,lat,lon\na,45.1,7.6\nb,44.2,8.1\n";
        let c = detect_coords(&parse_table(t, Delim::Char(','), 10)).unwrap();
        assert_eq!((c.x, c.y, c.z, c.lonlat), (2, 1, None, true));
        let t = "a,b,c\n1,2,3\n4,5,6\n";
        assert!(detect_coords(&parse_table(t, Delim::Char(','), 10)).is_none());
    }
}
