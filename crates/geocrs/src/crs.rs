//! Lightweight CRS info from WKT (no PROJ): name, explicit EPSG code, or an EPSG
//! code inferred from common ESRI names.

#[derive(Clone, Debug)]
pub struct CrsInfo {
    pub name: String,
    pub epsg: Option<u32>,
    pub epsg_inferred: bool,
    pub wkt: String,
}

pub fn from_wkt(wkt: &str) -> Option<CrsInfo> {
    let wkt = wkt.trim().trim_start_matches('\u{feff}');
    if wkt.is_empty() {
        return None;
    }
    let name = wkt
        .find('[')
        .and_then(|i| {
            let rest = &wkt[i + 1..];
            let a = rest.find('"')?;
            let rest = &rest[a + 1..];
            let b = rest.find('"')?;
            Some(rest[..b].to_string())
        })
        .unwrap_or_else(|| wkt.chars().take(60).collect());

    let mut epsg = last_authority_code(wkt);
    let mut inferred = false;
    if epsg.is_none() {
        epsg = infer_epsg(&name);
        inferred = epsg.is_some();
    }
    Some(CrsInfo {
        name,
        epsg,
        epsg_inferred: inferred,
        wkt: wkt.to_string(),
    })
}

/// Last `AUTHORITY["EPSG","1234"]` or `ID["EPSG",1234]` in the string (top level in WKT1/2).
fn last_authority_code(wkt: &str) -> Option<u32> {
    let up = wkt.to_ascii_uppercase();
    let mut best: Option<(usize, u32)> = None;
    for key in ["AUTHORITY[\"EPSG\",", "ID[\"EPSG\","] {
        let mut start = 0;
        while let Some(p) = up[start..].find(key) {
            let pos = start + p + key.len();
            let digits: String = up[pos..]
                .chars()
                .skip_while(|c| *c == '"' || *c == ' ')
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(code) = digits.parse::<u32>() {
                if best.map(|(bp, _)| pos > bp).unwrap_or(true) {
                    best = Some((pos, code));
                }
            }
            start = pos;
        }
    }
    best.map(|(_, c)| c)
}

pub fn infer_epsg(name: &str) -> Option<u32> {
    let mut n = name
        .to_ascii_lowercase()
        .replace([' ', '-', '/', '(', ')'], "_");
    while n.contains("__") {
        n = n.replace("__", "_");
    }
    let n = n.trim_matches('_');
    let fixed = match n {
        "gcs_wgs_1984" | "wgs_1984" | "wgs_84" | "wgs84" => Some(4326),
        "gcs_european_1950" | "ed50" | "european_1950" => Some(4230),
        "gcs_etrs_1989" | "etrs89" | "etrs_1989" => Some(4258),
        "gcs_monte_mario" | "monte_mario" => Some(4265),
        "monte_mario_italy_1" | "monte_mario_italy_zone_1" => Some(3003),
        "monte_mario_italy_2" | "monte_mario_italy_zone_2" => Some(3004),
        "wgs_1984_web_mercator_auxiliary_sphere" | "wgs_84_pseudo_mercator" | "web_mercator" => {
            Some(3857)
        }
        _ => None,
    };
    if fixed.is_some() {
        return fixed;
    }
    let utm = |prefixes: &[&str]| -> Option<(u32, char)> {
        for p in prefixes {
            if let Some(rest) = n.strip_prefix(p) {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                let hemi = rest[digits.len()..].chars().next().unwrap_or('n');
                let z: u32 = digits.parse().ok()?;
                return Some((z, hemi));
            }
        }
        None
    };
    if let Some((z, h)) = utm(&["wgs_1984_utm_zone_", "wgs_84_utm_zone_", "wgs84_utm_zone_"]) {
        if (1..=60).contains(&z) {
            return Some(if h == 's' { 32700 + z } else { 32600 + z });
        }
    }
    if let Some((z, h)) = utm(&[
        "ed_1950_utm_zone_",
        "ed50_utm_zone_",
        "european_1950_utm_zone_",
    ]) {
        if (28..=38).contains(&z) && h == 'n' {
            return Some(23000 + z);
        }
    }
    if let Some((z, h)) = utm(&["etrs_1989_utm_zone_", "etrs89_utm_zone_"]) {
        if (28..=38).contains(&z) && h == 'n' {
            return Some(25800 + z);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esri_names() {
        assert_eq!(infer_epsg("WGS_1984_UTM_Zone_33N"), Some(32633));
        assert_eq!(infer_epsg("WGS 84 / UTM zone 32S"), Some(32732));
        assert_eq!(infer_epsg("ED_1950_UTM_Zone_33N"), Some(23033));
        assert_eq!(infer_epsg("ETRS_1989_UTM_Zone_32N"), Some(25832));
        assert_eq!(infer_epsg("Monte_Mario_Italy_2"), Some(3004));
        assert_eq!(infer_epsg("GCS_WGS_1984"), Some(4326));
        assert_eq!(infer_epsg("Some_Local_Grid"), None);
    }

    #[test]
    fn wkt_authority() {
        let w = r#"PROJCS["WGS 84 / UTM zone 33N",GEOGCS["WGS 84",AUTHORITY["EPSG","4326"]],AUTHORITY["EPSG","32633"]]"#;
        let c = from_wkt(w).unwrap();
        assert_eq!(c.name, "WGS 84 / UTM zone 33N");
        assert_eq!(c.epsg, Some(32633));
        assert!(!c.epsg_inferred);
        let esri = r#"PROJCS["ED_1950_UTM_Zone_33N",GEOGCS["GCS_European_1950"]]"#;
        let c = from_wkt(esri).unwrap();
        assert_eq!(c.epsg, Some(23033));
        assert!(c.epsg_inferred);
    }
}

/// Names of EPSG codes common in European / oil & gas data (for display only).
pub fn epsg_name(code: u32) -> Option<String> {
    Some(match code {
        4326 => "WGS 84".into(),
        4230 => "ED50".into(),
        4258 => "ETRS89".into(),
        4265 => "Monte Mario".into(),
        4269 => "NAD83".into(),
        4322 => "WGS 72".into(),
        6706 => "RDN2008".into(),
        3003 => "Monte Mario / Italy zone 1".into(),
        3004 => "Monte Mario / Italy zone 2".into(),
        3857 => "WGS 84 / Pseudo-Mercator".into(),
        32601..=32660 => format!("WGS 84 / UTM zone {}N", code - 32600),
        32701..=32760 => format!("WGS 84 / UTM zone {}S", code - 32700),
        23028..=23038 => format!("ED50 / UTM zone {}N", code - 23000),
        25828..=25838 => format!("ETRS89 / UTM zone {}N", code - 25800),
        6707..=6709 => format!("RDN2008 / UTM zone {}N (N-E)", code - 6707 + 32),
        7791..=7793 => format!("RDN2008 / UTM zone {}N", code - 7791 + 32),
        _ => return None,
    })
}
