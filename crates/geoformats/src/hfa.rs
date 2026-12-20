//! ERDAS Imagine (.img, "HFA") rasters, read without GDAL.
//!
//! An .img file is a tree of typed nodes. Every node type is described in a
//! dictionary stored in the file itself, so the records are decoded by reading
//! that dictionary rather than by assuming fixed layouts. What is read: the
//! layers (one per band) with size, pixel type, block size and compression;
//! the NoData value; the map information (pixel size and position); the
//! coordinate system, as the ESRI WKT that ERDAS and GDAL store in
//! `ProjectionX`, or else from the projection parameters; the stored
//! statistics. Pixels are read block by block, uncompressed or run-length
//! compressed. External raster files (.ige, for images over 2 GB) are reported
//! but not read.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

// ------------------------------------------------------------ public types

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelType {
    U1,
    U2,
    U4,
    U8,
    S8,
    U16,
    S16,
    U32,
    S32,
    F32,
    F64,
    C64,
    C128,
}

impl PixelType {
    fn from_index(i: u16) -> Option<PixelType> {
        use PixelType::*;
        [U1, U2, U4, U8, S8, U16, S16, U32, S32, F32, F64, C64, C128]
            .get(i as usize)
            .copied()
    }
    /// Size in bits of one pixel.
    pub fn bits(self) -> usize {
        use PixelType::*;
        match self {
            U1 => 1,
            U2 => 2,
            U4 => 4,
            U8 | S8 => 8,
            U16 | S16 => 16,
            U32 | S32 | F32 => 32,
            F64 | C64 => 64,
            C128 => 128,
        }
    }
    pub fn name(self) -> &'static str {
        use PixelType::*;
        match self {
            U1 => "UInt1",
            U2 => "UInt2",
            U4 => "UInt4",
            U8 => "Byte",
            S8 => "Int8",
            U16 => "UInt16",
            S16 => "Int16",
            U32 => "UInt32",
            S32 => "Int32",
            F32 => "Float32",
            F64 => "Float64",
            C64 => "Complex64",
            C128 => "Complex128",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Band {
    pub name: String,
    pub width: usize,
    pub height: usize,
    pub pixel_type: PixelType,
    pub block_w: usize,
    pub block_h: usize,
    pub nodata: Option<f64>,
    /// minimum, maximum, mean, standard deviation, as stored in the file
    pub stats: Option<[f64; 4]>,
    pub compressed: bool,
    /// pixels kept in an external .ige file (not read here)
    pub external: bool,
    pub layer_type: String,
    blocks: Vec<BlockInfo>,
}

#[derive(Clone, Debug)]
struct BlockInfo {
    offset: u64,
    size: u32,
    valid: bool,
    compressed: bool,
}

#[derive(Clone, Debug)]
pub struct MapInfo {
    pub projection: String,
    /// centre of the upper-left pixel
    pub upper_left_center: [f64; 2],
    pub lower_right_center: [f64; 2],
    pub pixel_size: [f64; 2],
    pub units: String,
}

#[derive(Clone, Debug)]
pub struct ProParameters {
    pub name: String,
    pub number: i32,
    pub zone: i32,
    pub params: Vec<f64>,
    pub spheroid: Option<String>,
    pub datum: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ImgInfo {
    pub bands: Vec<Band>,
    pub map: Option<MapInfo>,
    /// ESRI WKT of the coordinate system, when the file carries one
    pub wkt: Option<String>,
    pub projection: Option<ProParameters>,
    /// EPSG code worked out from the projection parameters (UTM, Gauss-Boaga, lat/lon)
    pub epsg_hint: Option<u32>,
    pub dictionary_version: i32,
}

impl ImgInfo {
    pub fn width(&self) -> usize {
        self.bands.first().map(|b| b.width).unwrap_or(0)
    }
    pub fn height(&self) -> usize {
        self.bands.first().map(|b| b.height).unwrap_or(0)
    }
    /// GDAL-style geotransform from the map information.
    pub fn transform(&self) -> Option<[f64; 6]> {
        let m = self.map.as_ref()?;
        let (pw, ph) = (m.pixel_size[0], m.pixel_size[1]);
        if !(pw.is_finite() && ph.is_finite()) || pw == 0.0 || ph == 0.0 {
            return None;
        }
        Some([
            m.upper_left_center[0] - pw / 2.0,
            pw,
            0.0,
            m.upper_left_center[1] + ph / 2.0,
            0.0,
            -ph,
        ])
    }
    /// xmin, ymin, xmax, ymax
    pub fn bbox(&self) -> Option<[f64; 4]> {
        let t = self.transform()?;
        let (w, h) = (self.width() as f64, self.height() as f64);
        Some([t[0], t[3] + h * t[5], t[0] + w * t[1], t[3]])
    }
}

// ------------------------------------------------------------ dictionary

#[derive(Clone, Debug)]
enum Item {
    Prim(char),
    Enum(Vec<String>),
    Obj(String),
}

#[derive(Clone, Debug)]
struct Field {
    count: usize,
    pointer: bool,
    item: Item,
    name: String,
}

type Dict = HashMap<String, Vec<Field>>;

/// Parse the dictionary string: `{<fields>}TypeName,` repeated.
fn parse_dictionary(s: &str) -> Dict {
    let mut dict = Dict::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{' {
            if let Some((name, fields, next)) = parse_type(b, i, &mut dict) {
                dict.insert(name, fields);
                i = next;
                if i < b.len() && b[i] == b',' {
                    i += 1;
                }
                continue;
            } else {
                break;
            }
        }
        i += 1;
    }
    dict
}

fn read_until(b: &[u8], mut i: usize, stop: u8) -> Option<(String, usize)> {
    let start = i;
    while i < b.len() && b[i] != stop {
        i += 1;
    }
    if i >= b.len() {
        return None;
    }
    Some((String::from_utf8_lossy(&b[start..i]).into_owned(), i + 1))
}

/// Parse `{...}Name` starting at `{`; nested inline definitions are registered too.
fn parse_type(b: &[u8], mut i: usize, dict: &mut Dict) -> Option<(String, Vec<Field>, usize)> {
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let mut fields = Vec::new();
    while i < b.len() && b[i] != b'}' {
        let (count, n) = read_until(b, i, b':')?;
        i = n;
        let count: usize = count.trim().parse().ok()?;
        let mut pointer = false;
        if matches!(b.get(i), Some(b'p') | Some(b'*')) {
            pointer = true;
            i += 1;
        }
        let t = *b.get(i)? as char;
        i += 1;
        let item = match t {
            'e' => {
                let (n_vals, n) = read_until(b, i, b':')?;
                i = n;
                let n_vals: usize = n_vals.trim().parse().ok()?;
                let mut vals = Vec::with_capacity(n_vals);
                for _ in 0..n_vals {
                    let (v, n) = read_until(b, i, b',')?;
                    vals.push(v);
                    i = n;
                }
                Item::Enum(vals)
            }
            'o' | 'x' => {
                if t == 'x' {
                    pointer = true;
                }
                if b.get(i) == Some(&b'{') {
                    let (name, f, n) = parse_type(b, i, dict)?;
                    dict.insert(name.clone(), f);
                    i = n;
                    if b.get(i) == Some(&b',') {
                        i += 1;
                    }
                    Item::Obj(name)
                } else {
                    let (name, n) = read_until(b, i, b',')?;
                    i = n;
                    Item::Obj(name)
                }
            }
            c => Item::Prim(c),
        };
        let (name, n) = read_until(b, i, b',')?;
        i = n;
        fields.push(Field {
            count,
            pointer,
            item,
            name,
        });
    }
    if i >= b.len() {
        return None;
    }
    i += 1; // '}'
    let start = i;
    while i < b.len() && b[i] != b',' && b[i] != b'{' && b[i] != b'}' {
        i += 1;
    }
    let name = String::from_utf8_lossy(&b[start..i]).into_owned();
    Some((name, fields, i))
}

// ------------------------------------------------------------ values

#[derive(Clone, Debug)]
enum Val {
    Num(f64),
    Str(String),
    Enum(String),
    Obj(Vec<(String, Val)>),
    Arr(Vec<Val>),
    Base(Vec<f64>),
}

impl Val {
    fn get(&self, name: &str) -> Option<&Val> {
        match self {
            Val::Obj(f) => f.iter().find(|(n, _)| n == name).map(|(_, v)| v),
            _ => None,
        }
    }
    fn num(&self, name: &str) -> Option<f64> {
        match self.get(name)? {
            Val::Num(v) => Some(*v),
            Val::Arr(a) => match a.first()? {
                Val::Num(v) => Some(*v),
                _ => None,
            },
            _ => None,
        }
    }
    fn text(&self, name: &str) -> Option<String> {
        match self.get(name)? {
            Val::Str(s) | Val::Enum(s) => Some(s.clone()),
            Val::Obj(_) => match self.get(name)?.get("string")? {
                Val::Str(s) => Some(s.clone()),
                _ => None,
            },
            _ => None,
        }
    }
    fn obj(&self, name: &str) -> Option<&Val> {
        match self.get(name)? {
            v @ Val::Obj(_) => Some(v),
            Val::Arr(a) => a.first().filter(|v| matches!(v, Val::Obj(_))),
            _ => None,
        }
    }
}

struct Cursor<'a> {
    b: &'a [u8],
    i: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let s = self.b.get(self.i..self.i.checked_add(n)?)?;
        self.i += n;
        Some(s)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|s| u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
}

fn prim_size(c: char) -> Option<usize> {
    Some(match c {
        'c' | 'C' => 1,
        'e' | 's' | 'S' => 2,
        'l' | 'L' | 't' | 'f' => 4,
        'd' | 'm' => 8,
        'M' => 16,
        _ => return None,
    })
}

fn read_prim(cur: &mut Cursor, c: char) -> Option<f64> {
    let s = cur.take(prim_size(c)?)?;
    Some(match c {
        'c' => s[0] as i8 as f64,
        'C' => s[0] as f64,
        's' => i16::from_le_bytes([s[0], s[1]]) as f64,
        'S' => u16::from_le_bytes([s[0], s[1]]) as f64,
        'l' => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64,
        'L' | 't' => u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64,
        'f' => f32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64,
        'd' => f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]),
        _ => f64::NAN, // complex: real part not needed here
    })
}

