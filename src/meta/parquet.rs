//! Parquet / GeoParquet reader (Apache `parquet` crate, no Arrow, no GDAL):
//! schema, row groups, column statistics from the footer, GeoParquet "geo" metadata
//! (CRS, bbox, geometry types), first rows, and WKB geometries for the preview.

use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::file::statistics::Statistics;
use parquet::record::Field;
use parquet::schema::types::Type;

#[derive(Clone, Debug)]
pub struct PqColumn {
    pub name: String,
    pub ptype: String,
    pub ltype: String,
    pub nulls: Option<u64>,
    pub min: Option<String>,
    pub max: Option<String>,
}

#[derive(Clone, Debug)]
pub struct GeoColumn {
    pub name: String,
    pub encoding: String,
    pub geom_types: Vec<String>,
    pub bbox: Option<[f64; 4]>,
    /// None = OGC:CRS84 (lon/lat) per the GeoParquet spec when "crs" is absent
    pub epsg: Option<u32>,
    pub crs_name: Option<String>,
    pub crs_wkt_or_json: Option<String>,
    /// false = no GeoParquet metadata, column found by name and content
    pub declared: bool,
    /// CRS absent although the coordinates are not lon/lat
    pub crs_missing: bool,
}

#[derive(Clone, Debug)]
pub struct ParquetInfo {
    pub n_rows: i64,
    pub n_row_groups: usize,
    pub created_by: Option<String>,
    pub columns: Vec<PqColumn>,
    pub geo_version: Option<String>,
    pub geo: Vec<GeoColumn>,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl ParquetInfo {
    pub fn primary_geo(&self) -> Option<&GeoColumn> {
        self.geo.first()
    }
}

fn open(path: &Path) -> Result<SerializedFileReader<File>, String> {
    let f = File::open(path).map_err(|e| e.to_string())?;
    SerializedFileReader::new(f).map_err(|e| e.to_string())
}

pub fn field_to_string(f: &Field) -> String {
    match f {
        Field::Null => String::new(),
        Field::Str(s) => s.clone(),
        Field::Bytes(b) => format!("<{} bytes>", b.data().len()),
        other => other.to_string(),
    }
}

fn stat_strings(s: &Statistics) -> (Option<String>, Option<String>) {
    fn bytes(b: Option<&[u8]>) -> Option<String> {
        b.and_then(|v| std::str::from_utf8(v).ok())
            .map(|s| s.chars().take(40).collect())
    }
    match s {
        Statistics::Boolean(v) => (
            v.min_opt().map(|x| x.to_string()),
            v.max_opt().map(|x| x.to_string()),
        ),
        Statistics::Int32(v) => (
            v.min_opt().map(|x| x.to_string()),
            v.max_opt().map(|x| x.to_string()),
        ),
        Statistics::Int64(v) => (
            v.min_opt().map(|x| x.to_string()),
            v.max_opt().map(|x| x.to_string()),
        ),
        Statistics::Float(v) => (
            v.min_opt().map(|x| x.to_string()),
            v.max_opt().map(|x| x.to_string()),
        ),
        Statistics::Double(v) => (
            v.min_opt().map(|x| x.to_string()),
            v.max_opt().map(|x| x.to_string()),
        ),
        Statistics::ByteArray(_) | Statistics::FixedLenByteArray(_) => {
            (bytes(s.min_bytes_opt()), bytes(s.max_bytes_opt()))
        }
        _ => (None, None),
    }
}

fn better(a: Option<String>, b: Option<String>, take_max: bool) -> Option<String> {
    match (a, b) {
        (None, x) | (x, None) => x,
        (Some(a), Some(b)) => {
            let ord = match (a.parse::<f64>(), b.parse::<f64>()) {
                (Ok(x), Ok(y)) => x.total_cmp(&y),
                _ => a.cmp(&b),
            };
            let pick_b = if take_max { ord.is_lt() } else { ord.is_gt() };
            Some(if pick_b { b } else { a })
        }
    }
}

fn parse_geo(json: &str) -> (Option<String>, Vec<GeoColumn>) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return (None, vec![]);
    };
    let version = v.get("version").and_then(|x| x.as_str()).map(String::from);
    let primary = v
        .get("primary_column")
        .and_then(|x| x.as_str())
        .unwrap_or("geometry")
        .to_string();
    let mut cols = Vec::new();
    if let Some(obj) = v.get("columns").and_then(|c| c.as_object()) {
        for (name, c) in obj {
            let bbox = c.get("bbox").and_then(|b| b.as_array()).and_then(|a| {
                let n: Vec<f64> = a.iter().filter_map(|x| x.as_f64()).collect();
                match n.len() {
                    4 => Some([n[0], n[1], n[2], n[3]]),
                    6 => Some([n[0], n[1], n[3], n[4]]),
                    _ => None,
                }
            });
            let crs = c.get("crs");
            let (epsg, crs_name, raw) = match crs {
                None => (
                    Some(4326),
                    Some("OGC:CRS84 (lon/lat, default)".to_string()),
                    None,
                ),
                Some(serde_json::Value::Null) => (None, Some("undefined (null)".to_string()), None),
                Some(serde_json::Value::String(s)) => (None, None, Some(s.clone())),
                Some(j) => {
                    let id = j.get("id");
                    let auth = id
                        .and_then(|i| i.get("authority"))
                        .and_then(|a| a.as_str())
                        .unwrap_or("");
                    let code = id.and_then(|i| i.get("code")).and_then(|c| {
                        c.as_u64()
                            .or_else(|| c.as_str().and_then(|s| s.parse().ok()))
                    });
                    let epsg = if auth.eq_ignore_ascii_case("EPSG") {
                        code.map(|c| c as u32)
                    } else if auth.eq_ignore_ascii_case("OGC") {
                        Some(4326)
                    } else {
                        None
                    };
                    let name = j.get("name").and_then(|n| n.as_str()).map(String::from);
                    (
                        epsg,
                        name,
                        Some(serde_json::to_string_pretty(j).unwrap_or_default()),
                    )
                }
            };
            cols.push(GeoColumn {
                name: name.clone(),
                encoding: c
                    .get("encoding")
                    .and_then(|e| e.as_str())
                    .unwrap_or("WKB")
                    .to_string(),
                geom_types: c
                    .get("geometry_types")
                    .and_then(|g| g.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
                bbox,
                epsg,
                crs_name,
                crs_wkt_or_json: raw,
                declared: true,
                crs_missing: false,
            });
        }
    }
    cols.sort_by_key(|c| c.name != primary);
    (version, cols)
}

