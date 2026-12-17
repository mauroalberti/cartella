//! Path handling: normalization of pasted paths, mapped drive -> UNC conversion,
//! clipboard formats, drive listing, natural sort and simple glob matching.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// Clean up a path typed or pasted by the user.
/// Handles quotes, `file://` URLs, forward slashes and Windows verbatim prefixes.
pub fn normalize_input(raw: &str) -> String {
    let mut s = raw
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .trim()
        .to_string();

    // Python raw string: r"..."
    if (s.starts_with("r\"") || s.starts_with("r'")) && s.len() > 2 {
        s = s[2..].trim_end_matches(['"', '\'']).to_string();
    }

    // file:// URLs
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("file:") {
        let rest = &s[5..];
        let rest = rest.trim_start_matches('/');
        let decoded = percent_decode(rest);
        // file:///C:/x -> C:/x ; file://server/share/x -> //server/share/x
        s = if decoded.len() >= 2 && decoded.as_bytes()[1] == b':' {
            decoded
        } else if cfg!(windows) {
            format!("//{decoded}")
        } else {
            format!("/{decoded}")
        };
    }

    if cfg!(windows) {
        s = s.replace('/', "\\");
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            s = format!(r"\\{rest}");
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            s = rest.to_string();
        }
        // "C:" alone -> "C:\"
        if s.len() == 2 && s.as_bytes()[1] == b':' {
            s.push('\\');
        }
        // Remove trailing backslash except for roots like C:\ and \\server\share
        while s.len() > 3 && s.ends_with('\\') && !s.ends_with(":\\") {
            s.pop();
        }
    } else {
        while s.len() > 1 && s.ends_with('/') {
            s.pop();
        }
    }
    s
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// If `path` starts with a mapped network drive letter (e.g. `Z:\data`),
/// return the equivalent UNC path (`\\server\share\data`).
#[cfg(windows)]
pub fn mapped_drive_to_unc(path: &str) -> Option<String> {
    use windows_sys::Win32::NetworkManagement::WNet::WNetGetConnectionW;
    let b = path.as_bytes();
    if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return None;
    }
    let drive: Vec<u16> = format!("{}:", (b[0] as char).to_ascii_uppercase())
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut buf = vec![0u16; 1024];
    let mut len: u32 = buf.len() as u32;
    // SAFETY: drive is NUL-terminated, buf has `len` u16 slots.
    let rc = unsafe { WNetGetConnectionW(drive.as_ptr(), buf.as_mut_ptr(), &mut len) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let remote = String::from_utf16_lossy(&buf[..end]);
    if !remote.starts_with(r"\\") {
        return None;
    }
    let rest = path[2..].trim_start_matches(['\\', '/']);
    let mut out = remote.trim_end_matches('\\').to_string();
    if !rest.is_empty() {
        out.push('\\');
        out.push_str(&rest.replace('/', "\\"));
    }
    Some(out)
}

#[cfg(not(windows))]
pub fn mapped_drive_to_unc(_path: &str) -> Option<String> {
    None
}

/// Apply UNC preference to a normalized path string.
pub fn resolve(input: &str, prefer_unc: bool) -> PathBuf {
    let s = normalize_input(input);
    if prefer_unc {
        if let Some(unc) = mapped_drive_to_unc(&s) {
            return PathBuf::from(unc);
        }
    }
    PathBuf::from(s)
}

pub fn display(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyFormat {
    Native,
    ForwardSlash,
    PythonRaw,
    Quoted,
    NameOnly,
}

impl CopyFormat {
    pub fn label(self) -> &'static str {
        match self {
            CopyFormat::Native => "Copy path",
            CopyFormat::ForwardSlash => "Copy path with /",
            CopyFormat::PythonRaw => "Copy as Python r\"…\"",
            CopyFormat::Quoted => "Copy path in \"quotes\"",
            CopyFormat::NameOnly => "Copy name",
        }
    }
}

pub fn format_path(p: &Path, fmt: CopyFormat) -> String {
    let s = display(p);
    match fmt {
        CopyFormat::Native => s,
        CopyFormat::ForwardSlash => s.replace('\\', "/"),
        CopyFormat::PythonRaw => format!("r\"{s}\""),
        CopyFormat::Quoted => format!("\"{s}\""),
        CopyFormat::NameOnly => p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or(s),
    }
}

