//! GeoPackage / SQLite reader using the bundled SQLite (read-only).

use std::path::Path;

use rusqlite::{types::ValueRef, Connection, OpenFlags};

#[derive(Clone, Debug)]
pub struct GpkgLayer {
    pub name: String,
    pub data_type: String,
    pub geom_col: Option<String>,
    pub geom_type: Option<String>,
    pub srs: Option<String>,
    pub srs_code: Option<u32>,
    pub srs_def: Option<String>,
    pub n_rows: Option<i64>,
    pub bbox: Option<[f64; 4]>,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct GpkgInfo {
    pub is_gpkg: bool,
    pub layers: Vec<GpkgLayer>,
}

#[derive(Clone, Debug)]
pub struct TablePreview {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

fn open(path: &Path) -> rusqlite::Result<Connection> {
    let c = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    c.busy_timeout(std::time::Duration::from_secs(2))?;
    Ok(c)
}

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

pub fn read(path: &Path, count_rows: bool) -> Result<GpkgInfo, String> {
    let c = open(path).map_err(|e| e.to_string())?;
    let has_contents: bool = c
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='gpkg_contents'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .map_err(|e| e.to_string())?
        > 0;

    let mut layers = Vec::new();
    if has_contents {
        let sql = "SELECT c.table_name, c.data_type, c.min_x, c.min_y, c.max_x, c.max_y, \
                   g.column_name, g.geometry_type_name, s.srs_name, s.organization, s.organization_coordsys_id, s.definition \
                   FROM gpkg_contents c \
                   LEFT JOIN gpkg_geometry_columns g ON g.table_name = c.table_name \
                   LEFT JOIN gpkg_spatial_ref_sys s ON s.srs_id = c.srs_id \
                   ORDER BY c.table_name COLLATE NOCASE";
        let mut st = c.prepare(sql).map_err(|e| e.to_string())?;
        let rows = st
            .query_map([], |r| {
                let bb: [Option<f64>; 4] = [r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?];
                let srs_name: Option<String> = r.get(8)?;
                let org: Option<String> = r.get(9)?;
                let code: Option<i64> = r.get(10)?;
                let srs = match (org, code, srs_name) {
                    (Some(o), Some(c), Some(n)) if c > 0 => {
                        Some(format!("{}:{} – {}", o.to_uppercase(), c, n))
                    }
                    (Some(o), Some(c), None) if c > 0 => {
                        Some(format!("{}:{}", o.to_uppercase(), c))
                    }
                    (_, _, Some(n)) => Some(n),
                    _ => None,
                };
                let def: Option<String> = r.get(11).ok().flatten();
                Ok(GpkgLayer {
                    srs_code: code.filter(|c| *c > 0).map(|c| c as u32),
                    srs_def: def.filter(|d| d.len() > 20),
                    name: r.get(0)?,
                    data_type: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    geom_col: r.get(6)?,
                    geom_type: r.get(7)?,
                    srs,
                    n_rows: None,
                    bbox: if bb.iter().all(|v| v.is_some()) {
                        Some([
                            bb[0].unwrap(),
                            bb[1].unwrap(),
                            bb[2].unwrap(),
                            bb[3].unwrap(),
                        ])
                    } else {
                        None
                    },
                })
            })
            .map_err(|e| e.to_string())?;
        for l in rows.flatten() {
            layers.push(l);
        }
    } else {
        // Plain SQLite: list user tables.
        let mut st = c
            .prepare(
                "SELECT name FROM sqlite_master WHERE type IN ('table','view') \
                 AND name NOT LIKE 'sqlite_%' ORDER BY name COLLATE NOCASE",
            )
            .map_err(|e| e.to_string())?;
        let names = st
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for n in names.flatten() {
            layers.push(GpkgLayer {
                name: n,
                data_type: "table".into(),
                geom_col: None,
                geom_type: None,
                srs: None,
                srs_code: None,
                srs_def: None,
                n_rows: None,
                bbox: None,
            });
        }
    }

    if count_rows {
        for l in layers.iter_mut() {
            if l.data_type == "tiles" || l.data_type == "2d-gridded-coverage" {
                continue;
            }
            let q = format!("SELECT count(*) FROM {}", quote_ident(&l.name));
            l.n_rows = c.query_row(&q, [], |r| r.get(0)).ok();
        }
    }
    Ok(GpkgInfo {
        is_gpkg: has_contents,
        layers,
    })
}

pub fn preview(
    path: &Path,
    table: &str,
    skip_col: Option<&str>,
    limit: usize,
) -> Result<TablePreview, String> {
    let c = open(path).map_err(|e| e.to_string())?;
    let mut cols = Vec::new();
    {
        let mut st = c
            .prepare(&format!("PRAGMA table_info({})", quote_ident(table)))
            .map_err(|e| e.to_string())?;
        let it = st
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| e.to_string())?;
        for n in it.flatten() {
            if Some(n.as_str()) != skip_col {
                cols.push(n);
            }
        }
    }
    if cols.is_empty() {
        return Ok(TablePreview {
            columns: vec![],
            rows: vec![],
        });
    }
    let sel = cols
        .iter()
        .map(|c| quote_ident(c))
        .collect::<Vec<_>>()
        .join(", ");
    let q = format!("SELECT {sel} FROM {} LIMIT {limit}", quote_ident(table));
    let mut st = c.prepare(&q).map_err(|e| e.to_string())?;
    let n = cols.len();
    let mut out = Vec::new();
    let mut rows = st.query([]).map_err(|e| e.to_string())?;
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        let mut row = Vec::with_capacity(n);
        for i in 0..n {
            let v = match r.get_ref(i) {
                Ok(ValueRef::Null) => String::new(),
                Ok(ValueRef::Integer(v)) => v.to_string(),
                Ok(ValueRef::Real(v)) => v.to_string(),
                Ok(ValueRef::Text(t)) => String::from_utf8_lossy(t).into_owned(),
                Ok(ValueRef::Blob(b)) => format!("<blob {} B>", b.len()),
                Err(_) => "?".into(),
            };
            row.push(v);
        }
        out.push(row);
    }
    Ok(TablePreview {
        columns: cols,
        rows: out,
    })
}