/// A BASEDATA value: rows, columns, data type, object type, then the values.
fn read_base(cur: &mut Cursor) -> Option<Vec<f64>> {
    let rows = cur.u32()? as usize;
    let cols = cur.u32()? as usize;
    let dtype = PixelType::from_index(cur.u16()?)?;
    let _objtype = cur.u16()?;
    let n = rows.checked_mul(cols)?.min(1 << 20);
    let mut out = Vec::with_capacity(n);
    let bytes = (n * dtype.bits()).div_ceil(8);
    let raw = cur.take(bytes)?;
    for k in 0..n {
        out.push(pixel_le(raw, k, dtype));
    }
    Some(out)
}

fn read_value(cur: &mut Cursor, ty: &str, dict: &Dict, depth: usize) -> Option<Val> {
    if depth > 12 {
        return None;
    }
    let fields = dict.get(ty)?;
    let mut out = Vec::with_capacity(fields.len());
    for f in fields {
        let count = if f.pointer {
            let n = cur.u32()? as usize;
            let _ptr = cur.u32()?;
            n
        } else {
            f.count
        };
        let v = match &f.item {
            Item::Prim('c') | Item::Prim('C') => {
                let s = cur.take(count)?;
                let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
                Val::Str(String::from_utf8_lossy(&s[..end]).into_owned())
            }
            Item::Prim('b') => {
                if count == 0 {
                    Val::Base(vec![])
                } else {
                    Val::Base(read_base(cur)?)
                }
            }
            Item::Prim(c) => {
                let mut a = Vec::with_capacity(count.min(4096));
                for _ in 0..count {
                    a.push(Val::Num(read_prim(cur, *c)?));
                }
                if count == 1 && !f.pointer {
                    a.pop().unwrap()
                } else {
                    Val::Arr(a)
                }
            }
            Item::Enum(vals) => {
                let mut a = Vec::with_capacity(count.min(16));
                for _ in 0..count {
                    let k = cur.u16()? as usize;
                    a.push(Val::Enum(vals.get(k).cloned().unwrap_or_else(|| k.to_string())));
                }
                if count == 1 {
                    a.pop().unwrap()
                } else {
                    Val::Arr(a)
                }
            }
            Item::Obj(t) => {
                let mut a = Vec::with_capacity(count.min(1 << 16));
                for _ in 0..count {
                    a.push(read_value(cur, t, dict, depth + 1)?);
                }
                if count == 1 && !f.pointer {
                    a.pop().unwrap()
                } else {
                    Val::Arr(a)
                }
            }
        };
        out.push((f.name.clone(), v));
    }
    Some(Val::Obj(out))
}

