//! SEG-Y reader: textual header (EBCDIC or ASCII), binary header and the first /
//! last trace headers. Reads about 4 KB regardless of file size.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct SegyInfo {
    pub text_header: String,
    pub ebcdic: bool,
    pub little_endian: bool,
    pub sample_interval_us: u16,
    pub samples_per_trace: u16,
    pub format_code: u16,
    pub revision: String,
    pub ext_headers: i16,
    pub n_traces: Option<u64>,
    pub first: Option<TraceHdr>,
    pub last: Option<TraceHdr>,
}

#[derive(Clone, Debug)]
pub struct TraceHdr {
    pub inline: i32,
    pub xline: i32,
    pub cdp_x: f64,
    pub cdp_y: f64,
}

pub fn format_name(code: u16) -> &'static str {
    match code {
        1 => "4-byte IBM float",
        2 => "4-byte int",
        3 => "2-byte int",
        4 => "4-byte fixed point w/ gain",
        5 => "4-byte IEEE float",
        6 => "8-byte IEEE float",
        7 => "3-byte int",
        8 => "1-byte int",
        9 => "8-byte int",
        10 => "4-byte uint",
        11 => "2-byte uint",
        12 => "8-byte uint",
        15 => "3-byte uint",
        16 => "1-byte uint",
        _ => "unknown",
    }
}

fn bytes_per_sample(code: u16) -> Option<u64> {
    Some(match code {
        1 | 2 | 4 | 5 | 10 => 4,
        3 | 11 => 2,
        6 | 9 | 12 => 8,
        7 | 15 => 3,
        8 | 16 => 1,
        _ => return None,
    })
}

/// IBM code page 037 -> ASCII for the printable range (others become spaces).
pub fn ebcdic_to_char(b: u8) -> char {
    match b {
        0x40 => ' ',
        0x4A => '¢',
        0x4B => '.',
        0x4C => '<',
        0x4D => '(',
        0x4E => '+',
        0x4F => '|',
        0x50 => '&',
        0x5A => '!',
        0x5B => '$',
        0x5C => '*',
        0x5D => ')',
        0x5E => ';',
        0x5F => '¬',
        0x60 => '-',
        0x61 => '/',
        0x6A => '¦',
        0x6B => ',',
        0x6C => '%',
        0x6D => '_',
        0x6E => '>',
        0x6F => '?',
        0x79 => '`',
        0x7A => ':',
        0x7B => '#',
        0x7C => '@',
        0x7D => '\'',
        0x7E => '=',
        0x7F => '"',
        0x81..=0x89 => (b'a' + (b - 0x81)) as char,
        0x91..=0x99 => (b'j' + (b - 0x91)) as char,
        0xA1 => '~',
        0xA2..=0xA9 => (b's' + (b - 0xA2)) as char,
        0xB0 => '^',
        0xBA => '[',
        0xBB => ']',
        0xC0 => '{',
        0xC1..=0xC9 => (b'A' + (b - 0xC1)) as char,
        0xD0 => '}',
        0xD1..=0xD9 => (b'J' + (b - 0xD1)) as char,
        0xE0 => '\\',
        0xE2..=0xE9 => (b'S' + (b - 0xE2)) as char,
        0xF0..=0xF9 => (b'0' + (b - 0xF0)) as char,
        _ => ' ',
    }
}

fn looks_ebcdic(b: &[u8]) -> bool {
    // EBCDIC text has most bytes >= 0x40 with letters/digits >= 0x81; ASCII text is < 0x80.
    let high = b.iter().filter(|&&c| c >= 0x80).count();
    let ascii_print = b.iter().filter(|&&c| (0x20..0x7F).contains(&c)).count();
    b.first() == Some(&0xC3) || high > ascii_print / 2
}

pub fn read(path: &Path) -> Result<SegyInfo, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let size = f.metadata().map_err(|e| e.to_string())?.len();
    if size < 3600 {
        return Err("file too small for SEG-Y".into());
    }
    let mut h = vec![0u8; 3600];
    f.read_exact(&mut h).map_err(|e| e.to_string())?;
    let txt = &h[..3200];
    let ebcdic = looks_ebcdic(txt);
    let mut text = String::with_capacity(3300);
    for line in txt.chunks(80) {
        let s: String = if ebcdic {
            line.iter().map(|&b| ebcdic_to_char(b)).collect()
        } else {
            line.iter()
                .map(|&b| {
                    if (0x20..0x7F).contains(&b) {
                        b as char
                    } else {
                        ' '
                    }
                })
                .collect()
        };
        text.push_str(s.trim_end());
        text.push('\n');
    }

    let bin = &h[3200..3600];
    let be16 = |o: usize| u16::from_be_bytes([bin[o], bin[o + 1]]);
    let le16 = |o: usize| u16::from_le_bytes([bin[o], bin[o + 1]]);
    let valid = |c: u16| bytes_per_sample(c).is_some();
    let little_endian = !valid(be16(24)) && valid(le16(24));
    let g16 = |o: usize| if little_endian { le16(o) } else { be16(o) };

    let sample_interval_us = g16(16);
    let samples_per_trace = g16(20);
    let format_code = g16(24);
    let revision = format!(
        "{}.{}",
        bin[300 + if little_endian { 1 } else { 0 }],
        bin[301 - if little_endian { 1 } else { 0 }]
    );
    let ext_headers = g16(304) as i16;

    let mut info = SegyInfo {
        text_header: text,
        ebcdic,
        little_endian,
        sample_interval_us,
        samples_per_trace,
        format_code,
        revision,
        ext_headers,
        n_traces: None,
        first: None,
        last: None,
    };

    if let Some(bps) = bytes_per_sample(format_code) {
        let data_start = 3600 + 3200 * (ext_headers.max(0) as u64);
        let trace_len = 240 + samples_per_trace as u64 * bps;
        if samples_per_trace > 0 && size > data_start {
            let n = (size - data_start) / trace_len;
            info.n_traces = Some(n);
            let read_hdr = |f: &mut File, off: u64| -> Option<TraceHdr> {
                f.seek(SeekFrom::Start(off)).ok()?;
                let mut t = [0u8; 240];
                f.read_exact(&mut t).ok()?;
                let i32_ = |o: usize| {
                    let a: [u8; 4] = t[o..o + 4].try_into().unwrap();
                    if little_endian {
                        i32::from_le_bytes(a)
                    } else {
                        i32::from_be_bytes(a)
                    }
                };
                let i16_ = |o: usize| {
                    let a = [t[o], t[o + 1]];
                    if little_endian {
                        i16::from_le_bytes(a)
                    } else {
                        i16::from_be_bytes(a)
                    }
                };
                let scal = i16_(70) as f64;
                let k = if scal > 0.0 {
                    scal
                } else if scal < 0.0 {
                    1.0 / -scal
                } else {
                    1.0
                };
                Some(TraceHdr {
                    inline: i32_(188),
                    xline: i32_(192),
                    cdp_x: i32_(180) as f64 * k,
                    cdp_y: i32_(184) as f64 * k,
                })
            };
            if n > 0 {
                info.first = read_hdr(&mut f, data_start);
                info.last = read_hdr(&mut f, data_start + (n - 1) * trace_len);
            }
        }
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ebcdic() {
        let s: String = [0xC3u8, 0xF0, 0xF1, 0x40, 0xC3, 0xD3, 0xC9, 0xC5, 0xD5, 0xE3]
            .iter()
            .map(|&b| ebcdic_to_char(b))
            .collect();
        assert_eq!(s, "C01 CLIENT");
    }
}
