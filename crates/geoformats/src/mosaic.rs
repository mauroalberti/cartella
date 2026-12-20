//! Virtual raster mosaics.
//!
//! A [`Mosaic`] puts single-band rasters that share CRS and pixel size on one grid,
//! without copying any pixel: windows of it are rendered on demand from the source
//! files (any window, any resolution). It is the same model as a GDAL VRT mosaic, and
//! it can be written as one ([`Mosaic::to_vrt`]) or read from one ([`Mosaic::from_vrt`]).
//!
//! Sources whose pixels are not on a common grid (each tile with its own fractional
//! origin, as after a reprojection) are placed on a grid aligned to multiples of the
//! pixel size and resampled (bilinear) when read; where sources overlap, the later one
//! wins, and NoData never hides valid data underneath.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// One input raster, as placed in the mosaic.
#[derive(Clone, Debug)]
pub struct Source {
    pub path: PathBuf,
    /// Window of the file that is used: column / row offset and size (normally the
    /// whole image: 0, 0, width, height)
    pub col0: usize,
    pub row0: usize,
    pub width: usize,
    pub height: usize,
    /// Upper-left corner and pixel size of the window, in map units
    pub x0: f64,
    pub y1: f64,
    pub res_x: f64,
    pub res_y: f64,
    pub nodata: Option<f64>,
    /// GDAL data type name (Byte, Int16, UInt16, Int32, UInt32, Float32, Float64)
    pub data_type: String,
    pub epsg: Option<u32>,
    pub wkt: Option<String>,
}

impl Source {
    pub fn bbox(&self) -> [f64; 4] {
        [
            self.x0,
            self.y1 - self.height as f64 * self.res_y,
            self.x0 + self.width as f64 * self.res_x,
            self.y1,
        ]
    }
}

#[derive(Clone, Debug)]
pub struct Mosaic {
    pub width: usize,
    pub height: usize,
    pub x0: f64,
    pub y1: f64,
    pub res_x: f64,
    pub res_y: f64,
    pub epsg: Option<u32>,
    pub wkt: Option<String>,
    pub nodata: f64,
    pub data_type: String,
    /// All sources already lie on the mosaic grid (no resampling needed)
    pub aligned: bool,
    pub sources: Vec<Source>,
    /// Files left out, with the reason
    pub skipped: Vec<(PathBuf, String)>,
}

/// GDAL name of a TIFF sample type.
pub fn gdal_type(bits: u64, sample_format: u64) -> Option<&'static str> {
    Some(match (sample_format, bits) {
        (1, 8) => "Byte",
        (2, 8) => "Int8",
        (1, 16) => "UInt16",
        (2, 16) => "Int16",
        (1, 32) => "UInt32",
        (2, 32) => "Int32",
        (3, 32) => "Float32",
        (3, 64) => "Float64",
        _ => return None,
    })
}

fn fits(data_type: &str, v: f64) -> bool {
    let (lo, hi) = match data_type {
        "Byte" => (0.0, 255.0),
        "Int8" => (-128.0, 127.0),
        "UInt16" => (0.0, 65535.0),
        "Int16" => (-32768.0, 32767.0),
        "UInt32" => (0.0, 4294967295.0),
        "Int32" => (-2147483648.0, 2147483647.0),
        _ => return true,
    };
    v.fract() == 0.0 && v >= lo && v <= hi
}

/// Fractional part distance from an integer.
fn off_grid(v: f64) -> f64 {
    (v - v.round()).abs()
}

