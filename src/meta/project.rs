//! Map projects and layer files: QGIS (.qgs, .qgz, .qlr) and ArcGIS Pro (.aprx, .lyrx,
//! .mapx). Lists the layers with their data source, resolved to a file when possible.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::scan::ext_of;

#[derive(Clone, Debug)]
pub struct ProjLayer {
    pub name: String,
    /// vector, raster, mesh, point cloud, table…
    pub kind: String,
    pub provider: String,
    /// Data source as written in the project
    pub source: String,
    /// The file behind the layer (relative paths resolved)
    pub file: Option<PathBuf>,
    /// Layer inside the file (GeoPackage / File GDB)
    pub sublayer: Option<String>,
    pub exists: bool,
    pub crs: Option<String>,
    pub group: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ProjectInfo {
    pub format: String,
    pub title: Option<String>,
    pub crs: Option<String>,
    pub version: Option<String>,
    pub layers: Vec<ProjLayer>,
}

impl ProjectInfo {
    pub fn missing(&self) -> usize {
        self.layers
            .iter()
            .filter(|l| l.file.is_some() && !l.exists)
            .count()
    }
}

const MAX_BYTES: u64 = 200 * 1024 * 1024;

/// Decode %XX escapes of file:// URIs.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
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

fn resolve(base: &Path, p: &str) -> PathBuf {
    let p = p.trim();
    let pb = PathBuf::from(p);
    let absolute = pb.is_absolute()
        || p.starts_with("\\\\")
        || p.starts_with("//")
        || p.get(1..2) == Some(":");
    if absolute {
        pb
    } else {
        let mut r = base.to_path_buf();
        for part in p.split(['/', '\\']) {
            match part {
                "" | "." => {}
                ".." => {
                    r.pop();
                }
                x => r.push(x),
            }
        }
        r
    }
}

/// File and sub-layer of a QGIS data source string.
fn qgis_source(base: &Path, provider: &str, src: &str) -> (Option<PathBuf>, Option<String>) {
    match provider {
        "ogr" | "gdal" | "pdal" | "mdal" => {
            let mut parts = src.split('|');
            let file = parts.next().unwrap_or("").trim();
            if file.is_empty()
                || file.contains("://") && !file.starts_with("file://")
                || file.starts_with("/vsicurl")
            {
                return (None, None);
            }
            let file = file.strip_prefix("file://").unwrap_or(file);
            // GDAL subdataset syntaxes like GPKG:path:table, NETCDF:"path":var
            let file = if let Some(rest) = file.strip_prefix("GPKG:") {
                rest.rsplit_once(':').map(|(a, _)| a).unwrap_or(rest)
            } else {
                file
            };
            let sub = parts.find_map(|p| p.strip_prefix("layername=").map(str::to_string));
            (Some(resolve(base, file)), sub)
        }
        "delimitedtext" | "spatialite" | "virtual" | "gpx" => {
            let s = src.trim_start_matches("dbname=").trim_matches('\'');
            let s = s.strip_prefix("file://").unwrap_or(s);
            let s = s.split('?').next().unwrap_or(s);
            let s = s.split(' ').next().unwrap_or(s).trim_matches('\'');
            if s.is_empty() || s.contains("://") {
                (None, None)
            } else {
                (Some(resolve(base, &percent_decode(s))), None)
            }
        }
        _ => (None, None),
    }
}

fn read_qgs_text(path: &Path) -> Result<String, String> {
    let ext = ext_of(path);
    if ext == "qgz" {
        let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
        let name = (0..z.len())
            .filter_map(|i| z.by_index(i).ok().map(|f| f.name().to_string()))
            .find(|n| n.to_lowercase().ends_with(".qgs"))
            .ok_or("no .qgs inside the .qgz")?;
        let mut s = String::new();
        z.by_name(&name)
            .map_err(|e| e.to_string())?
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        Ok(s)
    } else {
        std::fs::read_to_string(path).map_err(|e| e.to_string())
    }
}

fn qgis(path: &Path) -> Result<ProjectInfo, String> {
    use resvg::usvg::roxmltree::{Document, Node, ParsingOptions};
    let text = read_qgs_text(path)?;
    let opt = ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let doc = Document::parse_with_options(&text, opt)
        .map_err(|e| format!("invalid project XML: {e}"))?;
    let base = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let root = doc.root_element();
    let child_text = |n: Node, tag: &str| -> Option<String> {
        n.children()
            .find(|c| c.has_tag_name(tag))
            .and_then(|c| c.text())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let mut info = ProjectInfo {
        format: match ext_of(path).as_str() {
            "qlr" => "QGIS layer definition".into(),
            "qgz" => "QGIS project (compressed)".into(),
            _ => "QGIS project".into(),
        },
        version: root.attribute("version").map(str::to_string),
        title: root
            .attribute("projectname")
            .map(str::to_string)
            .filter(|s| !s.is_empty())
            .or_else(|| child_text(root, "title")),
        ..Default::default()
    };
    info.crs = root
        .descendants()
        .find(|n| n.has_tag_name("projectCrs"))
        .and_then(|n| n.descendants().find(|c| c.has_tag_name("authid")))
        .and_then(|n| n.text())
        .map(str::to_string);
    // group of each layer id from the layer tree
    let mut groups = std::collections::HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for n in root
        .descendants()
        .filter(|n| n.has_tag_name("layer-tree-layer"))
    {
        if let Some(id) = n.attribute("id") {
            order.push(id.to_string());
            let g = n
                .ancestors()
                .filter(|a| a.has_tag_name("layer-tree-group"))
                .filter_map(|a| a.attribute("name"))
                .find(|s| !s.is_empty());
            if let Some(g) = g {
                groups.insert(id.to_string(), g.to_string());
            }
        }
    }
    let mut layers: Vec<(String, ProjLayer)> = Vec::new();
    for ml in root.descendants().filter(|n| n.has_tag_name("maplayer")) {
        let id = child_text(ml, "id").unwrap_or_default();
        let provider = child_text(ml, "provider").unwrap_or_default();
        let source = child_text(ml, "datasource").unwrap_or_default();
        let (file, sublayer) = qgis_source(&base, &provider, &source);
        let exists = file.as_ref().map(|f| f.exists()).unwrap_or(false);
        layers.push((
            id.clone(),
            ProjLayer {
                name: child_text(ml, "layername").unwrap_or_else(|| "(unnamed)".into()),
                kind: ml.attribute("type").unwrap_or("").to_string(),
                provider,
                source,
                file,
                sublayer,
                exists,
                crs: ml
                    .descendants()
                    .find(|c| c.has_tag_name("authid"))
                    .and_then(|c| c.text())
                    .map(str::to_string),
                group: groups.get(&id).cloned(),
            },
        ));
    }
    // layer-tree order when available
    layers.sort_by_key(|(id, _)| order.iter().position(|o| o == id).unwrap_or(usize::MAX));
    info.layers = layers.into_iter().map(|l| l.1).collect();
    Ok(info)
}

// ---------------------------------------------------------------- ArcGIS Pro (CIM JSON)

fn cim_layers(v: &Value, base: &Path, out: &mut Vec<ProjLayer>) {
    match v {
        Value::Object(o) => {
            let t = o.get("type").and_then(Value::as_str).unwrap_or("");
            if t.starts_with("CIM") && t.ends_with("Layer") && !t.contains("Group") {
                if let Some(name) = o.get("name").and_then(Value::as_str) {
                    let dc = find_key(v, "dataConnection");
                    let (mut src, mut file, mut sub) = (String::new(), None, None);
                    if let Some(dc) = dc {
                        let ws = dc
                            .get("workspaceConnectionString")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let ds = dc.get("dataset").and_then(Value::as_str).unwrap_or("");
                        let fac = dc
                            .get("workspaceFactory")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        src = format!("{ws} · {ds}");
                        if let Some(db) = ws.split(';').find_map(|p| p.strip_prefix("DATABASE=")) {
                            let dir = resolve(base, db);
                            match fac {
                                "FileGDB" | "SQLite" => {
                                    file = Some(dir);
                                    sub = (!ds.is_empty()).then(|| ds.to_string());
                                }
                                _ => {
                                    let p = dir.join(ds);
                                    // shapefiles are referenced without extension
                                    let p = if p.exists() || fac != "Shapefile" {
                                        p
                                    } else {
                                        p.with_extension("shp")
                                    };
                                    file = Some(p);
                                }
                            }
                        }
                    }
                    let exists = file.as_ref().map(|f| f.exists()).unwrap_or(false);
                    out.push(ProjLayer {
                        name: name.to_string(),
                        kind: t
                            .trim_start_matches("CIM")
                            .trim_end_matches("Layer")
                            .to_string(),
                        provider: String::new(),
                        source: src,
                        file,
                        sublayer: sub,
                        exists,
                        crs: None,
                        group: None,
                    });
                    return;
                }
            }
            for x in o.values() {
                cim_layers(x, base, out);
            }
        }
        Value::Array(a) => {
            for x in a {
                cim_layers(x, base, out);
            }
        }
        _ => {}
    }
}

fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(o) => o
            .get(key)
            .or_else(|| o.values().find_map(|x| find_key(x, key))),
        Value::Array(a) => a.iter().find_map(|x| find_key(x, key)),
        _ => None,
    }
}