fn value_string(v: rusqlite::Result<ValueRef<'_>>) -> String {
    match v {
        Ok(ValueRef::Null) => String::new(),
        Ok(ValueRef::Integer(v)) => v.to_string(),
        Ok(ValueRef::Real(v)) => v.to_string(),
        Ok(ValueRef::Text(t)) => String::from_utf8_lossy(t).into_owned(),
        Ok(ValueRef::Blob(b)) => format!("<blob {} B>", b.len()),
        Err(_) => "?".into(),
    }
}

/// Stream rows of a table (all columns except `skip_col`) as strings, in table order.
pub fn for_each_row(
    path: &Path,
    table: &str,
    skip_col: Option<&str>,
    offset: u64,
    limit: u64,
    mut f: impl FnMut(&[String], &[String]) -> bool,
) -> Result<Vec<String>, String> {
    let c = open(path).map_err(|e| e.to_string())?;
    let q = format!(
        "SELECT * FROM {} LIMIT {} OFFSET {offset}",
        quote_ident(table),
        limit.min(i64::MAX as u64)
    );
    let mut st = c.prepare(&q).map_err(|e| e.to_string())?;
    let all: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    let keep: Vec<usize> = (0..all.len())
        .filter(|&i| Some(all[i].as_str()) != skip_col)
        .collect();
    let names: Vec<String> = keep.iter().map(|&i| all[i].clone()).collect();
    let mut rows = st.query([]).map_err(|e| e.to_string())?;
    let mut row = Vec::with_capacity(keep.len());
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        row.clear();
        for &i in &keep {
            row.push(value_string(r.get_ref(i)));
        }
        if !f(&names, &row) {
            break;
        }
    }
    Ok(names)
}