// ------------------------------------------------------------ nodes

struct Node {
    off: u64,
    name: String,
    ty: String,
    data: u64,
    size: u32,
    child: u64,
    next: u64,
}

struct Hfa {
    f: File,
    dict: Dict,
    version: i32,
    root: u64,
}

fn rd<const N: usize>(f: &mut File, off: u64) -> Result<[u8; N], String> {
    let mut b = [0u8; N];
    f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
    f.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(b)
}

fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

impl Hfa {
    fn open(path: &Path) -> Result<Hfa, String> {
        let mut f = File::open(path).map_err(|e| e.to_string())?;
        let tag: [u8; 20] = rd(&mut f, 0)?;
        if &tag[..15] != b"EHFA_HEADER_TAG" {
            return Err("not an ERDAS Imagine file".into());
        }
        let hdr = u32le(&tag, 16) as u64;
        let h: [u8; 18] = rd(&mut f, hdr)?;
        let version = i32::from_le_bytes([h[0], h[1], h[2], h[3]]);
        let root = u32le(&h, 8) as u64;
        let dict_ptr = u32le(&h, 14) as u64;
        f.seek(SeekFrom::Start(dict_ptr)).map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        (&mut f)
            .take(256 * 1024)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let dict = parse_dictionary(&String::from_utf8_lossy(&buf[..end]));
        if !dict.contains_key("Eimg_Layer") {
            return Err("HFA dictionary without image layers".into());
        }
        Ok(Hfa {
            f,
            dict,
            version,
            root,
        })
    }