/// Mosaic source from a GeoTIFF header (pixel scale + tie point, or a transformation
/// matrix without rotation). Single-band images only.
pub fn source_from_tiff(path: &Path) -> Result<Source, String> {
    let t = crate::tiff::read(path)?;
    if t.bands != 1 {
        return Err(format!("{} bands (only single-band rasters are mosaicked)", t.bands));
    }
    let (x0, y1, rx, ry) = match (t.pixel_scale, t.tiepoint, &t.transform) {
        (Some(ps), Some(tp), _) => (tp[3] - tp[0] * ps[0], tp[4] + tp[1] * ps[1], ps[0], ps[1]),
        (_, _, Some(m)) if m.len() >= 8 && m[1] == 0.0 && m[4] == 0.0 && m[5] < 0.0 => {
            (m[3], m[7], m[0], -m[5])
        }
        _ => return Err("no georeferencing in the file".into()),
    };
    if rx <= 0.0 || ry <= 0.0 {
        return Err("invalid pixel size".into());
    }
    let bits = t.bits.first().copied().unwrap_or(8);
    let data_type = gdal_type(bits, t.sample_format)
        .ok_or_else(|| format!("unsupported sample type ({bits} bit)"))?;
    Ok(Source {
        path: path.to_path_buf(),
        col0: 0,
        row0: 0,
        width: t.width as usize,
        height: t.height as usize,
        x0,
        y1,
        res_x: rx,
        res_y: ry,
        nodata: t.nodata.as_deref().and_then(|s| s.trim().parse().ok()),
        data_type: data_type.into(),
        epsg: t.epsg,
        wkt: None,
    })
}

impl Mosaic {
    /// Put `cands` on one grid. The first candidate sets CRS and pixel size; the others
    /// must match them (they are skipped otherwise, with the reason).
    pub fn build(mut cands: Vec<Source>) -> Result<Mosaic, String> {
        let mut skipped = Vec::new();
        if cands.is_empty() {
            return Err("no raster to mosaic".into());
        }
        let r = cands.remove(0);
        let same_crs = |s: &Source| match (r.epsg, s.epsg) {
            (Some(a), Some(b)) => a == b,
            (None, None) => match (&r.wkt, &s.wkt) {
                (Some(a), Some(b)) => norm_wkt(a) == norm_wkt(b),
                (None, None) => true,
                _ => false,
            },
            _ => false,
        };
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-6 * a.abs().max(b.abs());
        let mut sources = vec![r.clone()];
        for s in cands {
            if !same_crs(&s) {
                let what = s
                    .epsg
                    .map(|e| format!("EPSG:{e}"))
                    .unwrap_or_else(|| "another CRS".into());
                skipped.push((s.path.clone(), format!("different CRS ({what})")));
            } else if !close(s.res_x, r.res_x) || !close(s.res_y, r.res_y) {
                skipped.push((
                    s.path.clone(),
                    format!("different pixel size ({} × {})", s.res_x, s.res_y),
                ));
            } else {
                sources.push(s);
            }
        }
        let (rx, ry) = (r.res_x, r.res_y);
        let mut b = sources[0].bbox();
        for s in &sources[1..] {
            let c = s.bbox();
            b = [b[0].min(c[0]), b[1].min(c[1]), b[2].max(c[2]), b[3].max(c[3])];
        }
        let aligned = sources.iter().all(|s| {
            off_grid((s.x0 - r.x0) / rx) < 1e-3 && off_grid((r.y1 - s.y1) / ry) < 1e-3
        });
        // aligned sources keep their grid; otherwise a grid on multiples of the pixel size
        let (x0, y1) = if aligned {
            (b[0], b[3])
        } else {
            ((b[0] / rx).floor() * rx, (b[3] / ry).ceil() * ry)
        };
        let width = ((b[2] - x0) / rx - 1e-6).ceil().max(1.0) as usize;
        let height = ((y1 - b[1]) / ry - 1e-6).ceil().max(1.0) as usize;
        let first_type = sources[0].data_type.clone();
        let same_type = sources.iter().all(|s| s.data_type == first_type);
        let first_nd = sources[0].nodata;
        let same_nd = sources.iter().all(|s| s.nodata == first_nd);
        let (data_type, nodata) = match (same_type, same_nd, first_nd) {
            (true, true, Some(v)) if fits(&first_type, v) => (first_type, v),
            (true, _, _) if first_type.starts_with("Float") => {
                (first_type, first_nd.filter(|_| same_nd).unwrap_or(-9999.0))
            }
            _ => (
                "Float32".to_string(),
                first_nd.filter(|_| same_nd).unwrap_or(-9999.0),
            ),
        };
        Ok(Mosaic {
            width,
            height,
            x0,
            y1,
            res_x: rx,
            res_y: ry,
            epsg: r.epsg,
            wkt: r.wkt.clone(),
            nodata,
            data_type,
            aligned,
            sources,
            skipped,
        })
    }

