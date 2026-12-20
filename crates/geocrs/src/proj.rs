//! Minimal inverse projections, only to place a layer on the locator map.
//! Datum shifts are ignored (errors of a few hundred metres are irrelevant here).

use std::f64::consts::PI;

#[derive(Clone, Debug, PartialEq)]
pub enum Proj {
    Geographic,
    TransverseMercator {
        a: f64,
        f: f64,
        lon0: f64,
        lat0: f64,
        k0: f64,
        fe: f64,
        fnorth: f64,
    },
    WebMercator,
    Lcc {
        a: f64,
        f: f64,
        lon0: f64,
        lat0: f64,
        lat1: f64,
        lat2: f64,
        k0: f64,
        fe: f64,
        fnorth: f64,
    },
}

const WGS84: (f64, f64) = (6378137.0, 1.0 / 298.257223563);
const GRS80: (f64, f64) = (6378137.0, 1.0 / 298.257222101);
const INTL1924: (f64, f64) = (6378388.0, 1.0 / 297.0);

fn utm(ell: (f64, f64), zone: u32, south: bool) -> Proj {
    Proj::TransverseMercator {
        a: ell.0,
        f: ell.1,
        lon0: (zone as f64 - 1.0) * 6.0 - 180.0 + 3.0,
        lat0: 0.0,
        k0: 0.9996,
        fe: 500000.0,
        fnorth: if south { 10_000_000.0 } else { 0.0 },
    }
}

/// Projections for EPSG codes commonly found in European / oil & gas data.
pub fn from_epsg(code: u32) -> Option<Proj> {
    Some(match code {
        4326 | 4230 | 4258 | 4265 | 4269 | 4283 | 4171 | 4167 | 4148 | 4674 | 6706 | 4204
        | 4322 => Proj::Geographic,
        32601..=32660 => utm(WGS84, code - 32600, false),
        32701..=32760 => utm(WGS84, code - 32700, true),
        23028..=23038 => utm(INTL1924, code - 23000, false),
        25828..=25838 => utm(GRS80, code - 25800, false),
        6707..=6709 => utm(GRS80, code - 6707 + 32, false), // RDN2008 / UTM 32-34 (N-E)
        7791..=7793 => utm(GRS80, code - 7791 + 32, false), // RDN2008 / UTM 32-34
        3003 => Proj::TransverseMercator {
            a: INTL1924.0,
            f: INTL1924.1,
            lon0: 9.0,
            lat0: 0.0,
            k0: 0.9996,
            fe: 1_500_000.0,
            fnorth: 0.0,
        },
        3004 => Proj::TransverseMercator {
            a: INTL1924.0,
            f: INTL1924.1,
            lon0: 15.0,
            lat0: 0.0,
            k0: 0.9996,
            fe: 2_520_000.0,
            fnorth: 0.0,
        },
        3857 | 900913 | 3785 | 102100 => Proj::WebMercator,
        _ => return None,
    })
}

fn wkt_params(wkt: &str) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let up = wkt.to_string();
    let mut rest = up.as_str();
    while let Some(i) = rest.to_ascii_uppercase().find("PARAMETER[") {
        let after = &rest[i + 10..];
        let mut parts = after.splitn(3, ',');
        let name = parts
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .to_ascii_lowercase();
        let val: String = parts
            .next()
            .unwrap_or("")
            .chars()
            .take_while(|c| {
                c.is_ascii_digit()
                    || *c == '.'
                    || *c == '-'
                    || *c == 'e'
                    || *c == 'E'
                    || *c == '+'
                    || *c == ' '
            })
            .collect();
        if let Ok(v) = val.trim().parse::<f64>() {
            out.push((name, v));
        }
        rest = after;
    }
    out
}

fn ellipsoid(wkt: &str) -> (f64, f64) {
    let u = wkt.to_ascii_uppercase();
    for key in ["SPHEROID[", "ELLIPSOID["] {
        if let Some(i) = u.find(key) {
            let after = &wkt[i + key.len()..];
            let mut parts = after.split(',');
            let _name = parts.next();
            let a: Option<f64> = parts.next().and_then(|s| s.trim().parse().ok());
            let invf: Option<f64> = parts.next().and_then(|s| {
                s.trim()
                    .trim_end_matches(']')
                    .split(|c: char| c == ']' || c == ' ')
                    .next()?
                    .parse()
                    .ok()
            });
            if let (Some(a), Some(invf)) = (a, invf) {
                let f = if invf == 0.0 { 0.0 } else { 1.0 / invf };
                return (a, f);
            }
        }
    }
    WGS84
}