pub fn join_lines(lines: &[String]) -> String {
    if cfg!(windows) {
        lines.join("\r\n")
    } else {
        lines.join("\n")
    }
}

#[derive(Clone, Debug)]
pub struct DriveInfo {
    pub label: String,
    pub path: PathBuf,
    pub unc: Option<String>,
}

#[cfg(windows)]
pub fn list_drives() -> Vec<DriveInfo> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    const DRIVE_REMOTE: u32 = 4;
    let mut out = Vec::new();
    // SAFETY: plain Win32 call without arguments.
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let wroot: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: wroot is NUL-terminated.
        let t = unsafe { GetDriveTypeW(wroot.as_ptr()) };
        let unc = if t == DRIVE_REMOTE {
            mapped_drive_to_unc(&root)
        } else {
            None
        };
        out.push(DriveInfo {
            label: format!("{letter}:"),
            path: PathBuf::from(root),
            unc,
        });
    }
    out
}

#[cfg(not(windows))]
pub fn list_drives() -> Vec<DriveInfo> {
    let mut v = vec![DriveInfo {
        label: "/".into(),
        path: PathBuf::from("/"),
        unc: None,
    }];
    if let Some(h) = std::env::var_os("HOME") {
        v.push(DriveInfo {
            label: "Home".into(),
            path: PathBuf::from(h),
            unc: None,
        });
    }
    for m in external_mounts() {
        if !v.iter().any(|d| d.path == m.path) {
            v.push(m);
        }
    }
    v
}

/// Undo the octal escapes of /proc/mounts (`\040` = space).
#[cfg(not(windows))]
fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 4 <= b.len() {
            if let Ok(v) =
                u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 4]).unwrap_or(""), 8)
            {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Mount points worth showing (external disks, network shares), from /proc/mounts text.
#[cfg(not(windows))]
fn parse_mounts(m: &str) -> Vec<DriveInfo> {
    const NET: &[&str] = &[
        "cifs",
        "smb3",
        "smbfs",
        "nfs",
        "nfs4",
        "fuse.sshfs",
        "9p",
        "davfs",
    ];
    const DISK: &[&str] = &[
        "vfat", "exfat", "ntfs", "ntfs3", "fuseblk", "ext2", "ext3", "ext4", "xfs", "btrfs",
        "hfsplus", "apfs", "udf", "iso9660", "f2fs",
    ];
    let mut out: Vec<DriveInfo> = Vec::new();
    for line in m.lines() {
        let mut f = line.split_whitespace();
        let (Some(dev), Some(mp), Some(fs)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        let mp = unescape_mount(mp);
        let user_place = mp.starts_with("/media/")
            || mp.starts_with("/run/media/")
            || (mp.starts_with("/mnt/") && !mp.starts_with("/mnt/wsl"));
        let net = NET.contains(&fs);
        let disk = DISK.contains(&fs) && dev.starts_with("/dev/") && !dev.starts_with("/dev/loop");
        if !(net || (disk && user_place)) || mp == "/" || mp.starts_with("/boot") {
            continue;
        }
        let name = Path::new(&mp)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| mp.clone());
        let label = if net {
            format!("{name}  ({dev})")
        } else {
            name
        };
        let path = PathBuf::from(&mp);
        if !out.iter().any(|d| d.path == path) {
            out.push(DriveInfo {
                label,
                path,
                unc: None,
            });
        }
    }
    out
}

/// Removable disks, USB / external drives and network shares mounted on this machine.
#[cfg(not(windows))]
pub fn external_mounts() -> Vec<DriveInfo> {
    let mut out: Vec<DriveInfo> = Vec::new();
    let mut add = |label: String, path: PathBuf| {
        if !out.iter().any(|d| d.path == path) {
            out.push(DriveInfo {
                label,
                path,
                unc: None,
            });
        }
    };
    if let Ok(m) = std::fs::read_to_string("/proc/mounts") {
        for d in parse_mounts(&m) {
            add(d.label, d.path);
        }
    }
    // GNOME / GVfs mounts (e.g. SMB shares opened in the file manager)
    if let Some(uid) = std::fs::metadata("/proc/self").ok().map(|m| {
        use std::os::unix::fs::MetadataExt;
        m.uid()
    }) {
        if let Ok(rd) = std::fs::read_dir(format!("/run/user/{uid}/gvfs")) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                add(n, e.path());
            }
        }
    }
    // macOS volumes
    if let Ok(rd) = std::fs::read_dir("/Volumes") {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            add(n, e.path());
        }
    }
    out
}

