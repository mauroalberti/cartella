//! GeoJSON (FeatureCollection, Feature, bare geometry, newline-delimited features):
//! geometries for the preview, property table, inferred field types, CRS.

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use super::preview::Geoms;

const MAX_BYTES: u64 = 250 * 1024 * 1024;
pub const PREVIEW_ROWS: usize = 100;

#[derive(Clone, Debug)]
pub struct GeoJsonInfo {
    pub n_features: usize,
    pub geom_types: Vec<String>,
    pub bbox: Option<[f64; 4]>,
    /// CRS from the legacy "crs" member (RFC 7946 files are always WGS84)
    pub crs_name: Option<String>,
    pub epsg: Option<u32>,
    pub crs_declared: bool,
    pub fields: Vec<(String, &'static str)>,
    /// All feature properties as text (one row per feature)
    pub rows: Arc<Vec<Vec<String>>>,
    pub geoms: Arc<Geoms>,
    pub newline_delimited: bool,
}

fn value_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn coord(v: &Value) -> Option<(f64, f64)> {
    let a = v.as_array()?;
    Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?))
}

fn line(v: &Value) -> Vec<(f64, f64)> {
    v.as_array()
        .map(|a| a.iter().filter_map(coord).collect())
        .unwrap_or_default()
}

fn add_geometry(g: &Value, out: &mut Geoms, types: &mut Vec<String>) {
    let t = g.get("type").and_then(Value::as_str).unwrap_or("");
    if !t.is_empty() && !types.iter().any(|x| x == t) {
        types.push(t.to_string());
    }
    let c = g.get("coordinates");
    match t {
        "Point" => {
            if let Some(p) = c.and_then(coord) {
                out.points.push(p);
                out.n_vertices += 1;
            }
        }
        "MultiPoint" => {
            let l = c.map(line).unwrap_or_default();
            out.n_vertices += l.len();
            out.points.extend(l);
        }
        "LineString" => {
            let l = c.map(line).unwrap_or_default();
            out.n_vertices += l.len();
            out.lines.push(l);
        }
        "MultiLineString" | "Polygon" => {
            let parts: Vec<Vec<(f64, f64)>> = c
                .and_then(Value::as_array)
                .map(|a| a.iter().map(line).collect())
                .unwrap_or_default();
            out.n_vertices += parts.iter().map(Vec::len).sum::<usize>();
            if t == "Polygon" {
                out.polys.push(parts);
            } else {
                out.lines.extend(parts);
            }
        }
        "MultiPolygon" => {
            if let Some(polys) = c.and_then(Value::as_array) {
                for p in polys {
                    let rings: Vec<Vec<(f64, f64)>> = p
                        .as_array()
                        .map(|a| a.iter().map(line).collect())
                        .unwrap_or_default();
                    out.n_vertices += rings.iter().map(Vec::len).sum::<usize>();
                    out.polys.push(rings);
                }
            }
        }
        "GeometryCollection" => {
            if let Some(gs) = g.get("geometries").and_then(Value::as_array) {
                for x in gs {
                    add_geometry(x, out, types);
                }
            }
        }
        _ => {}
    }
}

fn epsg_from_name(n: &str) -> Option<u32> {
    let u = n.to_uppercase();
    if u.contains("CRS84") {
        return Some(4326);
    }
    if !u.contains("EPSG") {
        return None;
    }
    u.rsplit(|c: char| !c.is_ascii_digit())
        .find(|s| !s.is_empty())
        .and_then(|s| s.parse().ok())
}

/// Quick check of the first bytes: is this JSON file GeoJSON?
pub fn looks_geojson(head: &[u8]) -> bool {
    let s = String::from_utf8_lossy(head);
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    [
        "\"FeatureCollection\"",
        "\"Feature\"",
        "\"Polygon\"",
        "\"MultiPolygon\"",
        "\"LineString\"",
        "\"MultiLineString\"",
        "\"Point\"",
        "\"MultiPoint\"",
        "\"GeometryCollection\"",
    ]
    .iter()
    .any(|t| s.contains(&format!("\"type\":{t}")))
}