pub fn read(path: &Path, preview_rows: usize) -> Result<ParquetInfo, String> {
    let r = open(path)?;
    let md = r.metadata();
    let fm = md.file_metadata();
    let schema = fm.schema_descr();

    let mut geo_version = None;
    let mut geo = Vec::new();
    if let Some(kv) = fm.key_value_metadata() {
        if let Some(g) = kv
            .iter()
            .find(|k| k.key == "geo")
            .and_then(|k| k.value.as_ref())
        {
            (geo_version, geo) = parse_geo(g);
        }
    }

    if geo.is_empty() {
        const NAMES: [&str; 8] = [
            "geometry",
            "geom",
            "wkb_geometry",
            "the_geom",
            "shape",
            "wkb",
            "geometry_wkb",
            "geog",
        ];
        let root = schema.root_schema();
        for f in root.get_fields() {
            let n = f.name().to_ascii_lowercase();
            if f.is_primitive()
                && f.get_physical_type() == parquet::basic::Type::BYTE_ARRAY
                && NAMES.contains(&n.as_str())
            {
                // Check that the first value really is WKB
                let mut ok = false;
                let _ = for_each_wkb(path, f.name(), 5, |b| {
                    let mut g = super::preview::Geoms::default();
                    ok = super::preview::parse_gpkg_blob(b, &mut g)
                        && (!g.points.is_empty() || !g.lines.is_empty() || !g.polys.is_empty());
                    false
                });
                if ok {
                    geo.push(GeoColumn {
                        name: f.name().to_string(),
                        encoding: "WKB".into(),
                        geom_types: vec![],
                        bbox: None,
                        epsg: None,
                        crs_name: Some("not declared (no GeoParquet metadata)".into()),
                        crs_wkt_or_json: None,
                        declared: false,
                        crs_missing: false,
                    });
                    break;
                }
            }
        }
    }

    // GeoParquet says: no "crs" = OGC:CRS84. Some writers (e.g. DuckDB) omit it for projected
    // data too: if the bbox is clearly not lon/lat, report the CRS as missing instead.
    for g in geo.iter_mut() {
        if g.declared && g.crs_wkt_or_json.is_none() && g.epsg == Some(4326) {
            if let Some(b) = g.bbox {
                if !crate::proj::looks_geographic(b) {
                    g.epsg = None;
                    g.crs_name = Some("missing: coordinates are projected, not lon/lat".into());
                    g.crs_missing = true;
                }
            }
        }
    }

    let mut columns = Vec::new();
    for i in 0..schema.num_columns() {
        let c = schema.column(i);
        let ltype = c
            .logical_type_ref()
            .map(|l| format!("{l:?}"))
            .unwrap_or_else(|| {
                let ct = format!("{:?}", c.converted_type());
                if ct == "NONE" {
                    String::new()
                } else {
                    ct
                }
            });
        let mut col = PqColumn {
            name: c.path().string(),
            ptype: format!("{:?}", c.physical_type()),
            ltype,
            nulls: Some(0),
            min: None,
            max: None,
        };
        for rg in md.row_groups() {
            match rg.column(i).statistics() {
                Some(st) => {
                    col.nulls = match (col.nulls, st.null_count_opt()) {
                        (Some(a), Some(b)) => Some(a + b),
                        _ => None,
                    };
                    let (mn, mx) = stat_strings(st);
                    col.min = better(col.min.take(), mn, false);
                    col.max = better(col.max.take(), mx, true);
                }
                None => col.nulls = None,
            }
        }
        if geo
            .iter()
            .any(|g| col.name == g.name || col.name.starts_with(&format!("{}.", g.name)))
        {
            col.min = None;
            col.max = None;
        }
        columns.push(col);
    }

    // First rows (all top-level fields; geometry shown as size)
    let mut headers = Vec::new();
    let mut rows = Vec::new();
    if let Ok(iter) = r.get_row_iter(None) {
        for row in iter.take(preview_rows).flatten() {
            if headers.is_empty() {
                headers = row.get_column_iter().map(|(n, _)| n.clone()).collect();
            }
            rows.push(
                row.get_column_iter()
                    .map(|(_, f)| field_to_string(f).chars().take(80).collect())
                    .collect(),
            );
        }
    }
    Ok(ParquetInfo {
        n_rows: fm.num_rows(),
        n_row_groups: md.num_row_groups(),
        created_by: fm.created_by().map(String::from),
        columns,
        geo_version,
        geo,
        headers,
        rows,
    })
}