#[cfg(all(test, not(windows)))]
mod mount_tests {
    #[test]
    fn unescape() {
        assert_eq!(
            super::unescape_mount("/media/u/My\\040Disk"),
            "/media/u/My Disk"
        );
    }

    #[test]
    fn mounts() {
        let m = "/dev/sda1 / ext4 rw 0 0\n/dev/sdb1 /media/mauro/HD\\040Esterno exfat rw 0 0\n\
                 //srv/dati /mnt/dati cifs rw 0 0\n/dev/loop3 /snap/core/1 squashfs ro 0 0\n";
        let d = super::parse_mounts(m);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].label, "HD Esterno");
        assert!(d[1].label.starts_with("dati"));
    }
}

/// Natural, case-insensitive comparison ("file2" < "file10").
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) => {
                if ca.is_ascii_digit() && cb.is_ascii_digit() {
                    let mut na = String::new();
                    while let Some(c) = ai.peek().copied().filter(|c| c.is_ascii_digit()) {
                        na.push(c);
                        ai.next();
                    }
                    let mut nb = String::new();
                    while let Some(c) = bi.peek().copied().filter(|c| c.is_ascii_digit()) {
                        nb.push(c);
                        bi.next();
                    }
                    let ta = na.trim_start_matches('0');
                    let tb = nb.trim_start_matches('0');
                    let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                    if o != Ordering::Equal {
                        return o;
                    }
                } else {
                    let la = ca.to_lowercase().next().unwrap_or(ca);
                    let lb = cb.to_lowercase().next().unwrap_or(cb);
                    if la != lb {
                        return la.cmp(&lb);
                    }
                    ai.next();
                    bi.next();
                }
            }
        }
    }
}

/// Filter matching: plain text = case-insensitive substring; with `*` or `?` = glob.
/// Several patterns can be separated by spaces or `;` (any match wins).
pub fn filter_match(name_lower: &str, filter: &str) -> bool {
    let f = filter.trim().to_lowercase();
    if f.is_empty() {
        return true;
    }
    f.split([';', ' ']).filter(|p| !p.is_empty()).any(|p| {
        if p.contains('*') || p.contains('?') {
            glob(p.as_bytes(), name_lower.as_bytes())
        } else {
            name_lower.contains(p)
        }
    })
}

fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn human_size(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else if v < 10.0 {
        format!("{v:.1} {}", U[i])
    } else {
        format!("{v:.0} {}", U[i])
    }
}

pub fn fmt_time(t: Option<std::time::SystemTime>) -> String {
    match t {
        Some(t) => {
            let dt: chrono::DateTime<chrono::Local> = t.into();
            dt.format("%Y-%m-%d %H:%M").to_string()
        }
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("A", "b"), Ordering::Less);
        assert_eq!(natural_cmp("Line_007", "line_10"), Ordering::Less);
    }

    #[test]
    fn globbing() {
        assert!(filter_match("wells_2024.shp", "*.shp"));
        assert!(filter_match("wells_2024.shp", "WELLS"));
        assert!(!filter_match("wells_2024.shp", "*.tif"));
        assert!(filter_match("a.tif", "*.shp;*.tif"));
        assert!(filter_match("line_12.sgy", "line_1?.sgy"));
    }

    #[test]
    fn normalize() {
        assert_eq!(
            normalize_input("  \"/data/x/\"  "),
            if cfg!(windows) {
                "\\data\\x"
            } else {
                "/data/x"
            }
        );
        assert_eq!(
            normalize_input("r\"/a/b\""),
            if cfg!(windows) { "\\a\\b" } else { "/a/b" }
        );
        assert_eq!(percent_decode("a%20b"), "a b");
    }
}