    pub fn bbox(&self) -> [f64; 4] {
        [
            self.x0,
            self.y1 - self.height as f64 * self.res_y,
            self.x0 + self.width as f64 * self.res_x,
            self.y1,
        ]
    }

    /// Render the window `win` (x0, y0, x1, y1 in map units) on an `ow` × `oh` grid.
    /// NaN where no source has data. Bilinear where the output is at least as fine as
    /// the sources (or `bilinear` is forced), nearest when it is coarser.
    pub fn render(&self, win: [f64; 4], ow: usize, oh: usize, bilinear: bool) -> Vec<f32> {
        let mut out = vec![f32::NAN; ow * oh];
        self.render_into(win, ow, oh, bilinear, &mut out);
        out
    }

    pub fn render_into(&self, win: [f64; 4], ow: usize, oh: usize, bilinear: bool, out: &mut [f32]) {
        let px = (win[2] - win[0]) / ow as f64;
        let py = (win[3] - win[1]) / oh as f64;
        let touched: Vec<&Source> = self
            .sources
            .iter()
            .filter(|s| {
                let b = s.bbox();
                b[0] < win[2] && b[2] > win[0] && b[1] < win[3] && b[3] > win[1]
            })
            .collect();
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 6);
        // decode a few sources in parallel, then paint them in their order (later wins)
        for chunk in touched.chunks(threads) {
            let tiles: Vec<Result<Arc<Tile>, String>> = std::thread::scope(|sc| {
                let hs: Vec<_> = chunk
                    .iter()
                    .map(|s| sc.spawn(move || tile(&s.path, s.res_x.max(px * 0.75) / s.res_x)))
                    .collect();
                hs.into_iter()
                    .map(|h| h.join().unwrap_or_else(|_| Err("decoder panic".into())))
                    .collect()
            });
            for (s, t) in chunk.iter().zip(tiles) {
                if let Ok(t) = t {
                    let interp = bilinear || px <= s.res_x * t.factor * 1.01;
                    paint(s, &t, win, px, py, ow, oh, interp, out);
                }
            }
        }
    }

    /// GDAL VRT describing the mosaic. Sources inside the folder of `vrt_path` are
    /// written relative to it.
    pub fn to_vrt(&self, vrt_path: &Path) -> String {
        let dir = vrt_path.parent().unwrap_or(Path::new(""));
        let mut s = String::new();
        s.push_str(&format!(
            "<VRTDataset rasterXSize=\"{}\" rasterYSize=\"{}\">\n",
            self.width, self.height
        ));
        if let Some(w) = self.wkt.as_deref().filter(|w| !w.trim().is_empty()) {
            s.push_str(&format!(
                "  <SRS dataAxisToSRSAxisMapping=\"1,2\">{}</SRS>\n",
                xml_escape(w)
            ));
        } else if let Some(e) = self.epsg {
            s.push_str(&format!(
                "  <SRS dataAxisToSRSAxisMapping=\"1,2\">EPSG:{e}</SRS>\n"
            ));
        }
        s.push_str(&format!(
            "  <GeoTransform>{}, {}, 0, {}, 0, {}</GeoTransform>\n",
            num(self.x0),
            num(self.res_x),
            num(self.y1),
            num(-self.res_y)
        ));
        s.push_str(&format!(
            "  <VRTRasterBand dataType=\"{}\" band=\"1\">\n    <NoDataValue>{}</NoDataValue>\n    <ColorInterp>Gray</ColorInterp>\n",
            self.data_type,
            num(self.nodata)
        ));
        for src in &self.sources {
            let (rel, name) = match src.path.strip_prefix(dir) {
                Ok(r) if !dir.as_os_str().is_empty() => (
                    1,
                    r.to_string_lossy().replace('\\', "/"),
                ),
                _ => (0, src.path.to_string_lossy().into_owned()),
            };
            let dx = (src.x0 - self.x0) / self.res_x;
            let dy = (self.y1 - src.y1) / self.res_y;
            let dw = src.width as f64 * src.res_x / self.res_x;
            let dh = src.height as f64 * src.res_y / self.res_y;
            let resampling = if self.aligned { "" } else { " resampling=\"bilinear\"" };
            s.push_str(&format!("    <ComplexSource{resampling}>\n"));
            s.push_str(&format!(
                "      <SourceFilename relativeToVRT=\"{rel}\">{}</SourceFilename>\n      <SourceBand>1</SourceBand>\n",
                xml_escape(&name)
            ));
            s.push_str(&format!(
                "      <SrcRect xOff=\"{}\" yOff=\"{}\" xSize=\"{}\" ySize=\"{}\" />\n",
                src.col0, src.row0, src.width, src.height
            ));
            s.push_str(&format!(
                "      <DstRect xOff=\"{}\" yOff=\"{}\" xSize=\"{}\" ySize=\"{}\" />\n",
                num(dx),
                num(dy),
                num(dw),
                num(dh)
            ));
            if let Some(nd) = src.nodata {
                s.push_str(&format!("      <NODATA>{}</NODATA>\n", num(nd)));
            }
            s.push_str("    </ComplexSource>\n");
        }
        s.push_str("  </VRTRasterBand>\n</VRTDataset>\n");
        s
    }

    /// Read a mosaic VRT (as written by [`Mosaic::to_vrt`] or `gdalbuildvrt`): band 1,
    /// simple / complex sources. Other VRTs (warped, derived, filtered) are refused.
    /// `source_info` gives the data type and EPSG code of a source file, when known.
    pub fn from_vrt(
        path: &Path,
        text: &str,
        source_info: &dyn Fn(&Path) -> Option<(String, Option<u32>)>,
    ) -> Result<Mosaic, String> {
        let doc = roxmltree::Document::parse(text).map_err(|e| format!("not valid XML: {e}"))?;
        let root = doc.root_element();
        if root.tag_name().name() != "VRTDataset" {
            return Err("not a GDAL VRT".into());
        }
        if root.attribute("subClass").is_some() {
            return Err("warped VRTs are not read".into());
        }
        let attr = |n: roxmltree::Node, a: &str| -> Option<f64> {
            n.attribute(a).and_then(|v| v.trim().parse().ok())
        };
        let width = attr(root, "rasterXSize").ok_or("rasterXSize missing")? as usize;
        let height = attr(root, "rasterYSize").ok_or("rasterYSize missing")? as usize;
        let gt: Vec<f64> = child(root, "GeoTransform")
            .and_then(|n| n.text())
            .ok_or("GeoTransform missing")?
            .split(',')
            .filter_map(|v| v.trim().parse().ok())
            .collect();
        if gt.len() != 6 || gt[2] != 0.0 || gt[4] != 0.0 || gt[5] >= 0.0 {
            return Err("rotated or unusual geotransform".into());
        }
        let srs = child(root, "SRS").and_then(|n| n.text()).map(|s| s.trim().to_string());
        let (mut epsg, mut wkt) = (None, None);
        if let Some(s) = srs {
            if let Some(code) = s.strip_prefix("EPSG:").and_then(|c| c.trim().parse().ok()) {
                epsg = Some(code);
            } else if !s.is_empty() {
                epsg = wkt_epsg(&s);
                wkt = Some(s);
            }
        }
        let bands: Vec<_> = root
            .children()
            .filter(|c| c.is_element() && c.tag_name().name() == "VRTRasterBand")
            .collect();
        let band = *bands.first().ok_or("no band")?;
        if band.attribute("subClass").is_some() {
            return Err("derived bands are not read".into());
        }
        let data_type = band.attribute("dataType").unwrap_or("Byte").to_string();
        let band_nd: Option<f64> = child(band, "NoDataValue")
            .and_then(|n| n.text())
            .and_then(|t| t.trim().parse().ok());
        let dir = path.parent().unwrap_or(Path::new(""));
        let (res_x, res_y) = (gt[1], -gt[5]);
        let mut sources = Vec::new();
        let mut skipped = Vec::new();
        for src in band.children().filter(|c| c.is_element()) {
            let kind = src.tag_name().name();
            if !matches!(kind, "SimpleSource" | "ComplexSource") {
                if kind.ends_with("Source") {
                    return Err(format!("{kind} is not read"));
                }
                continue;
            }
            let fname = child(src, "SourceFilename").ok_or("SourceFilename missing")?;
            let name = fname.text().unwrap_or("").trim();
            let rel = fname.attribute("relativeToVRT") == Some("1");
            let p = if rel { dir.join(name) } else { PathBuf::from(name) };
            let sband = child(src, "SourceBand")
                .and_then(|n| n.text())
                .and_then(|t| t.trim().parse::<u32>().ok())
                .unwrap_or(1);
            if sband != 1 {
                skipped.push((p, format!("band {sband} of the source is not read")));
                continue;
            }
            let rect = |n: &str| -> Option<[f64; 4]> {
                let r = child(src, n)?;
                Some([
                    attr(r, "xOff")?,
                    attr(r, "yOff")?,
                    attr(r, "xSize")?,
                    attr(r, "ySize")?,
                ])
            };
            let (Some(sr), Some(dr)) = (rect("SrcRect"), rect("DstRect")) else {
                skipped.push((p, "SrcRect / DstRect missing".into()));
                continue;
            };
            if sr[2] <= 0.0 || sr[3] <= 0.0 {
                continue;
            }
            let nd = child(src, "NODATA")
                .and_then(|n| n.text())
                .and_then(|t| t.trim().parse().ok())
                .or(band_nd);
            let info = source_info(&p);
            sources.push(Source {
                col0: sr[0] as usize,
                row0: sr[1] as usize,
                width: sr[2] as usize,
                height: sr[3] as usize,
                x0: gt[0] + dr[0] * res_x,
                y1: gt[3] - dr[1] * res_y,
                res_x: dr[2] * res_x / sr[2],
                res_y: dr[3] * res_y / sr[3],
                nodata: nd,
                data_type: info.as_ref().map(|i| i.0.clone()).unwrap_or(data_type.clone()),
                epsg: info.and_then(|i| i.1).or(epsg),
                wkt: wkt.clone(),
                path: p,
            });
        }
        if bands.len() > 1 {
            skipped.push((path.to_path_buf(), format!("only band 1 of {} is shown", bands.len())));
        }
        let aligned = sources.iter().all(|s| {
            off_grid((s.x0 - gt[0]) / res_x) < 1e-3
                && off_grid((gt[3] - s.y1) / res_y) < 1e-3
                && (s.res_x - res_x).abs() < 1e-9 * res_x
        });
        Ok(Mosaic {
            width,
            height,
            x0: gt[0],
            y1: gt[3],
            res_x,
            res_y,
            epsg,
            wkt,
            nodata: band_nd.unwrap_or(f64::NAN),
            data_type,
            aligned,
            sources,
            skipped,
        })
    }
}