/// Iterate WKB geometries of `col` (projected read: only that column is decoded).
pub fn for_each_wkb(
    path: &Path,
    col: &str,
    limit: usize,
    mut f: impl FnMut(&[u8]) -> bool,
) -> Result<usize, String> {
    let r = open(path)?;
    let root = r.metadata().file_metadata().schema_descr().root_schema();
    let field = root
        .get_fields()
        .iter()
        .find(|t| t.name() == col)
        .cloned()
        .ok_or("geometry column not found")?;
    let proj = Type::group_type_builder(root.name())
        .with_fields(vec![Arc::clone(&field)])
        .build()
        .map_err(|e| e.to_string())?;
    let iter = r.get_row_iter(Some(proj)).map_err(|e| e.to_string())?;
    let mut n = 0;
    for row in iter.take(limit) {
        let row = row.map_err(|e| e.to_string())?;
        n += 1;
        if let Some((_, Field::Bytes(b))) = row.get_column_iter().next() {
            if !f(b.data()) {
                break;
            }
        }
    }
    Ok(n)
}

/// Rows as string fields, for statistics (geometry columns skipped).
pub fn for_each_row(
    path: &Path,
    skip: &[String],
    limit: usize,
    mut f: impl FnMut(&[(String, String, bool)]),
) -> Result<(), String> {
    let r = open(path)?;
    let iter = r.get_row_iter(None).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    for row in iter.take(limit) {
        let row = row.map_err(|e| e.to_string())?;
        buf.clear();
        for (name, fld) in row.get_column_iter() {
            if skip.contains(name) {
                continue;
            }
            let numeric = matches!(
                fld,
                Field::Byte(_)
                    | Field::Short(_)
                    | Field::Int(_)
                    | Field::Long(_)
                    | Field::UByte(_)
                    | Field::UShort(_)
                    | Field::UInt(_)
                    | Field::ULong(_)
                    | Field::Float(_)
                    | Field::Double(_)
                    | Field::Float16(_)
                    | Field::Decimal(_)
            );
            let v = if matches!(fld, Field::Null) {
                String::new()
            } else {
                field_to_string(fld)
            };
            buf.push((name.clone(), v, numeric));
        }
        f(&buf);
    }
    Ok(())
}