/// Build a projection from WKT (ESRI or OGC, WKT1 or WKT2). Falls back to EPSG code if given.
pub fn from_wkt(wkt: &str, epsg: Option<u32>) -> Option<Proj> {
    let u = wkt.to_ascii_uppercase();
    let is_projected = u.starts_with("PROJCS")
        || u.starts_with("PROJCRS")
        || u.contains("PROJECTION[")
        || u.contains("CONVERSION[");
    if !is_projected
        && (u.starts_with("GEOGCS") || u.starts_with("GEOGCRS") || u.starts_with("GEODCRS"))
    {
        return Some(Proj::Geographic);
    }
    let params = wkt_params(wkt);
    let p = |names: &[&str], default: f64| -> f64 {
        for (n, v) in &params {
            let n = n.replace(' ', "_");
            if names.iter().any(|k| n == *k) {
                return *v;
            }
        }
        default
    };
    let (a, f) = ellipsoid(wkt);
    let fe = p(&["false_easting"], 0.0);
    let fnorth = p(&["false_northing"], 0.0);
    let lon0 = p(
        &[
            "central_meridian",
            "longitude_of_natural_origin",
            "longitude_of_origin",
            "longitude_of_center",
        ],
        0.0,
    );
    let lat0 = p(
        &[
            "latitude_of_origin",
            "latitude_of_natural_origin",
            "latitude_of_false_origin",
            "latitude_of_center",
        ],
        0.0,
    );
    let k0 = p(&["scale_factor", "scale_factor_at_natural_origin"], 1.0);

    if u.contains("TRANSVERSE_MERCATOR")
        || u.contains("TRANSVERSE MERCATOR")
        || u.contains("GAUSS_KRUGER")
        || u.contains("GAUSS-KRUGER")
    {
        return Some(Proj::TransverseMercator {
            a,
            f,
            lon0,
            lat0,
            k0,
            fe,
            fnorth,
        });
    }
    if u.contains("AUXILIARY_SPHERE")
        || u.contains("PSEUDO_MERCATOR")
        || u.contains("PSEUDO-MERCATOR")
        || u.contains("POPULAR VISUALISATION")
    {
        return Some(Proj::WebMercator);
    }
    if u.contains("LAMBERT_CONFORMAL_CONIC") || u.contains("LAMBERT CONIC CONFORMAL") {
        let lat1 = p(
            &["standard_parallel_1", "latitude_of_1st_standard_parallel"],
            lat0,
        );
        let lat2 = p(
            &["standard_parallel_2", "latitude_of_2nd_standard_parallel"],
            lat1,
        );
        return Some(Proj::Lcc {
            a,
            f,
            lon0,
            lat0,
            lat1,
            lat2,
            k0,
            fe,
            fnorth,
        });
    }
    epsg.and_then(from_epsg)
}

/// Projected (x, y) -> (lon, lat) in degrees.
pub fn inverse(p: &Proj, x: f64, y: f64) -> Option<(f64, f64)> {
    let r = match *p {
        Proj::Geographic => (x, y),
        Proj::WebMercator => {
            let rr = 6378137.0;
            ((x / rr).to_degrees(), (y / rr).sinh().atan().to_degrees())
        }
        Proj::TransverseMercator {
            a,
            f,
            lon0,
            lat0,
            k0,
            fe,
            fnorth,
        } => tm_inverse(a, f, lon0, lat0, k0, fe, fnorth, x, y),
        Proj::Lcc {
            a,
            f,
            lon0,
            lat0,
            lat1,
            lat2,
            k0,
            fe,
            fnorth,
        } => lcc_inverse(a, f, lon0, lat0, lat1, lat2, k0, fe, fnorth, x, y),
    };
    (r.0.is_finite() && r.1.is_finite() && r.1.abs() <= 90.5).then_some(r)
}

