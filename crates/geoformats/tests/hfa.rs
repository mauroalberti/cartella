//! ERDAS Imagine reading checked against GDAL 3.12 (values computed with rasterio
//! on the same files).

use std::path::PathBuf;

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(name)
}

fn valid_sum(name: &str) -> (usize, f64, geoformats::hfa::ImgInfo) {
    let p = data(name);
    let info = geoformats::hfa::read(&p).unwrap();
    let b = &info.bands[0];
    let (v, w, h) = geoformats::hfa::read_band_sampled(&p, b, 1).unwrap();
    assert_eq!((w, h), (b.width, b.height));
    let mut n = 0;
    let mut s = 0.0;
    for x in v {
        if Some(x as f64) != b.nodata && x.is_finite() {
            n += 1;
            s += x as f64;
        }
    }
    (n, s, info)
}

#[test]
fn float32_uncompressed_with_nodata() {
    let (n, s, i) = valid_sum("../../sample_data/quote_valdoria.img");
    assert_eq!((n, (s * 1000.0).round() / 1000.0), (58200, 29659847.491));
    assert_eq!(i.bbox(), Some([612000.0, 4497000.0, 619500.0, 4502000.0]));
    assert_eq!(i.epsg_hint, Some(32633));
    assert!(i.wkt.as_deref().unwrap().starts_with("PROJCS[\"WGS_1984_UTM_Zone_33N\""));
    assert_eq!(i.bands[0].nodata, Some(-9999.0));
}

#[test]
fn byte_rgb_compressed_gauss_boaga() {
    let p = data("../../sample_data/ortho_monteluce.img");
    let i = geoformats::hfa::read(&p).unwrap();
    assert_eq!(i.bands.len(), 3);
    assert_eq!(i.epsg_hint, Some(3003));
    let sums: Vec<f64> = i
        .bands
        .iter()
        .map(|b| geoformats::hfa::read_band_sampled(&p, b, 1).unwrap().0.iter().map(|x| *x as f64).sum())
        .collect();
    assert_eq!(sums, vec![7596000.0, 7582500.0, 7592800.0]);
}

#[test]
fn int16_compressed_wraps_like_gdal() {
    let (n, s, i) = valid_sum("../../sample_data/pendenze_int16.img");
    assert_eq!((n, s), (58200, 14800766.0));
    assert_eq!(i.epsg_hint, Some(4326));
}

#[test]
fn other_pixel_types() {
    assert_eq!(valid_sum("tests/data/u4_rle.img").1, 43237.0);
    assert_eq!(valid_sum("tests/data/u1.img").1, 3168.0);
    let (n, s, _) = valid_sum("tests/data/f32_rle.img");
    assert_eq!(n, 5400);
    assert!((s - 270943.2657432556).abs() < 0.01);
    let (_, s, i) = valid_sum("tests/data/f64.img");
    assert!((s - 627583.3566691997).abs() < 0.01); // values come back as f32
    assert_eq!(i.epsg_hint, Some(25833));
}

#[test]
fn sampled_reading_takes_every_nth_pixel() {
    let p = data("../../sample_data/quote_valdoria.img");
    let i = geoformats::hfa::read(&p).unwrap();
    let (full, w, _) = geoformats::hfa::read_band_sampled(&p, &i.bands[0], 1).unwrap();
    let (s, sw, sh) = geoformats::hfa::read_band_sampled(&p, &i.bands[0], 7).unwrap();
    assert_eq!((sw, sh), (43, 29));
    assert_eq!(s[3 * sw + 5], full[21 * w + 35]);
}
