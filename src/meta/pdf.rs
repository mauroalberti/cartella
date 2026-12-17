//! PDF documents: page count, page size, document info and a rendering of the
//! first page (pure Rust, hayro).

use std::path::Path;

use egui::ColorImage;

const MAX_BYTES: u64 = 300 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct PdfInfo {
    pub pages: usize,
    /// First page size in points (1/72 inch), as displayed (rotation applied)
    pub page_pt: (f32, f32),
    pub version: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
}

impl PdfInfo {
    /// Page size in millimetres with the ISO / US name when it matches.
    pub fn page_size_label(&self) -> String {
        let (w, h) = (
            self.page_pt.0 as f64 * 25.4 / 72.0,
            self.page_pt.1 as f64 * 25.4 / 72.0,
        );
        let (a, b) = (w.min(h), w.max(h));
        const SIZES: [(&str, f64, f64); 9] = [
            ("A0", 841.0, 1189.0),
            ("A1", 594.0, 841.0),
            ("A2", 420.0, 594.0),
            ("A3", 297.0, 420.0),
            ("A4", 210.0, 297.0),
            ("A5", 148.0, 210.0),
            ("Letter", 215.9, 279.4),
            ("Legal", 215.9, 355.6),
            ("Tabloid", 279.4, 431.8),
        ];
        let name = SIZES
            .iter()
            .find(|s| (s.1 - a).abs() < 3.0 && (s.2 - b).abs() < 3.0)
            .map(|s| {
                format!(
                    " ({} {})",
                    s.0,
                    if w > h { "landscape" } else { "portrait" }
                )
            })
            .unwrap_or_default();
        format!("{w:.0} × {h:.0} mm{name}")
    }
}

fn text(b: &Option<Box<[u8]>>) -> Option<String> {
    let b = b.as_deref()?;
    let s = if b.starts_with(&[0xFE, 0xFF]) {
        let u: Vec<u16> = b[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u)
    } else if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&b[3..]).into_owned()
    } else {
        b.iter().map(|&c| c as char).collect()
    };
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn load(path: &Path) -> Result<hayro::hayro_syntax::Pdf, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        return Err("PDF too large for preview (> 300 MB)".into());
    }
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    hayro::hayro_syntax::Pdf::new(data).map_err(|e| match format!("{e:?}") {
        s if s.contains("Encrypt") || s.contains("Password") => "Encrypted PDF".to_string(),
        s => format!("Cannot read PDF: {s}"),
    })
}

/// Document information (runs the parser behind a panic guard).
pub fn read(path: &Path) -> Result<PdfInfo, String> {
    let path = path.to_path_buf();
    std::panic::catch_unwind(move || {
        let pdf = load(&path)?;
        let pages = pdf.pages();
        let page_pt = pages
            .iter()
            .next()
            .map(|p| p.render_dimensions())
            .unwrap_or((0.0, 0.0));
        let md = pdf.metadata();
        Ok(PdfInfo {
            pages: pages.len(),
            page_pt,
            version: format!("{:?}", pdf.version())
                .trim_start_matches("Pdf")
                .chars()
                .enumerate()
                .flat_map(|(i, c)| if i == 1 { vec!['.', c] } else { vec![c] })
                .collect(),
            title: text(&md.title),
            author: text(&md.author),
            creator: text(&md.creator),
            producer: text(&md.producer),
        })
    })
    .unwrap_or_else(|_| Err("This PDF could not be parsed".into()))
}

/// Render the first page so that its long side is about `target` pixels.
pub fn first_page(path: &Path, target: f32) -> Result<ColorImage, String> {
    let path = path.to_path_buf();
    std::panic::catch_unwind(move || {
        use hayro::vello_cpu::color::palette::css::WHITE;
        let pdf = load(&path)?;
        let page = pdf.pages().iter().next().ok_or("no pages")?;
        let (w, h) = page.render_dimensions();
        let scale = (target / w.max(h).max(1.0)).clamp(0.05, 8.0);
        let cache = hayro::RenderCache::new();
        let pm = hayro::render(
            page,
            &cache,
            &hayro::hayro_interpret::InterpreterSettings::default(),
            &hayro::RenderSettings::default(),
            &hayro::PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: WHITE,
            },
        );
        let (pw, ph) = (pm.width() as usize, pm.height() as usize);
        if pw == 0 || ph == 0 {
            return Err("empty page".into());
        }
        Ok(ColorImage::from_rgba_premultiplied(
            [pw, ph],
            pm.data_as_u8_slice(),
        ))
    })
    .unwrap_or_else(|_| Err("This PDF could not be rendered".into()))
}