fn meridian_arc(a: f64, e2: f64, phi: f64) -> f64 {
    let e4 = e2 * e2;
    let e6 = e4 * e2;
    a * ((1.0 - e2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0) * phi
        - (3.0 * e2 / 8.0 + 3.0 * e4 / 32.0 + 45.0 * e6 / 1024.0) * (2.0 * phi).sin()
        + (15.0 * e4 / 256.0 + 45.0 * e6 / 1024.0) * (4.0 * phi).sin()
        - (35.0 * e6 / 3072.0) * (6.0 * phi).sin())
}

#[allow(clippy::too_many_arguments)]
fn tm_inverse(
    a: f64,
    f: f64,
    lon0: f64,
    lat0: f64,
    k0: f64,
    fe: f64,
    fnorth: f64,
    x: f64,
    y: f64,
) -> (f64, f64) {
    let e2 = f * (2.0 - f);
    let ep2 = e2 / (1.0 - e2);
    let m0 = meridian_arc(a, e2, lat0.to_radians());
    let m = m0 + (y - fnorth) / k0;
    let mu = m / (a * (1.0 - e2 / 4.0 - 3.0 * e2 * e2 / 64.0 - 5.0 * e2 * e2 * e2 / 256.0));
    let s = (1.0 - e2).sqrt();
    let e1 = (1.0 - s) / (1.0 + s);
    let phi1 = mu
        + (3.0 * e1 / 2.0 - 27.0 * e1.powi(3) / 32.0) * (2.0 * mu).sin()
        + (21.0 * e1 * e1 / 16.0 - 55.0 * e1.powi(4) / 32.0) * (4.0 * mu).sin()
        + (151.0 * e1.powi(3) / 96.0) * (6.0 * mu).sin()
        + (1097.0 * e1.powi(4) / 512.0) * (8.0 * mu).sin();
    let (sp, cp) = phi1.sin_cos();
    let tp = sp / cp;
    let c1 = ep2 * cp * cp;
    let t1 = tp * tp;
    let n1 = a / (1.0 - e2 * sp * sp).sqrt();
    let r1 = a * (1.0 - e2) / (1.0 - e2 * sp * sp).powf(1.5);
    let d = (x - fe) / (n1 * k0);
    let lat = phi1
        - (n1 * tp / r1)
            * (d * d / 2.0
                - (5.0 + 3.0 * t1 + 10.0 * c1 - 4.0 * c1 * c1 - 9.0 * ep2) * d.powi(4) / 24.0
                + (61.0 + 90.0 * t1 + 298.0 * c1 + 45.0 * t1 * t1 - 252.0 * ep2 - 3.0 * c1 * c1)
                    * d.powi(6)
                    / 720.0);
    let lon = lon0.to_radians()
        + (d - (1.0 + 2.0 * t1 + c1) * d.powi(3) / 6.0
            + (5.0 - 2.0 * c1 + 28.0 * t1 - 3.0 * c1 * c1 + 8.0 * ep2 + 24.0 * t1 * t1)
                * d.powi(5)
                / 120.0)
            / cp;
    (lon.to_degrees(), lat.to_degrees())
}

#[allow(clippy::too_many_arguments)]
fn lcc_inverse(
    a: f64,
    f: f64,
    lon0: f64,
    lat0: f64,
    lat1: f64,
    lat2: f64,
    k0: f64,
    fe: f64,
    fnorth: f64,
    x: f64,
    y: f64,
) -> (f64, f64) {
    let e2 = f * (2.0 - f);
    let e = e2.sqrt();
    let m = |phi: f64| phi.cos() / (1.0 - e2 * phi.sin().powi(2)).sqrt();
    let t = |phi: f64| {
        (PI / 4.0 - phi / 2.0).tan() / ((1.0 - e * phi.sin()) / (1.0 + e * phi.sin())).powf(e / 2.0)
    };
    let (p0, p1, p2) = (lat0.to_radians(), lat1.to_radians(), lat2.to_radians());
    let n = if (p1 - p2).abs() < 1e-10 {
        p1.sin()
    } else {
        (m(p1).ln() - m(p2).ln()) / (t(p1).ln() - t(p2).ln())
    };
    let ff = m(p1) / (n * t(p1).powf(n));
    let af = a * ff * k0;
    let rho0 = af * t(p0).powf(n);
    let (dx, dy) = (x - fe, rho0 - (y - fnorth));
    let rho = n.signum() * (dx * dx + dy * dy).sqrt();
    let theta = (n.signum() * dx).atan2(n.signum() * dy);
    let tt = (rho / af).powf(1.0 / n);
    let mut phi = PI / 2.0 - 2.0 * tt.atan();
    for _ in 0..8 {
        phi = PI / 2.0
            - 2.0 * (tt * ((1.0 - e * phi.sin()) / (1.0 + e * phi.sin())).powf(e / 2.0)).atan();
    }
    ((theta / n).to_degrees() + lon0, phi.to_degrees())
}

