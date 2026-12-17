//! Export of attribute tables (dBase / shapefile, GeoPackage layer, Parquet) to CSV,
//! optionally with X / Y columns for point layers.

use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::record::Field;

use super::preview::Geoms;

#[derive(Clone, Debug)]
pub enum Source {
    Dbf {
        dbf: PathBuf,
        cpg: Option<String>,
        /// .shp to read point coordinates from
        shp: Option<PathBuf>,
    },
    Gpkg {
        path: PathBuf,
        layer: String,
        geom_col: Option<String>,
    },
    Parquet {
        path: PathBuf,
        geo: Vec<(String, String)>, // (column, encoding)
    },
    /// In-memory table (GeoJSON), with the geometries for X / Y
    Rows {
        names: std::sync::Arc<Vec<String>>,
        rows: std::sync::Arc<Vec<Vec<String>>>,
        geoms: std::sync::Arc<Geoms>,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Opts {
    pub delim: char,
    pub bom: bool,
    pub xy: bool,
}

struct Csv {
    w: BufWriter<File>,
    d: char,
}

impl Csv {
    fn row<S: AsRef<str>>(&mut self, cells: &[S]) -> std::io::Result<()> {
        for (i, c) in cells.iter().enumerate() {
            if i > 0 {
                write!(self.w, "{}", self.d)?;
            }
            let c = c.as_ref();
            if c.contains(self.d) || c.contains('"') || c.contains('\n') || c.contains('\r') {
                write!(self.w, "\"{}\"", c.replace('"', "\"\""))?;
            } else {
                self.w.write_all(c.as_bytes())?;
            }
        }
        self.w.write_all(b"\r\n")
    }
}

fn single_point(g: &Geoms) -> Option<(f64, f64)> {
    (g.points.len() == 1 && g.lines.is_empty() && g.polys.is_empty()).then(|| g.points[0])
}

fn xy_cells(p: Option<(f64, f64)>) -> [String; 2] {
    match p {
        Some((x, y)) if x.is_finite() && y.is_finite() => [format!("{x}"), format!("{y}")],
        _ => [String::new(), String::new()],
    }
}

/// Sequential reader of shapefile point records (None for other shapes).
struct ShpPoints {
    f: std::io::BufReader<File>,
    next: u64,
}

impl ShpPoints {
    fn open(p: &Path) -> Option<Self> {
        let mut f = std::io::BufReader::new(File::open(p).ok()?);
        f.seek(SeekFrom::Start(100)).ok()?;
        Some(Self { f, next: 0 })
    }
    fn read_one(&mut self) -> Option<Option<(f64, f64)>> {
        let mut h = [0u8; 8];
        self.f.read_exact(&mut h).ok()?;
        let len = u32::from_be_bytes(h[4..8].try_into().unwrap()) as usize * 2;
        let mut c = vec![0u8; len];
        self.f.read_exact(&mut c).ok()?;
        self.next += 1;
        if len >= 20 {
            let t = i32::from_le_bytes(c[0..4].try_into().unwrap());
            if matches!(t, 1 | 11 | 21) {
                let x = f64::from_le_bytes(c[4..12].try_into().unwrap());
                let y = f64::from_le_bytes(c[12..20].try_into().unwrap());
                return Some(Some((x, y)));
            }
        }
        Some(None)
    }
    /// Coordinates of record `idx` (records are read in order).
    fn at(&mut self, idx: u64) -> Option<(f64, f64)> {
        let mut last = None;
        while self.next <= idx {
            last = self.read_one()?;
        }
        last
    }
}

/// Write the table to `out` (through a temporary file). Returns the number of rows.
pub fn to_csv(src: &Source, out: &Path, o: Opts, rows: &AtomicU64) -> Result<u64, String> {
    let tmp = out.with_extension("csv.partial");
    let r = write_csv(src, &tmp, o, rows);
    match r {
        Ok(n) => {
            std::fs::rename(&tmp, out).map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                e.to_string()
            })?;
            Ok(n)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn write_csv(src: &Source, path: &Path, o: Opts, rows: &AtomicU64) -> Result<u64, String> {
    let f = File::create(path).map_err(|e| e.to_string())?;
    let mut w = Csv {
        w: BufWriter::with_capacity(1 << 20, f),
        d: o.delim,
    };
    if o.bom {
        w.w.write_all(b"\xEF\xBB\xBF").map_err(|e| e.to_string())?;
    }
    let io = |e: std::io::Error| e.to_string();
    let mut n = 0u64;
    match src {
        Source::Dbf { dbf, cpg, shp } => {
            let (fields, _) =
                super::shp::dbf_for_each(dbf, cpg.as_deref(), 0, 0, false, |_, _| true)?;
            let mut pts = if o.xy {
                shp.as_deref().and_then(ShpPoints::open)
            } else {
                None
            };
            let mut header: Vec<String> = fields.into_iter().map(|f| f.name).collect();
            if pts.is_some() {
                header.push("X".into());
                header.push("Y".into());
            }
            w.row(&header).map_err(io)?;
            let mut err = None;
            super::shp::dbf_for_each(dbf, cpg.as_deref(), 0, u64::MAX, false, |idx, r| {
                let mut cells: Vec<String> = r.to_vec();
                if let Some(p) = pts.as_mut() {
                    cells.extend(xy_cells(p.at(idx)));
                }
                if let Err(e) = w.row(&cells) {
                    err = Some(e.to_string());
                    return false;
                }
                n += 1;
                rows.store(n, Ordering::Relaxed);
                true
            })?;
            if let Some(e) = err {
                return Err(e);
            }
        }
        Source::Gpkg {
            path: gp,
            layer,
            geom_col,
        } => {
            let c = rusqlite::Connection::open_with_flags(
                gp,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(|e| e.to_string())?;
            let q = format!("SELECT * FROM \"{}\"", layer.replace('"', "\"\""));
            let mut st = c.prepare(&q).map_err(|e| e.to_string())?;
            let names: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
            let gi = geom_col
                .as_ref()
                .and_then(|g| names.iter().position(|n| n == g));
            let keep: Vec<usize> = (0..names.len()).filter(|i| Some(*i) != gi).collect();
            let mut header: Vec<String> = keep.iter().map(|&i| names[i].clone()).collect();
            let xy = o.xy && gi.is_some();
            if xy {
                header.push("X".into());
                header.push("Y".into());
            }
            w.row(&header).map_err(io)?;
            let mut it = st.query([]).map_err(|e| e.to_string())?;
            let mut cells = Vec::with_capacity(header.len());
            while let Some(r) = it.next().map_err(|e| e.to_string())? {
                cells.clear();
                for &i in &keep {
                    cells.push(sql_value(r.get_ref(i)));
                }
                if let (true, Some(g)) = (xy, gi) {
                    let p = match r.get_ref(g) {
                        Ok(rusqlite::types::ValueRef::Blob(b)) => {
                            let mut gm = Geoms::default();
                            super::preview::parse_gpkg_blob(b, &mut gm);
                            single_point(&gm)
                        }
                        _ => None,
                    };
                    cells.extend(xy_cells(p));
                }
                w.row(&cells).map_err(io)?;
                n += 1;
                rows.store(n, Ordering::Relaxed);
            }
        }
        Source::Rows {
            names,
            rows: tbl,
            geoms,
        } => {
            let mut header: Vec<String> = names.to_vec();
            // single point per feature -> coordinates
            let mut pt: Vec<Option<(f64, f64)>> = vec![None; tbl.len()];
            let mut multi = vec![false; tbl.len()];
            if o.xy {
                for (p, f) in geoms.points.iter().zip(&geoms.fid_pts) {
                    let f = *f as usize;
                    if f < pt.len() {
                        if pt[f].is_some() {
                            multi[f] = true;
                        }
                        pt[f] = Some(*p);
                    }
                }
                for f in geoms.fid_lines.iter().chain(&geoms.fid_polys) {
                    if let Some(m) = multi.get_mut(*f as usize) {
                        *m = true;
                    }
                }
                header.push("X".into());
                header.push("Y".into());
            }
            w.row(&header).map_err(io)?;
            for (i, r) in tbl.iter().enumerate() {
                let mut cells = r.clone();
                if o.xy {
                    cells.extend(xy_cells(if multi[i] { None } else { pt[i] }));
                }
                w.row(&cells).map_err(io)?;
                n += 1;
                rows.store(n, Ordering::Relaxed);
            }
        }
        Source::Parquet { path: pp, geo } => {
            let f = File::open(pp).map_err(|e| e.to_string())?;
            let rd = SerializedFileReader::new(f).map_err(|e| e.to_string())?;
            let iter = rd.get_row_iter(None).map_err(|e| e.to_string())?;
            let geo_names: Vec<&String> = geo.iter().map(|g| &g.0).collect();
            let xy = o.xy && !geo.is_empty();
            let mut header_done = false;
            let mut cells = Vec::new();
            for row in iter {
                let row = row.map_err(|e| e.to_string())?;
                if !header_done {
                    let mut h: Vec<String> = row
                        .get_column_iter()
                        .filter(|(n, _)| !geo_names.contains(n))
                        .map(|(n, _)| n.clone())
                        .collect();
                    if xy {
                        h.push("X".into());
                        h.push("Y".into());
                    }
                    w.row(&h).map_err(io)?;
                    header_done = true;
                }
                cells.clear();
                let mut p = None;
                for (name, fld) in row.get_column_iter() {
                    if let Some(g) = geo.iter().find(|g| &g.0 == name) {
                        if xy && Some(g) == geo.first() {
                            let mut gm = Geoms::default();
                            match fld {
                                Field::Bytes(b) => {
                                    super::preview::parse_gpkg_blob(b.data(), &mut gm);
                                }
                                Field::Null => {}
                                other => super::parquet::geoarrow_into(other, &g.1, &mut gm),
                            }
                            p = single_point(&gm);
                        }
                        continue;
                    }
                    cells.push(match fld {
                        Field::Null => String::new(),
                        Field::Bytes(b) => format!("<{} bytes>", b.len()),
                        other => super::parquet::field_to_string(other),
                    });
                }
                if xy {
                    cells.extend(xy_cells(p));
                }
                w.row(&cells).map_err(io)?;
                n += 1;
                rows.store(n, Ordering::Relaxed);
            }
        }
    }
    w.w.flush().map_err(io)?;
    Ok(n)
}

fn sql_value(v: rusqlite::Result<rusqlite::types::ValueRef<'_>>) -> String {
    use rusqlite::types::ValueRef;
    match v {
        Ok(ValueRef::Null) => String::new(),
        Ok(ValueRef::Integer(v)) => v.to_string(),
        Ok(ValueRef::Real(v)) => v.to_string(),
        Ok(ValueRef::Text(t)) => String::from_utf8_lossy(t).into_owned(),
        Ok(ValueRef::Blob(b)) => format!("<blob {} B>", b.len()),
        Err(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_samples() {
        let Ok(d) = std::env::var("CARTELLA_SAMPLES") else {
            return;
        };
        let d = PathBuf::from(d);
        let rows = AtomicU64::new(0);
        let o = Opts {
            delim: ';',
            bom: true,
            xy: true,
        };
        let out = std::env::temp_dir().join("gb_shp.csv");
        let n = to_csv(
            &Source::Dbf {
                dbf: d.join("Pozzi_Basilicata.dbf"),
                cpg: None,
                shp: Some(d.join("Pozzi_Basilicata.shp")),
            },
            &out,
            o,
            &rows,
        )
        .unwrap();
        assert!(n > 0);
        let out2 = std::env::temp_dir().join("gb_gpkg.csv");
        let n2 = to_csv(
            &Source::Gpkg {
                path: d.join("rilievi.gpkg"),
                layer: "campioni".into(),
                geom_col: Some("geom".into()),
            },
            &out2,
            o,
            &rows,
        )
        .unwrap();
        assert!(n2 > 0);
    }
}
