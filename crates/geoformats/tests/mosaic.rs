//! Virtual mosaic of the synthetic tiles in sample_data/dem_tiles_valdoria: nine
//! 220 × 170 Float32 tiles at 5 m (EPSG:25833), each with its own fractional origin,
//! about 40 m of overlap, one tile empty, a hole and an irregular edge. Their values are
//! an analytic surface sampled at the pixel centres, so the mosaic can be checked
//! against the surface itself.

use geoformats::mosaic::{source_from_tiff, Mosaic};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};

fn tiles() -> Vec<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../sample_data/dem_tiles_valdoria");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|e| e == "tif").unwrap_or(false))
        .collect();
    v.sort();
    v
}

fn z(x: f64, y: f64) -> f64 {
    let (xx, yy) = ((x - 600000.0) / 1000.0, (y - 4430000.0) / 1000.0);
    420.0 + 260.0 * (-((xx - 2.2).powi(2) + (yy - 1.4).powi(2)) / 2.0).exp()
        + 180.0 * (-((xx - 5.5).powi(2) + (yy - 3.6).powi(2)) / 1.3).exp()
        - 90.0 * (-((xx - 3.8).powi(2)) / 0.25).exp()
        + 12.0 * (xx * 3.1).sin() * (yy * 2.3).cos()
}

fn mosaic() -> Mosaic {
    let srcs = tiles().iter().map(|p| source_from_tiff(p).unwrap()).collect();
    Mosaic::build(srcs).unwrap()
}

#[test]
fn grid_and_values() {
    let m = mosaic();
    assert_eq!(m.sources.len(), 9);
    assert!(!m.aligned);
    assert_eq!(m.epsg, Some(25833));
    assert_eq!((m.data_type.as_str(), m.nodata), ("Float32", -9999.0));
    // grid on multiples of 5 m
    assert_eq!(m.x0 % 5.0, 0.0);
    assert_eq!(m.y1 % 5.0, 0.0);
    let full = m.render(m.bbox(), m.width, m.height, true);
    let mut n = 0usize;
    let mut worst = 0f64;
    for r in 0..m.height {
        for c in 0..m.width {
            let v = full[r * m.width + c];
            if v.is_finite() {
                n += 1;
                let x = m.x0 + (c as f64 + 0.5) * m.res_x;
                let y = m.y1 - (r as f64 + 0.5) * m.res_y;
                worst = worst.max((v as f64 - z(x, y)).abs());
            }
        }
    }
    // bilinear on a smooth surface: centimetres; nearest at edges: < half a pixel of slope
    assert!(worst < 2.0, "max error {worst}");
    assert!(n > 250_000, "{n} valid cells");
    // a coarse render sees the same data
    let small = m.render(m.bbox(), 200, 150, false);
    assert!(small.iter().filter(|v| v.is_finite()).count() > 20_000);
}

#[test]
fn vrt_round_trip() {
    let m = mosaic();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../sample_data/dem_tiles_valdoria");
    let vrt_path = dir.join("mosaic.vrt");
    let text = m.to_vrt(&vrt_path);
    assert!(text.contains("relativeToVRT=\"1\">tile_r1c1.tif<"));
    let back = Mosaic::from_vrt(&vrt_path, &text, &|_| None).unwrap();
    assert_eq!((back.width, back.height), (m.width, m.height));
    assert_eq!(back.sources.len(), 9);
    for (a, b) in m.sources.iter().zip(&back.sources) {
        assert_eq!(a.path, b.path);
        assert!((a.x0 - b.x0).abs() < 1e-6 && (a.y1 - b.y1).abs() < 1e-6);
        assert!((a.res_x - b.res_x).abs() < 1e-9);
    }
    let w = [m.x0 + 500.0, m.y1 - 900.0, m.x0 + 1500.0, m.y1 - 100.0];
    assert_eq!(m.render(w, 200, 160, true), back.render(w, 200, 160, true));
}

#[test]
fn geotiff_written() {
    let m = mosaic();
    let out = std::env::temp_dir().join(format!("cartella_mosaic_{}.tif", std::process::id()));
    let rows = AtomicU64::new(0);
    geoformats::gtiff_write::write_mosaic(&m, &out, &rows, &AtomicBool::new(false)).unwrap();
    assert_eq!(rows.into_inner() as usize, m.height);
    let t = geoformats::tiff::read(&out).unwrap();
    assert_eq!((t.width as usize, t.height as usize), (m.width, m.height));
    assert_eq!(t.epsg, Some(25833));
    assert_eq!(t.nodata.as_deref(), Some("-9999"));
    assert!(t.n_ifds >= 3, "{} directories", t.n_ifds);
    // pixels read back with the tiff crate (predictor 3 + deflate) equal the render
    let f = std::fs::File::open(&out).unwrap();
    let mut dec = tiff::decoder::Decoder::new(std::io::BufReader::new(f)).unwrap();
    let tiff::decoder::DecodingResult::F32(v) = dec.read_image().unwrap() else {
        panic!("not float")
    };
    let full = m.render(m.bbox(), m.width, m.height, true);
    for (a, b) in v.iter().zip(&full) {
        if b.is_finite() {
            assert_eq!(a, b);
        } else {
            assert_eq!(*a, -9999.0);
        }
    }
    let _ = std::fs::remove_file(&out);
}