    fn node(&mut self, off: u64) -> Result<Node, String> {
        let b: [u8; 120] = rd(&mut self.f, off)?;
        let s = |r: std::ops::Range<usize>| {
            let x = &b[r];
            let e = x.iter().position(|&c| c == 0).unwrap_or(x.len());
            String::from_utf8_lossy(&x[..e]).into_owned()
        };
        Ok(Node {
            off,
            next: u32le(&b, 0) as u64,
            child: u32le(&b, 12) as u64,
            data: u32le(&b, 16) as u64,
            size: u32le(&b, 20),
            name: s(24..88),
            ty: s(88..120),
        })
    }

    fn children(&mut self, off: u64) -> Result<Vec<Node>, String> {
        let mut out = Vec::new();
        let mut c = self.node(off)?.child;
        let mut guard = 0;
        while c != 0 && guard < 10_000 {
            let n = self.node(c)?;
            c = n.next;
            out.push(n);
            guard += 1;
        }
        Ok(out)
    }

    fn data(&mut self, n: &Node) -> Result<Vec<u8>, String> {
        if n.data == 0 || n.size == 0 || n.size > 64 * 1024 * 1024 {
            return Ok(vec![]);
        }
        let mut b = vec![0u8; n.size as usize];
        self.f
            .seek(SeekFrom::Start(n.data))
            .map_err(|e| e.to_string())?;
        self.f.read_exact(&mut b).map_err(|e| e.to_string())?;
        Ok(b)
    }

    fn value(&mut self, n: &Node) -> Option<Val> {
        let b = self.data(n).ok()?;
        let mut cur = Cursor { b: &b, i: 0 };
        read_value(&mut cur, &n.ty, &self.dict, 0)
    }
}