fn num(f: &Field) -> Option<f64> {
    match f {
        Field::Double(v) => Some(*v),
        Field::Float(v) => Some(*v as f64),
        Field::Int(v) => Some(*v as f64),
        Field::Long(v) => Some(*v as f64),
        _ => None,
    }
}

/// GeoArrow coordinate: struct {x, y, ...} or interleaved [x, y, ...].
fn coord(f: &Field) -> Option<(f64, f64)> {
    match f {
        Field::Group(r) => {
            let mut x = None;
            let mut y = None;
            let mut first = Vec::new();
            for (n, v) in r.get_column_iter() {
                match n.as_str() {
                    "x" | "X" | "lon" => x = num(v),
                    "y" | "Y" | "lat" => y = num(v),
                    _ => {}
                }
                if first.len() < 2 {
                    first.push(num(v));
                }
            }
            match (x, y) {
                (Some(x), Some(y)) => Some((x, y)),
                _ => Some((
                    first.first().copied().flatten()?,
                    first.get(1).copied().flatten()?,
                )),
            }
        }
        Field::ListInternal(l) => {
            let e = l.elements();
            Some((num(e.first()?)?, num(e.get(1)?)?))
        }
        _ => None,
    }
}

fn list(f: &Field) -> &[Field] {
    match f {
        Field::ListInternal(l) => l.elements(),
        _ => &[],
    }
}

fn coords(f: &Field) -> Vec<(f64, f64)> {
    list(f).iter().filter_map(coord).collect()
}

/// Decode one GeoArrow native geometry into `g`.
pub fn geoarrow_into(f: &Field, encoding: &str, g: &mut super::preview::Geoms) {
    let enc = encoding.to_ascii_lowercase();
    match enc.as_str() {
        "point" => {
            if let Some(c) = coord(f) {
                g.points.push(c);
                g.n_vertices += 1;
            }
        }
        "multipoint" => {
            let c = coords(f);
            g.n_vertices += c.len();
            g.points.extend(c);
        }
        "linestring" => {
            let c = coords(f);
            g.n_vertices += c.len();
            g.lines.push(c);
        }
        "multilinestring" => {
            for l in list(f) {
                let c = coords(l);
                g.n_vertices += c.len();
                g.lines.push(c);
            }
        }
        "polygon" => {
            let rings: Vec<Vec<(f64, f64)>> = list(f).iter().map(coords).collect();
            g.n_vertices += rings.iter().map(|r| r.len()).sum::<usize>();
            g.polys.push(rings);
        }
        "multipolygon" => {
            for p in list(f) {
                let rings: Vec<Vec<(f64, f64)>> = list(p).iter().map(coords).collect();
                g.n_vertices += rings.iter().map(|r| r.len()).sum::<usize>();
                g.polys.push(rings);
            }
        }
        _ => {}
    }
}