fn arcgis(path: &Path) -> Result<ProjectInfo, String> {
    let base = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let ext = ext_of(path);
    let mut layers = Vec::new();
    if ext == "aprx" {
        let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut z = zip::ZipArchive::new(f)
            .map_err(|_| "this .aprx is not readable (older binary format?)".to_string())?;
        for i in 0..z.len() {
            let Ok(mut e) = z.by_index(i) else { continue };
            let n = e.name().to_lowercase();
            if !(n.ends_with(".json") || n.ends_with(".mapx") || n.ends_with(".lyrx")) {
                continue;
            }
            let mut s = String::new();
            if e.read_to_string(&mut s).is_ok() {
                if let Ok(v) = serde_json::from_str::<Value>(&s) {
                    cim_layers(&v, &base, &mut layers);
                }
            }
        }
    } else {
        let s = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&s).map_err(|e| format!("invalid JSON: {e}"))?;
        cim_layers(&v, &base, &mut layers);
    }
    // the same layer may appear in several CIM documents
    let mut seen = std::collections::HashSet::new();
    layers.retain(|l| seen.insert((l.name.clone(), l.source.clone())));
    Ok(ProjectInfo {
        format: match ext.as_str() {
            "aprx" => "ArcGIS Pro project",
            "mapx" => "ArcGIS Pro map",
            _ => "ArcGIS Pro layer file",
        }
        .into(),
        layers,
        ..Default::default()
    })
}