fn child<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && c.tag_name().name() == name)
}

fn wkt_epsg(w: &str) -> Option<u32> {
    // last AUTHORITY["EPSG","nnnn"] / ID["EPSG",nnnn] of the outermost object
    let i = w.rfind("\"EPSG\"")?;
    let rest = &w[i + 6..];
    let digits: String = rest
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn norm_wkt(w: &str) -> String {
    w.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase()
}

fn num(v: f64) -> String {
    if v.is_nan() {
        return "nan".into();
    }
    let s = format!("{v:.10}");
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" {
        "0".into()
    } else {
        s
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ------------------------------------------------------------------ pixel access

/// Decoded pixels of one source (one resolution level of it).
pub struct Tile {
    pub vals: Vec<f32>,
    pub w: usize,
    pub h: usize,
    /// Pixel size of this level relative to the full resolution (1 = full)
    pub factor: f64,
}

#[allow(clippy::too_many_arguments)]
fn paint(
    s: &Source,
    t: &Tile,
    win: [f64; 4],
    px: f64,
    py: f64,
    ow: usize,
    oh: usize,
    bilinear: bool,
    out: &mut [f32],
) {
    let b = s.bbox();
    let ox0 = (((b[0] - win[0]) / px).floor().max(0.0)) as usize;
    let ox1 = (((b[2] - win[0]) / px).ceil().min(ow as f64)).max(0.0) as usize;
    let oy0 = (((win[3] - b[3]) / py).floor().max(0.0)) as usize;
    let oy1 = (((win[3] - b[1]) / py).ceil().min(oh as f64)).max(0.0) as usize;
    if ox0 >= ox1 || oy0 >= oy1 {
        return;
    }
    // pixel size of the decoded level
    let (lx, ly) = (s.res_x * t.factor, s.res_y * t.factor);
    let c_off = s.col0 as f64 / t.factor;
    let r_off = s.row0 as f64 / t.factor;
    let (lw, lh) = (
        ((s.width as f64 / t.factor).ceil() as i64).min(t.w as i64 - c_off as i64),
        ((s.height as f64 / t.factor).ceil() as i64).min(t.h as i64 - r_off as i64),
    );
    let nd = s.nodata.map(|v| v as f32);
    let valid = |v: f32| v.is_finite() && Some(v) != nd && v.abs() < 1e37;
    let at = |c: i64, r: i64| -> f32 {
        t.vals[(r as usize + r_off as usize) * t.w + c as usize + c_off as usize]
    };
    for oy in oy0..oy1 {
        let y = win[3] - (oy as f64 + 0.5) * py;
        let fr = (s.y1 - y) / ly - 0.5;
        for ox in ox0..ox1 {
            let x = win[0] + (ox as f64 + 0.5) * px;
            let fc = (x - s.x0) / lx - 0.5;
            let mut v = f32::NAN;
            // nearest cell: decides whether there is data here
            let (cn, rn) = ((fc + 0.5).floor() as i64, (fr + 0.5).floor() as i64);
            if cn >= 0 && rn >= 0 && cn < lw && rn < lh && valid(at(cn, rn)) {
                v = at(cn, rn);
                if bilinear {
                    // bilinear over the valid neighbours, weights renormalised (as GDAL)
                    let (c0, r0) = (fc.floor() as i64, fr.floor() as i64);
                    let (tx, ty) = (fc - c0 as f64, fr - r0 as f64);
                    let (mut sum, mut wsum) = (0f64, 0f64);
                    for (dc, dr, w) in [
                        (0, 0, (1.0 - tx) * (1.0 - ty)),
                        (1, 0, tx * (1.0 - ty)),
                        (0, 1, (1.0 - tx) * ty),
                        (1, 1, tx * ty),
                    ] {
                        let (c, r) = (c0 + dc, r0 + dr);
                        if w > 0.0 && c >= 0 && r >= 0 && c < lw && r < lh {
                            let x = at(c, r);
                            if valid(x) {
                                sum += w * x as f64;
                                wsum += w;
                            }
                        }
                    }
                    if wsum > 0.0 {
                        v = (sum / wsum) as f32;
                    }
                }
            }
            if v.is_finite() {
                out[oy * ow + ox] = v;
            }
        }
    }
}

struct Cache {
    tiles: HashMap<(PathBuf, usize), (Arc<Tile>, u64)>,
    levels: HashMap<PathBuf, Vec<(usize, usize)>>,
    bytes: usize,
    tick: u64,
}

/// Memory kept for decoded sources (least recently used ones are dropped).
const CACHE_BYTES: usize = 384 << 20;

fn cache() -> &'static Mutex<Cache> {
    static C: OnceLock<Mutex<Cache>> = OnceLock::new();
    C.get_or_init(|| {
        Mutex::new(Cache {
            tiles: HashMap::new(),
            levels: HashMap::new(),
            bytes: 0,
            tick: 0,
        })
    })
}

/// Forget decoded pixels of `path` (after the file changed).
pub fn forget(path: &Path) {
    let mut c = cache().lock().unwrap();
    let keys: Vec<_> = c.tiles.keys().filter(|k| k.0 == path).cloned().collect();
    for k in keys {
        if let Some((t, _)) = c.tiles.remove(&k) {
            c.bytes -= t.vals.len() * 4;
        }
    }
    c.levels.remove(path);
}

fn open(path: &Path) -> Result<tiff::decoder::Decoder<std::io::BufReader<std::fs::File>>, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(tiff::decoder::Decoder::new(std::io::BufReader::new(f))
        .map_err(|e| format!("{}: {e}", path.display()))?
        .with_limits(tiff::decoder::Limits::unlimited()))
}

