//! Mosaic the single-band GeoTIFFs of a folder into a VRT or a GeoTIFF.
//!
//! cargo run --release -p geoformats --example mosaic -- <folder> <out.vrt | out.tif>

use geoformats::mosaic::{source_from_tiff, Mosaic};
use std::sync::atomic::{AtomicBool, AtomicU64};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        return Err("usage: mosaic <folder> <out.vrt | out.tif>".into());
    }
    let mut paths: Vec<_> = std::fs::read_dir(&args[1])
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .map(|e| e.eq_ignore_ascii_case("tif") || e.eq_ignore_ascii_case("tiff"))
                .unwrap_or(false)
        })
        .collect();
    paths.sort();
    let mut srcs = Vec::new();
    for p in &paths {
        match source_from_tiff(p) {
            Ok(s) => srcs.push(s),
            Err(e) => eprintln!("skipped {}: {e}", p.display()),
        }
    }
    let m = Mosaic::build(srcs)?;
    for (p, why) in &m.skipped {
        eprintln!("skipped {}: {why}", p.display());
    }
    eprintln!(
        "{} sources, {} × {} cells, aligned: {}",
        m.sources.len(),
        m.width,
        m.height,
        m.aligned
    );
    let out = std::path::Path::new(&args[2]);
    if out.extension().map(|e| e == "vrt").unwrap_or(false) {
        std::fs::write(out, m.to_vrt(out)).map_err(|e| e.to_string())
    } else {
        geoformats::gtiff_write::write_mosaic(&m, out, &AtomicU64::new(0), &AtomicBool::new(false))
    }
}