pub fn read(path: &Path) -> Result<GeoJsonInfo, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        return Err(format!(
            "GeoJSON too large to read here ({} MB)",
            size / 1024 / 1024
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let mut features: Vec<Value> = Vec::new();
    let mut crs: Option<String> = None;
    let mut nd = false;
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(mut root)) => {
            crs = root
                .get("crs")
                .and_then(|c| c.get("properties"))
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string);
            match root.get("type").and_then(Value::as_str) {
                Some("FeatureCollection") => {
                    if let Some(Value::Array(f)) = root.remove("features") {
                        features = f;
                    }
                }
                Some("Feature") => features.push(Value::Object(root)),
                Some(_) if root.contains_key("coordinates") || root.contains_key("geometries") => {
                    let g = Value::Object(root);
                    features.push(
                        serde_json::json!({"type": "Feature", "geometry": g, "properties": {}}),
                    );
                }
                _ => return Err("not GeoJSON".into()),
            }
        }
        Ok(_) => return Err("not GeoJSON".into()),
        Err(e) => {
            // newline-delimited GeoJSON (GeoJSONSeq / .geojsonl)
            let text = String::from_utf8_lossy(bytes);
            for l in text.lines() {
                let l = l.trim_matches(|c: char| c.is_whitespace() || c == '\u{1e}');
                if l.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(l) {
                    Ok(v) if v.get("type").and_then(Value::as_str) == Some("Feature") => {
                        features.push(v)
                    }
                    _ => return Err(format!("invalid JSON: {e}")),
                }
            }
            nd = true;
        }
    }
    let mut g = Geoms::default();
    let mut types = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = Default::default();
    let mut rows: Vec<Vec<String>> = Vec::with_capacity(features.len());
    let mut kinds: Vec<u8> = Vec::new(); // bit 1 number, 2 text, 4 bool
    for (i, f) in features.iter().enumerate() {
        if let Some(geom) = f.get("geometry").filter(|v| !v.is_null()) {
            add_geometry(geom, &mut g, &mut types);
        }
        g.tag(i as u32);
        g.n_features += 1;
        let mut row = vec![String::new(); names.len()];
        if let Some(props) = f.get("properties").and_then(Value::as_object) {
            for (k, v) in props {
                let j = *index.entry(k.clone()).or_insert_with(|| {
                    names.push(k.clone());
                    kinds.push(0);
                    names.len() - 1
                });
                if j >= row.len() {
                    row.resize(j + 1, String::new());
                }
                kinds[j] |= match v {
                    Value::Number(_) => 1,
                    Value::Bool(_) => 4,
                    Value::Null => 0,
                    _ => 2,
                };
                row[j] = value_text(v);
            }
        }
        rows.push(row);
    }
    for r in rows.iter_mut() {
        r.resize(names.len(), String::new());
    }
    let fields = names
        .into_iter()
        .zip(kinds)
        .map(|(n, k)| {
            let t = match k {
                1 => "Number",
                4 => "Boolean",
                0 => "Null",
                2 => "Text",
                _ => "Mixed",
            };
            (n, t)
        })
        .collect();
    let bbox = g.bbox_pub();
    let epsg = crs.as_deref().and_then(epsg_from_name);
    Ok(GeoJsonInfo {
        n_features: features.len(),
        geom_types: types,
        bbox,
        crs_declared: crs.is_some(),
        epsg: epsg.or(if crs.is_none() { Some(4326) } else { None }),
        crs_name: crs,
        fields,
        rows: Arc::new(rows),
        geoms: Arc::new(g),
        newline_delimited: nd,
    })
}

impl GeoJsonInfo {
    /// The coordinates are not lon/lat although no CRS is declared.
    pub fn crs_suspect(&self) -> bool {
        !self.crs_declared
            && self
                .bbox
                .map(|b| !crate::proj::looks_geographic(b))
                .unwrap_or(false)
    }
    pub fn field_names(&self) -> Vec<String> {
        self.fields.iter().map(|f| f.0.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_collection() {
        let dir = std::env::temp_dir().join("gb_gj");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.geojson");
        std::fs::write(
            &p,
            r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::32633"}},
            "features":[
             {"type":"Feature","properties":{"id":1,"nome":"A"},"geometry":{"type":"Point","coordinates":[565000,4460000]}},
             {"type":"Feature","properties":{"id":2,"q":3.5},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}}]}"#,
        )
        .unwrap();
        let g = super::read(&p).unwrap();
        assert_eq!(g.n_features, 2);
        assert_eq!(g.epsg, Some(32633));
        assert_eq!(g.fields.len(), 3);
        assert_eq!(g.rows[1][2], "3.5");
        assert_eq!(g.geoms.fid_polys, vec![1]);
    }
}