/// Full image and reduced-resolution images (internal overviews) of a TIFF.
fn levels(path: &Path) -> Result<Vec<(usize, usize)>, String> {
    if let Some(l) = cache().lock().unwrap().levels.get(path) {
        return Ok(l.clone());
    }
    let mut dec = open(path)?;
    let mut v = Vec::new();
    for _ in 0..32 {
        let (w, h) = dec.dimensions().map_err(|e| e.to_string())?;
        let sub = dec
            .find_tag_unsigned::<u32>(tiff::tags::Tag::NewSubfileType)
            .ok()
            .flatten()
            .unwrap_or(0);
        // masks are not image levels
        v.push(if sub & 4 == 0 { (w as usize, h as usize) } else { (0, 0) });
        if !dec.more_images() || dec.next_image().is_err() {
            break;
        }
    }
    cache().lock().unwrap().levels.insert(path.to_path_buf(), v.clone());
    Ok(v)
}

/// Decoded level of `path` whose pixel is at most `factor` times the full-resolution one.
pub fn tile(path: &Path, factor: f64) -> Result<Arc<Tile>, String> {
    let lv = levels(path)?;
    let full_w = lv.first().map(|l| l.0).unwrap_or(0).max(1);
    let mut idx = 0;
    for (i, &(w, _)) in lv.iter().enumerate().skip(1) {
        if w > 0 && full_w as f64 / w as f64 <= factor && w < lv[idx].0 {
            idx = i;
        }
    }
    {
        let mut c = cache().lock().unwrap();
        c.tick += 1;
        let tick = c.tick;
        if let Some((t, last)) = c.tiles.get_mut(&(path.to_path_buf(), idx)) {
            *last = tick;
            return Ok(t.clone());
        }
    }
    let mut dec = open(path)?;
    dec.seek_to_image(idx).map_err(|e| e.to_string())?;
    let (w, h) = dec.dimensions().map_err(|e| e.to_string())?;
    let (w, h) = (w as usize, h as usize);
    let data = dec
        .read_image()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut vals = to_f32(data);
    if vals.len() > w * h {
        // more samples per pixel: keep the first
        let spp = vals.len() / (w * h);
        vals = vals.into_iter().step_by(spp).collect();
    }
    vals.resize(w * h, f32::NAN);
    let t = Arc::new(Tile {
        vals,
        w,
        h,
        factor: full_w as f64 / w as f64,
    });
    let mut c = cache().lock().unwrap();
    c.tick += 1;
    let tick = c.tick;
    c.bytes += t.vals.len() * 4;
    c.tiles.insert((path.to_path_buf(), idx), (t.clone(), tick));
    while c.bytes > CACHE_BYTES && c.tiles.len() > 1 {
        let oldest = c
            .tiles
            .iter()
            .min_by_key(|(_, v)| v.1)
            .map(|(k, _)| k.clone())
            .unwrap();
        if let Some((o, _)) = c.tiles.remove(&oldest) {
            c.bytes -= o.vals.len() * 4;
        }
    }
    Ok(t)
}

fn to_f32(d: tiff::decoder::DecodingResult) -> Vec<f32> {
    use tiff::decoder::DecodingResult as D;
    match d {
        D::U8(v) => v.into_iter().map(|x| x as f32).collect(),
        D::U16(v) => v.into_iter().map(|x| x as f32).collect(),
        D::U32(v) => v.into_iter().map(|x| x as f32).collect(),
        D::U64(v) => v.into_iter().map(|x| x as f32).collect(),
        D::I8(v) => v.into_iter().map(|x| x as f32).collect(),
        D::I16(v) => v.into_iter().map(|x| x as f32).collect(),
        D::I32(v) => v.into_iter().map(|x| x as f32).collect(),
        D::I64(v) => v.into_iter().map(|x| x as f32).collect(),
        D::F32(v) => v,
        D::F64(v) => v.into_iter().map(|x| x as f32).collect(),
        D::F16(v) => v.into_iter().map(f32::from).collect(),
    }
}