/// Convert a projected bbox to a lon/lat bbox by sampling its border.
pub fn bbox_to_ll(p: &Proj, b: [f64; 4]) -> Option<[f64; 4]> {
    let mut out = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut n = 0;
    for i in 0..=8 {
        let t = i as f64 / 8.0;
        let xs = b[0] + (b[2] - b[0]) * t;
        let ys = b[1] + (b[3] - b[1]) * t;
        for (x, y) in [(xs, b[1]), (xs, b[3]), (b[0], ys), (b[2], ys)] {
            if let Some((lon, lat)) = inverse(p, x, y) {
                out[0] = out[0].min(lon);
                out[1] = out[1].min(lat);
                out[2] = out[2].max(lon);
                out[3] = out[3].max(lat);
                n += 1;
            }
        }
    }
    (n > 0 && out[0] >= -540.0 && out[2] <= 540.0).then_some(out)
}

/// A bbox that looks like plain longitude / latitude.
pub fn looks_geographic(b: [f64; 4]) -> bool {
    b[0] >= -180.5 && b[2] <= 360.5 && b[1] >= -90.5 && b[3] <= 90.5 && b[2] > b[0] - 1e-9
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utm33_roundtrip_known_point() {
        // WGS 84 / UTM 33N: (570000, 4460000) ~ lon 15.82, lat 40.29 (Basilicata)
        let p = from_epsg(32633).unwrap();
        let (lon, lat) = inverse(&p, 570000.0, 4460000.0).unwrap();
        assert!((lon - 15.8226).abs() < 0.01, "{lon}");
        assert!((lat - 40.2915).abs() < 0.01, "{lat}");
    }

    #[test]
    fn gauss_boaga_and_webmerc() {
        let p = from_epsg(3003).unwrap();
        let (lon, lat) = inverse(&p, 1395000.0, 5000000.0).unwrap(); // near Turin
        assert!(
            (lon - 7.68).abs() < 0.05 && (lat - 45.14).abs() < 0.05,
            "{lon} {lat}"
        );
        let (lon, lat) = inverse(&Proj::WebMercator, 1113194.9, 5621521.5).unwrap();
        assert!((lon - 10.0).abs() < 1e-3 && (lat - 45.0).abs() < 1e-3);
    }

    #[test]
    fn esri_wkt() {
        let w = r#"PROJCS["ED_1950_UTM_Zone_33N",GEOGCS["GCS_European_1950",DATUM["D_European_1950",SPHEROID["International_1924",6378388.0,297.0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",15.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
        let p = from_wkt(w, None).unwrap();
        match p {
            Proj::TransverseMercator {
                a, lon0, k0, fe, ..
            } => {
                assert_eq!(a, 6378388.0);
                assert_eq!(lon0, 15.0);
                assert_eq!(k0, 0.9996);
                assert_eq!(fe, 500000.0);
            }
            _ => panic!("{p:?}"),
        }
    }

    #[test]
    fn lcc_france() {
        // RGF93 / Lambert-93 (EPSG:2154): Paris ~ (652000, 6862000) -> 2.35E 48.85N
        let w = r#"PROJCS["RGF93 / Lambert-93",GEOGCS["RGF93",DATUM["Reseau_Geodesique_Francais_1993",SPHEROID["GRS 1980",6378137,298.257222101]]],PROJECTION["Lambert_Conformal_Conic_2SP"],PARAMETER["standard_parallel_1",49],PARAMETER["standard_parallel_2",44],PARAMETER["latitude_of_origin",46.5],PARAMETER["central_meridian",3],PARAMETER["false_easting",700000],PARAMETER["false_northing",6600000]]"#;
        let p = from_wkt(w, None).unwrap();
        let (lon, lat) = inverse(&p, 652000.0, 6862000.0).unwrap();
        assert!(
            (lon - 2.35).abs() < 0.02 && (lat - 48.85).abs() < 0.02,
            "{lon} {lat}"
        );
    }
}