/// Read geometries of `col` (WKB or GeoArrow native) into `g`, up to `limit` rows.
pub fn read_geoms(
    path: &Path,
    col: &GeoColumn,
    limit: usize,
    g: &mut super::preview::Geoms,
) -> Result<(), String> {
    let r = open(path)?;
    let root = r.metadata().file_metadata().schema_descr().root_schema();
    let field = root
        .get_fields()
        .iter()
        .find(|t| t.name() == col.name)
        .cloned()
        .ok_or("geometry column not found")?;
    let proj = Type::group_type_builder(root.name())
        .with_fields(vec![Arc::clone(&field)])
        .build()
        .map_err(|e| e.to_string())?;
    let iter = r.get_row_iter(Some(proj)).map_err(|e| e.to_string())?;
    let wkb = col.encoding.eq_ignore_ascii_case("WKB");
    for row in iter.take(limit) {
        let row = row.map_err(|e| e.to_string())?;
        g.n_features += 1;
        if let Some((_, f)) = row.get_column_iter().next() {
            match f {
                Field::Bytes(b) if wkb => {
                    super::preview::parse_gpkg_blob(b.data(), g);
                }
                Field::Null => {}
                other => geoarrow_into(other, &col.encoding, g),
            }
        }
        g.tag((g.n_features - 1) as u32);
        if g.n_vertices >= 3_000_000 {
            g.truncated = true;
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn duck() {
        let Ok(p) = std::env::var("PQ_TEST") else {
            return;
        };
        let p = std::path::Path::new(&p);
        let info = super::read(p, 3).unwrap();
        println!("{:?}", info.geo);
        let mut g = crate::meta::preview::Geoms::default();
        let r = super::read_geoms(p, info.primary_geo().unwrap(), 5, &mut g);
        println!(
            "res {:?} feats {} verts {} lines {}",
            r,
            g.n_features,
            g.n_vertices,
            g.lines.len()
        );
        let _ = super::for_each_wkb(p, "geom", 1, |b| {
            println!("first bytes {:02x?}", &b[..b.len().min(24)]);
            false
        });
    }
}

/// Read one row (by ordinal) as (column, value) pairs, skipping `skip` columns.
pub fn read_row(path: &Path, index: u64, skip: &[String]) -> Result<Vec<(String, String)>, String> {
    let r = open(path)?;
    let md = r.metadata();
    let mut start = 0u64;
    for i in 0..md.num_row_groups() {
        let n = md.row_group(i).num_rows().max(0) as u64;
        if index < start + n {
            let rg = r.get_row_group(i).map_err(|e| e.to_string())?;
            let mut it = rg.get_row_iter(None).map_err(|e| e.to_string())?;
            let row = it
                .nth((index - start) as usize)
                .ok_or("row not found")?
                .map_err(|e| e.to_string())?;
            return Ok(row
                .get_column_iter()
                .filter(|(n, _)| !skip.contains(n))
                .map(|(n, f)| {
                    let v = match f {
                        Field::Null => String::new(),
                        Field::Bytes(b) => format!("<{} bytes>", b.len()),
                        other => field_to_string(other),
                    };
                    (n.clone(), v)
                })
                .collect());
        }
        start += n;
    }
    Err("row not found".into())
}