fn find_wkt(b: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(b);
    let i = ["PROJCS[", "GEOGCS[", "PROJCRS[", "GEOGCRS["]
        .iter()
        .filter_map(|k| s.find(k))
        .min()?;
    let rest = &s[i..];
    let end = rest.find('\0').unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

/// EPSG code for the common cases of the projection parameters.
fn epsg_from_pro(p: &ProParameters) -> Option<u32> {
    let sph = p.spheroid.as_deref().unwrap_or("").to_lowercase();
    let datum = p.datum.as_deref().unwrap_or("").to_lowercase();
    let wgs = sph.contains("wgs 84") || sph.contains("wgs84") || datum.contains("wgs 84") || datum.contains("wgs84");
    let grs = sph.contains("grs 1980") || datum.contains("etrs") || datum.contains("etrf");
    let intl = sph.contains("international") || sph.contains("hayford");
    let ed50 = datum.contains("european 1950") || datum.contains("ed50") || datum.contains("ed 50");
    let mm = datum.contains("monte mario") || datum.contains("rome 1940");
    match p.number {
        0 => {
            if wgs {
                Some(4326)
            } else if grs {
                Some(4258)
            } else if ed50 {
                Some(4230)
            } else {
                None
            }
        }
        1 => {
            let z = p.zone.unsigned_abs();
            if !(1..=60).contains(&z) {
                return None;
            }
            let south = p.params.get(3).map(|v| *v < 0.0).unwrap_or(false) || p.zone < 0;
            if wgs {
                Some(if south { 32700 + z } else { 32600 + z })
            } else if grs && !south && (28..=38).contains(&z) {
                Some(25800 + z)
            } else if (intl || ed50) && !south && (28..=38).contains(&z) {
                Some(23000 + z)
            } else {
                None
            }
        }
        9 if mm || intl => {
            // Gauss-Boaga, by central meridian and false easting
            let lon0 = p.params.get(4).map(|r| r.to_degrees()).unwrap_or(f64::NAN);
            let fe = p.params.get(6).copied().unwrap_or(f64::NAN);
            if (lon0 - 9.0).abs() < 0.01 && (fe - 1_500_000.0).abs() < 1.0 {
                Some(3003)
            } else if (lon0 - 15.0).abs() < 0.01 && (fe - 2_520_000.0).abs() < 1.0 {
                Some(3004)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Read the structure of an .img file (no pixels).
pub fn read(path: &Path) -> Result<ImgInfo, String> {
    let mut h = Hfa::open(path)?;
    let root = h.root;
    let top = h.children(root)?;
    let mut info = ImgInfo {
        bands: vec![],
        map: None,
        wkt: None,
        projection: None,
        epsg_hint: None,
        dictionary_version: h.version,
    };
    for layer in top.iter().filter(|n| n.ty == "Eimg_Layer") {
        let Some(lv) = h.value(layer) else { continue };
        let width = lv.num("width").unwrap_or(0.0) as usize;
        let height = lv.num("height").unwrap_or(0.0) as usize;
        let ptype = match lv.get("pixelType") {
            Some(Val::Enum(s)) => match s.as_str() {
                "u1" => PixelType::U1,
                "u2" => PixelType::U2,
                "u4" => PixelType::U4,
                "u8" => PixelType::U8,
                "s8" => PixelType::S8,
                "u16" => PixelType::U16,
                "s16" => PixelType::S16,
                "u32" => PixelType::U32,
                "s32" => PixelType::S32,
                "f32" => PixelType::F32,
                "f64" => PixelType::F64,
                "c64" => PixelType::C64,
                "c128" => PixelType::C128,
                _ => continue,
            },
            _ => continue,
        };
        let mut band = Band {
            name: layer.name.clone(),
            width,
            height,
            pixel_type: ptype,
            block_w: lv.num("blockWidth").unwrap_or(64.0) as usize,
            block_h: lv.num("blockHeight").unwrap_or(64.0) as usize,
            nodata: None,
            stats: None,
            compressed: false,
            external: false,
            layer_type: lv.text("layerType").unwrap_or_default(),
            blocks: vec![],
        };
        for c in h.children(layer.off)? {
            match c.ty.as_str() {
                "Edms_State" => {
                    if let Some(v) = h.value(&c) {
                        band.compressed = v.text("compressionType").map(|s| s != "no compression").unwrap_or(false);
                        if let Some(Val::Arr(bl)) = v.get("blockinfo") {
                            for b in bl {
                                band.blocks.push(BlockInfo {
                                    offset: b.num("offset").unwrap_or(0.0) as u64,
                                    size: b.num("size").unwrap_or(0.0) as u32,
                                    valid: b.text("logvalid").map(|s| s == "true").unwrap_or(false),
                                    compressed: b
                                        .text("compressionType")
                                        .map(|s| s != "no compression")
                                        .unwrap_or(false),
                                });
                            }
                        }
                    }
                }
                "ImgExternalRaster" => band.external = true,
                "Eimg_NonInitializedValue" => {
                    if let Some(Val::Base(v)) = h.value(&c).as_ref().and_then(|v| v.get("valueBD")).cloned() {
                        band.nodata = v.first().copied();
                    }
                }
                "Esta_Statistics" => {
                    if let Some(v) = h.value(&c) {
                        if let (Some(a), Some(b)) = (v.num("minimum"), v.num("maximum")) {
                            band.stats = Some([
                                a,
                                b,
                                v.num("mean").unwrap_or(f64::NAN),
                                v.num("stddev").unwrap_or(f64::NAN),
                            ]);
                        }
                    }
                }
                "Eprj_MapInfo" if info.map.is_none() => {
                    if let Some(v) = h.value(&c) {
                        let xy = |k: &str| v.obj(k).map(|o| [o.num("x").unwrap_or(f64::NAN), o.num("y").unwrap_or(f64::NAN)]);
                        let sz = v.obj("pixelSize").map(|o| [o.num("width").unwrap_or(f64::NAN), o.num("height").unwrap_or(f64::NAN)]);
                        if let (Some(ul), Some(lr), Some(ps)) = (xy("upperLeftCenter"), xy("lowerRightCenter"), sz) {
                            info.map = Some(MapInfo {
                                projection: v.text("proName").unwrap_or_default(),
                                upper_left_center: ul,
                                lower_right_center: lr,
                                pixel_size: ps,
                                units: v.text("units").unwrap_or_default(),
                            });
                        }
                    }
                }
                "Eprj_MapProjection842" if info.wkt.is_none() => {
                    if let Ok(b) = h.data(&c) {
                        info.wkt = find_wkt(&b);
                    }
                }
                "Eprj_ProParameters" if info.projection.is_none() => {
                    if let Some(v) = h.value(&c) {
                        let params = match v.get("proParams") {
                            Some(Val::Arr(a)) => a
                                .iter()
                                .filter_map(|x| if let Val::Num(n) = x { Some(*n) } else { None })
                                .collect(),
                            _ => vec![],
                        };
                        let spheroid = v.obj("proSpheroid").and_then(|s| s.text("sphereName"));
                        let mut datum = None;
                        if let Ok(kids) = h.children(c.off) {
                            for k in kids.iter().filter(|k| k.ty == "Eprj_Datum") {
                                datum = h.value(k).and_then(|d| d.text("datumname"));
                            }
                        }
                        info.projection = Some(ProParameters {
                            name: v.text("proName").unwrap_or_default(),
                            number: v.num("proNumber").unwrap_or(-1.0) as i32,
                            zone: v.num("proZone").unwrap_or(0.0) as i32,
                            params,
                            spheroid,
                            datum,
                        });
                    }
                }
                _ => {}
            }
        }
        info.bands.push(band);
    }
    if info.bands.is_empty() {
        return Err("no image layer found".into());
    }
    info.epsg_hint = info.projection.as_ref().and_then(epsg_from_pro);
    Ok(info)
}

// ------------------------------------------------------------ pixels

/// Value of pixel `k` of a little-endian, uncompressed buffer.
fn pixel_le(raw: &[u8], k: usize, t: PixelType) -> f64 {
    use PixelType::*;
    let g = |o: usize, n: usize| raw.get(o..o + n);
    match t {
        U1 | U2 | U4 => {
            let bits = t.bits();
            let bit = k * bits;
            raw.get(bit / 8)
                .map(|b| ((b >> (bit % 8)) & ((1u8 << bits) - 1)) as f64)
                .unwrap_or(f64::NAN)
        }
        U8 => raw.get(k).map(|&b| b as f64).unwrap_or(f64::NAN),
        S8 => raw.get(k).map(|&b| b as i8 as f64).unwrap_or(f64::NAN),
        U16 => g(k * 2, 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as f64).unwrap_or(f64::NAN),
        S16 => g(k * 2, 2).map(|s| i16::from_le_bytes([s[0], s[1]]) as f64).unwrap_or(f64::NAN),
        U32 => g(k * 4, 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64).unwrap_or(f64::NAN),
        S32 => g(k * 4, 4).map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64).unwrap_or(f64::NAN),
        F32 => g(k * 4, 4).map(|s| f32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64).unwrap_or(f64::NAN),
        F64 | C64 => g(k * 8, 8)
            .map(|s| if t == F64 { f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]) } else { f32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64 })
            .unwrap_or(f64::NAN),
        C128 => g(k * 16, 8)
            .map(|s| f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
            .unwrap_or(f64::NAN),
    }
}

/// Run-length / reduced-precision compressed block (the HFA "RLC" scheme).
fn uncompress(c: &[u8], n: usize, t: PixelType) -> Result<Vec<f64>, String> {
    if c.len() < 13 {
        return Err("compressed block too short".into());
    }
    let dmin = i32::from_le_bytes([c[0], c[1], c[2], c[3]]);
    let nruns = i32::from_le_bytes([c[4], c[5], c[6], c[7]]);
    let doff = i32::from_le_bytes([c[8], c[9], c[10], c[11]]);
    let nbits = c[12] as usize;
    // the value is stored into the pixel type as GDAL and ERDAS do: wrapping casts
    let conv = |v: i32| -> f64 {
        match t {
            PixelType::F32 => f32::from_bits(v as u32) as f64,
            PixelType::U32 => v as u32 as f64,
            PixelType::S16 => v as i16 as f64,
            PixelType::U16 => v as u16 as f64,
            PixelType::S8 => v as i8 as f64,
            PixelType::U8 => v as u8 as f64,
            _ => v as f64,
        }
    };
    // values stream reader
    let read_val = |vals: &[u8], pos: &mut usize, bitpos: &mut usize| -> Option<i32> {
        Some(match nbits {
            0 => 0,
            1 | 2 | 4 => {
                let b = *vals.get(*bitpos / 8)?;
                let v = (b >> (*bitpos % 8)) & ((1u8 << nbits) - 1);
                *bitpos += nbits;
                v as i32
            }
            8 => {
                let v = *vals.get(*pos)? as i32;
                *pos += 1;
                v
            }
            16 => {
                let s = vals.get(*pos..*pos + 2)?;
                *pos += 2;
                ((s[0] as i32) << 8) | s[1] as i32
            }
            32 => {
                let s = vals.get(*pos..*pos + 4)?;
                *pos += 4;
                i32::from_be_bytes([s[0], s[1], s[2], s[3]])
            }
            _ => return None,
        })
    };
    let mut out = Vec::with_capacity(n);
    if nruns == -1 {
        let vals = &c[13..];
        let (mut pos, mut bitpos) = (0usize, 0usize);
        for _ in 0..n {
            let v = read_val(vals, &mut pos, &mut bitpos).ok_or("truncated compressed block")?;
            out.push(conv(v.wrapping_add(dmin)));
        }
        return Ok(out);
    }
    if nruns < 0 || doff < 13 || doff as usize > c.len() {
        return Err("corrupt compressed block".into());
    }
    let vals = &c[doff as usize..];
    let (mut pos, mut bitpos) = (0usize, 0usize);
    let mut ci = 13usize;
    for _ in 0..nruns {
        let b0 = *c.get(ci).ok_or("truncated run counts")?;
        let extra = (b0 >> 6) as usize;
        let mut count = (b0 & 0x3f) as usize;
        for k in 1..=extra {
            count = count * 256 + *c.get(ci + k).ok_or("truncated run counts")? as usize;
        }
        ci += 1 + extra;
        let v = read_val(vals, &mut pos, &mut bitpos).ok_or("truncated compressed values")?;
        let fv = conv(v.wrapping_add(dmin));
        for _ in 0..count {
            if out.len() >= n {
                break;
            }
            out.push(fv);
        }
    }
    out.resize(n, f64::NAN);
    Ok(out)
}

/// Read one block of a band as values (row-major, block_w × block_h).
fn read_block(f: &mut File, band: &Band, bi: usize) -> Result<Option<Vec<f64>>, String> {
    let Some(b) = band.blocks.get(bi) else {
        return Ok(None);
    };
    if !b.valid || b.size == 0 {
        return Ok(None);
    }
    let mut raw = vec![0u8; b.size as usize];
    f.seek(SeekFrom::Start(b.offset)).map_err(|e| e.to_string())?;
    f.read_exact(&mut raw).map_err(|e| e.to_string())?;
    let n = band.block_w * band.block_h;
    if b.compressed {
        uncompress(&raw, n, band.pixel_type).map(Some)
    } else {
        Ok(Some((0..n).map(|k| pixel_le(&raw, k, band.pixel_type)).collect()))
    }
}

/// Values of one band sampled every `step` pixels (step 1 = full resolution).
/// Returns the values (row-major), the sampled width and height. Blocks marked
/// invalid give NoData (or NaN when the band has none).
pub fn read_band_sampled(path: &Path, band: &Band, step: usize) -> Result<(Vec<f32>, usize, usize), String> {
    if band.external {
        return Err("pixels are in an external .ige file, not read".into());
    }
    if matches!(band.pixel_type, PixelType::C64 | PixelType::C128) {
        return Err("complex pixels are not shown".into());
    }
    let step = step.max(1);
    let (w, h) = (band.width, band.height);
    let (ow, oh) = (w.div_ceil(step), h.div_ceil(step));
    let fill = band.nodata.unwrap_or(f64::NAN) as f32;
    let mut out = vec![fill; ow * oh];
    let (bw, bh) = (band.block_w.max(1), band.block_h.max(1));
    let nbx = w.div_ceil(bw);
    let nby = h.div_ceil(bh);
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    for by in 0..nby {
        // sampled rows inside this block row
        let rows: Vec<usize> = (by * bh..((by + 1) * bh).min(h)).filter(|r| r % step == 0).collect();
        if rows.is_empty() {
            continue;
        }
        for bx in 0..nbx {
            let cols: Vec<usize> = (bx * bw..((bx + 1) * bw).min(w)).filter(|c| c % step == 0).collect();
            if cols.is_empty() {
                continue;
            }
            let Some(vals) = read_block(&mut f, band, by * nbx + bx)? else {
                continue;
            };
            for &r in &rows {
                for &c in &cols {
                    let v = vals[(r - by * bh) * bw + (c - bx * bw)];
                    out[(r / step) * ow + c / step] = v as f32;
                }
            }
        }
    }
    Ok((out, ow, oh))
}

/// Call `f` with every value of a band, block by block (for statistics).
pub fn for_each_value(path: &Path, band: &Band, mut f: impl FnMut(f64)) -> Result<(), String> {
    if band.external {
        return Err("pixels are in an external .ige file, not read".into());
    }
    let (w, h) = (band.width, band.height);
    let (bw, bh) = (band.block_w.max(1), band.block_h.max(1));
    let nbx = w.div_ceil(bw);
    let nby = h.div_ceil(bh);
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    for by in 0..nby {
        for bx in 0..nbx {
            let rows = ((by + 1) * bh).min(h) - by * bh;
            let cols = ((bx + 1) * bw).min(w) - bx * bw;
            match read_block(&mut file, band, by * nbx + bx)? {
                Some(vals) => {
                    for r in 0..rows {
                        for c in 0..cols {
                            f(vals[r * bw + c]);
                        }
                    }
                }
                None => {
                    let v = band.nodata.unwrap_or(f64::NAN);
                    for _ in 0..rows * cols {
                        f(v);
                    }
                }
            }
        }
    }
    Ok(())
}