pub fn supported(ext: &str) -> bool {
    matches!(ext, "qgs" | "qgz" | "qlr" | "aprx" | "lyrx" | "mapx")
}

pub fn read(path: &Path) -> Result<ProjectInfo, String> {
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > MAX_BYTES {
        return Err("project file too large".into());
    }
    match ext_of(path).as_str() {
        "qgs" | "qgz" | "qlr" => qgis(path),
        "aprx" | "lyrx" | "mapx" => arcgis(path),
        e => Err(format!(".{e} projects are not supported")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qgs_layers() {
        let d = std::env::temp_dir().join("gb_proj");
        std::fs::create_dir_all(d.join("data")).unwrap();
        std::fs::write(d.join("data/faglie.gpkg"), b"x").unwrap();
        let qgs = r#"<!DOCTYPE qgis PUBLIC 'http://mrcc.com/qgis.dtd' 'SYSTEM'>
        <qgis projectname="Val d'Agri" version="3.34.0">
          <projectCrs><spatialrefsys><authid>EPSG:32633</authid></spatialrefsys></projectCrs>
          <layer-tree-group><layer-tree-group name="Geologia">
            <layer-tree-layer id="L2" name="Faglie"/></layer-tree-group>
            <layer-tree-layer id="L1" name="DEM"/></layer-tree-group>
          <projectlayers>
            <maplayer type="raster"><id>L1</id><datasource>./data/dem.tif</datasource><layername>DEM</layername><provider>gdal</provider></maplayer>
            <maplayer type="vector"><id>L2</id><datasource>./data/faglie.gpkg|layername=faglie</datasource><layername>Faglie</layername><provider encoding="UTF-8">ogr</provider></maplayer>
            <maplayer type="vector"><id>L3</id><datasource>dbname='geo' host=db port=5432</datasource><layername>PG</layername><provider>postgres</provider></maplayer>
          </projectlayers></qgis>"#;
        let p = d.join("t.qgs");
        std::fs::write(&p, qgs).unwrap();
        let i = read(&p).unwrap();
        assert_eq!(i.title.as_deref(), Some("Val d'Agri"));
        assert_eq!(i.crs.as_deref(), Some("EPSG:32633"));
        assert_eq!(i.layers.len(), 3);
        assert_eq!(i.layers[0].name, "Faglie");
        assert_eq!(i.layers[0].group.as_deref(), Some("Geologia"));
        assert_eq!(i.layers[0].sublayer.as_deref(), Some("faglie"));
        assert!(i.layers[0].exists);
        assert!(!i.layers[1].exists);
        assert!(i.layers[2].file.is_none());
    }

    #[test]
    fn cim_json() {
        let v: Value = serde_json::from_str(r#"{"type":"CIMLayerDocument","layerDefinitions":[
            {"type":"CIMFeatureLayer","name":"Faults","featureTable":{"type":"CIMFeatureTable",
              "dataConnection":{"type":"CIMStandardDataConnection","workspaceConnectionString":"DATABASE=..\\data\\geo.gdb",
              "workspaceFactory":"FileGDB","dataset":"faults","datasetType":"esriDTFeatureClass"}}}]}"#).unwrap();
        let mut out = Vec::new();
        cim_layers(&v, Path::new("/prj/maps"), &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].sublayer.as_deref(), Some("faults"));
        assert!(out[0].file.as_ref().unwrap().ends_with("data/geo.gdb"));
    }
}
