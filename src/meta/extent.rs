//! Extent, CRS and a one-line description of a dataset, taken from the metadata
//! already read by `load` (no preview rendering). Used by the dataset search.

use super::{Details, RasterInfo};
use crate::proj::{self, Proj};
use crate::scan::Item;

#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub epsg: Option<u32>,
    pub crs_name: Option<String>,
    /// Extent in the dataset's own coordinates: xmin, ymin, xmax, ymax
    pub bbox: Option<[f64; 4]>,
    /// Extent in longitude / latitude (WGS 84, approximate)
    pub ll: Option<[f64; 4]>,
    /// Geometry, counts, raster size…
    pub info: String,
}

impl Summary {
    pub fn crs_label(&self) -> String {
        match (self.epsg, &self.crs_name) {
            (Some(c), Some(n)) => format!("EPSG:{c} · {n}"),
            (Some(c), None) => format!("EPSG:{c}"),
            (None, Some(n)) => n.clone(),
            (None, None) => String::new(),
        }
    }
}

fn union(a: Option<[f64; 4]>, b: [f64; 4]) -> [f64; 4] {
    match a {
        None => b,
        Some(a) => [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
    }
}

fn int(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Native extent of a raster from its georeferencing (no pixel is read).
pub fn raster_bbox(r: &RasterInfo) -> Option<[f64; 4]> {
    if let Some(t) = &r.tiff {
        let (w, h) = (t.width as f64, t.height as f64);
        if let (Some(ps), Some(tp)) = (t.pixel_scale, t.tiepoint) {
            let x0 = tp[3] - tp[0] * ps[0];
            let y1 = tp[4] + tp[1] * ps[1];
            return Some([x0, y1 - h * ps[1], x0 + w * ps[0], y1]);
        }
        if t.gcps.len() >= 3 {
            let mut b: Option<[f64; 4]> = None;
            for g in &t.gcps {
                b = Some(union(b, [g[3], g[4], g[3], g[4]]));
            }
            return b;
        }
        if let Some(wf) = r.world_file {
            let x0 = wf[4] - wf[0] / 2.0;
            let y1 = wf[5] - wf[3] / 2.0;
            return Some([x0, y1 + h * wf[3], x0 + w * wf[0], y1]);
        }
        return None;
    }
    if let Some(h) = &r.hfa {
        return h.bbox();
    }
    if let Some(m) = &r.mosaic {
        return Some(m.bbox());
    }
    // ESRI ASCII grid header
    let g = |k: &str| {
        r.ascii_header
            .iter()
            .find(|(a, _)| a == k)
            .and_then(|(_, v)| v.parse::<f64>().ok())
    };
    let (nc, nr, cell) = (g("ncols")?, g("nrows")?, g("cellsize")?);
    let (x0, y0) = match (g("xllcorner"), g("yllcorner")) {
        (Some(x), Some(y)) => (x, y),
        _ => (g("xllcenter")? - cell / 2.0, g("yllcenter")? - cell / 2.0),
    };
    Some([x0, y0, x0 + nc * cell, y0 + nr * cell])
}

/// Summary of a dataset from its loaded metadata.
pub fn of(item: &Item, d: &Details) -> Summary {
    let mut s = Summary::default();
    let mut p: Option<Proj> = None;
    let prj = || {
        item.sidecars
            .iter()
            .find(|s| s.name.to_lowercase().ends_with(".prj"))
            .and_then(|s| std::fs::read_to_string(&s.path).ok())
    };
    match d {
        Details::Shapefile(sh) => {
            if let Some(c) = &sh.crs {
                s.epsg = c.epsg;
                s.crs_name = Some(c.name.clone());
                p = proj::from_wkt(&c.wkt, c.epsg);
            }
            s.bbox = sh.bbox;
            s.info = match sh.n_features {
                Some(n) => format!("{} · {} features", sh.geom_type, int(n)),
                None => sh.geom_type.clone(),
            };
        }
        Details::GeoPackage(g) => {
            let feats: Vec<_> = g
                .layers
                .iter()
                .filter(|l| l.geom_col.is_some())
                .filter(|l| item.sub.as_ref().map(|n| n == &l.name).unwrap_or(true))
                .collect();
            if let Some(l) = feats.first() {
                s.epsg = l.srs_code;
                s.crs_name = l
                    .srs
                    .as_ref()
                    .map(|x| x.split(" – ").nth(1).unwrap_or(x).to_string());
                p = l.srs_code.and_then(proj::from_epsg).or_else(|| {
                    l.srs_def
                        .as_deref()
                        .and_then(|w| proj::from_wkt(w, l.srs_code))
                });
                for l2 in feats.iter().filter(|x| x.srs_code == l.srs_code) {
                    if let Some(b) = l2.bbox {
                        s.bbox = Some(union(s.bbox, b));
                    }
                }
            }
            let tot: i64 = feats.iter().filter_map(|l| l.n_rows).sum();
            s.info = if item.sub.is_some() {
                let gt = feats
                    .first()
                    .and_then(|l| l.geom_type.clone())
                    .unwrap_or_default();
                format!("{gt} · {} features", int(tot.max(0) as u64))
            } else {
                format!(
                    "{} layers ({} with geometry) · {} features",
                    g.layers.len(),
                    feats.len(),
                    int(tot.max(0) as u64)
                )
            };
        }
        Details::Raster(r) => {
            let tiff_epsg = r.tiff.as_ref().and_then(|t| t.epsg);
            if let Some(c) = tiff_epsg {
                s.epsg = Some(c);
                s.crs_name = super::crs::epsg_name(c)
                    .or_else(|| r.tiff.as_ref().and_then(|t| t.citation.clone()));
                p = proj::from_epsg(c);
            } else if let Some(c) = &r.crs {
                s.epsg = c.epsg;
                s.crs_name = Some(c.name.clone());
                p = proj::from_wkt(&c.wkt, c.epsg);
            }
            if p.is_none() {
                p = prj().and_then(|w| proj::from_wkt(&w, None));
            }
            s.bbox = raster_bbox(r);
            if let Some(t) = &r.tiff {
                let dt = super::tiff::data_type_name(
                    t.bits.first().copied().unwrap_or(8),
                    t.sample_format,
                );
                s.info = format!(
                    "{} × {} · {} band(s) · {dt}",
                    int(t.width),
                    int(t.height),
                    t.bands
                );
                if let Some(ps) = t.pixel_scale {
                    s.info.push_str(&format!(" · pixel {}", short(ps[0])));
                }
            } else if let Some(m) = &r.mosaic {
                s.info = format!(
                    "{} × {} · mosaic of {} · pixel {}",
                    int(m.width as u64),
                    int(m.height as u64),
                    m.sources.len(),
                    short(m.res_x)
                );
            } else if let Some(h) = &r.hfa {
                let b0 = &h.bands[0];
                s.info = format!(
                    "{} × {} · {} band(s) · {}",
                    int(h.width() as u64),
                    int(h.height() as u64),
                    h.bands.len(),
                    b0.pixel_type.name()
                );
                if let Some(t) = h.transform() {
                    s.info.push_str(&format!(" · pixel {}", short(t[1])));
                }
            } else {
                s.info = r.format.clone();
            }
        }
        Details::Parquet(pq) => {
            if let Some(gc) = pq.primary_geo() {
                s.epsg = gc.epsg.or(if gc.crs_missing { None } else { Some(4326) });
                s.crs_name = gc.crs_name.clone().or_else(|| {
                    (gc.epsg.is_none() && !gc.crs_missing).then(|| "WGS 84 (CRS84)".to_string())
                });
                p = gc
                    .epsg
                    .and_then(proj::from_epsg)
                    .or_else(|| {
                        gc.crs_wkt_or_json
                            .as_deref()
                            .filter(|x| x.contains('['))
                            .and_then(|w| proj::from_wkt(w, None))
                    })
                    .or((gc.epsg.is_none() && !gc.crs_missing).then_some(Proj::Geographic));
                s.bbox = gc.bbox;
                s.info = join(&[gc.geom_types.join(", "), format!("{} rows", int(pq.n_rows.max(0) as u64))]);
            } else {
                s.info = format!("Table · {} rows", int(pq.n_rows.max(0) as u64));
            }
        }
        Details::GeoJson(gj) => {
            if gj.crs_suspect() {
                s.crs_name = Some("Missing (coordinates are not lon/lat)".into());
            } else if gj.crs_declared {
                s.epsg = gj.epsg;
                s.crs_name = gj.crs_name.clone();
                p = gj.epsg.and_then(proj::from_epsg);
            } else {
                s.epsg = Some(4326);
                s.crs_name = Some("WGS 84".into());
                p = Some(Proj::Geographic);
            }
            s.bbox = gj.bbox;
            s.info = join(&[gj.geom_types.join(", "), format!("{} features", int(gj.n_features as u64))]);
        }
        Details::Xyz(x) => {
            p = prj().and_then(|w| proj::from_wkt(&w, None));
            s.bbox = Some(x.bbox);
            s.info = match &x.grid {
                Some(_) => format!("{} points · regular grid", int(x.n)),
                None => format!("{} points", int(x.n)),
            };
        }
        Details::Lidar(l) => {
            s.bbox = Some([l.bbox[0], l.bbox[1], l.bbox[3], l.bbox[4]]);
            s.info = format!("LiDAR · {} points", int(l.n_points));
        }
        Details::Text(t) => {
            if let (Some(c), Some(dl)) = (&t.coords, t.delim) {
                if let Ok(pts) = super::text::read_coord_points(&item.path, dl, c, super::xyz::MAX_POINTS) {
                    if !pts.pts.is_empty() {
                        let (bb, _) = super::xyz::bbox(&pts.pts);
                        s.bbox = Some(bb);
                        s.info = format!(
                            "{}{} points ({} / {})",
                            if pts.truncated { "≥ " } else { "" },
                            int(pts.pts.len() as u64),
                            c.names.0.trim(),
                            c.names.1.trim()
                        );
                    }
                }
                p = if c.lonlat {
                    s.epsg = Some(4326);
                    s.crs_name = Some("WGS 84 (lon / lat columns)".into());
                    Some(Proj::Geographic)
                } else {
                    prj().and_then(|w| proj::from_wkt(&w, None))
                };
            }
            if s.info.is_empty() {
                s.info = format!("Text · {}", t.encoding);
            }
        }
        Details::Segy(sg) => {
            s.info = match sg.n_traces {
                Some(n) => format!("{} traces · {} samples", int(n), sg.samples_per_trace),
                None => format!("{} samples per trace", sg.samples_per_trace),
            };
        }
        Details::Project(pr) => {
            s.info = format!("{} layers", pr.layers.len());
            let miss = pr.missing();
            if miss > 0 {
                s.info.push_str(&format!(" · {miss} missing sources"));
            }
            if let Some(c) = &pr.crs {
                s.crs_name = Some(c.clone());
            }
        }
        Details::Dbf(db) => {
            s.info = format!("{} records · {} fields", int(db.n_records as u64), db.fields.len());
        }
        Details::Pdf(pd) => s.info = format!("{} page(s)", pd.pages),
        Details::Error(e) => s.info = format!("Not readable: {e}"),
        _ => {}
    }
    if s.crs_name.is_none() {
        if let Some(c) = s.epsg {
            s.crs_name = super::crs::epsg_name(c);
        }
    }
    if let Some(b) = s.bbox.filter(|b| b.iter().all(|v| v.is_finite())) {
        let p = p.or_else(|| proj::looks_geographic(b).then_some(Proj::Geographic));
        if let Some(p) = p {
            if let Some(mut ll) = proj::bbox_to_ll(&p, b) {
                if ll[0] > 180.0 {
                    ll[0] -= 360.0;
                    ll[2] -= 360.0;
                }
                s.ll = Some(ll);
            }
        }
    } else {
        s.bbox = None;
    }
    s
}

fn join(parts: &[String]) -> String {
    parts
        .iter()
        .filter(|p| !p.trim().is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn short(v: f64) -> String {
    let t = format!("{v:.6}");
    let t = t.trim_end_matches('0').trim_end_matches('.');
    t.to_string()
}

/// Spatial relation used to filter by bounding box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Relation {
    #[default]
    Intersects,
    Within,
}

pub fn matches(ll: [f64; 4], q: [f64; 4], rel: Relation) -> bool {
    match rel {
        Relation::Intersects => ll[0] <= q[2] && ll[2] >= q[0] && ll[1] <= q[3] && ll[3] >= q[1],
        Relation::Within => ll[0] >= q[0] && ll[2] <= q[2] && ll[1] >= q[1] && ll[3] <= q[3],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bbox_relations() {
        let q = [10.0, 40.0, 12.0, 42.0];
        assert!(matches([11.0, 41.0, 11.5, 41.5], q, Relation::Within));
        assert!(matches([11.0, 41.0, 13.0, 43.0], q, Relation::Intersects));
        assert!(!matches([11.0, 41.0, 13.0, 43.0], q, Relation::Within));
        assert!(!matches([13.0, 41.0, 14.0, 43.0], q, Relation::Intersects));
    }

    #[test]
    fn ascii_grid_extent() {
        let r = RasterInfo {
            format: "ESRI ASCII Grid".into(),
            tiff: None,
            hfa: None,
            mosaic: None,
            ascii_header: vec![
                ("ncols".into(), "10".into()),
                ("nrows".into(), "5".into()),
                ("xllcorner".into(), "100".into()),
                ("yllcorner".into(), "200".into()),
                ("cellsize".into(), "2".into()),
            ],
            world_file: None,
            crs: None,
        };
        assert_eq!(raster_bbox(&r), Some([100.0, 200.0, 120.0, 210.0]));
    }
}
