//! Look & feel: embedded fonts (IBM Plex), color presets, accent color, background
//! color or image with translucent panels.

use std::sync::Arc;

use egui::{
    epaint::Shadow, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Stroke, TextStyle, Theme, Visuals,
};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Preset {
    Slate,
    Midnight,
    Graphite,
    Paper,
    Sand,
}

impl Preset {
    pub const ALL: [Preset; 5] = [
        Preset::Slate,
        Preset::Midnight,
        Preset::Graphite,
        Preset::Paper,
        Preset::Sand,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Preset::Slate => "Slate",
            Preset::Midnight => "Midnight",
            Preset::Graphite => "Graphite",
            Preset::Paper => "Paper",
            Preset::Sand => "Sand",
        }
    }
    pub fn dark(self) -> bool {
        matches!(self, Preset::Slate | Preset::Midnight | Preset::Graphite)
    }
    /// (panel, extreme/background, faint, widget, widget hovered, stroke, text, default accent)
    fn palette(self) -> [[u8; 3]; 8] {
        match self {
            Preset::Slate => [
                [30, 35, 41],
                [22, 26, 31],
                [37, 43, 51],
                [43, 50, 59],
                [55, 63, 74],
                [52, 60, 70],
                [218, 224, 230],
                [63, 180, 166],
            ],
            Preset::Midnight => [
                [17, 25, 39],
                [11, 17, 27],
                [25, 36, 54],
                [30, 43, 64],
                [41, 58, 85],
                [42, 58, 82],
                [214, 224, 238],
                [96, 165, 250],
            ],
            Preset::Graphite => [
                [28, 28, 30],
                [18, 18, 20],
                [38, 38, 41],
                [46, 46, 50],
                [60, 60, 65],
                [56, 56, 60],
                [226, 226, 228],
                [242, 153, 74],
            ],
            Preset::Paper => [
                [247, 247, 245],
                [255, 255, 255],
                [238, 238, 234],
                [231, 231, 226],
                [220, 220, 214],
                [214, 214, 208],
                [36, 41, 47],
                [31, 122, 140],
            ],
            Preset::Sand => [
                [244, 239, 230],
                [251, 248, 242],
                [235, 228, 215],
                [229, 221, 206],
                [218, 208, 190],
                [214, 204, 186],
                [59, 52, 43],
                [181, 101, 43],
            ],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Appearance {
    pub preset: Preset,
    pub accent: Option<[u8; 3]>,
    pub custom_bg: Option<[u8; 3]>,
    pub bg_image: Option<String>,
    pub panel_opacity: f32,
    pub blur: bool,
    pub text_size: f32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            preset: Preset::Paper,
            accent: None,
            custom_bg: None,
            bg_image: None,
            panel_opacity: 0.80,
            blur: true,
            text_size: 14.0,
        }
    }
}

impl Appearance {
    /// Dark mode follows the actual background: a custom light color gives dark text.
    pub fn is_dark(&self) -> bool {
        match self.custom_bg {
            Some(c) => luminance(rgb(c)) < 0.40,
            None => self.preset.dark(),
        }
    }

    pub fn accent(&self) -> Color32 {
        let a = self.accent.unwrap_or(self.preset.palette()[7]);
        Color32::from_rgb(a[0], a[1], a[2])
    }
    /// Base color painted behind everything (also the frame around the image).
    pub fn base(&self) -> Color32 {
        let p = self.preset.palette();
        let c = self.custom_bg.unwrap_or(p[1]);
        Color32::from_rgb(c[0], c[1], c[2])
    }
}

pub const SEMIBOLD: &str = "semibold";

pub fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "plex".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/GB-Sans-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "plex-semibold".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/GB-Sans-SemiBold.ttf"
        ))),
    );
    fonts.font_data.insert(
        "plex-mono".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/GB-Mono-Regular.ttf"
        ))),
    );
    let prop_fallbacks = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_fallbacks = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    if let Some(f) = fonts.families.get_mut(&FontFamily::Proportional) {
        f.insert(0, "plex".into());
    }
    if let Some(f) = fonts.families.get_mut(&FontFamily::Monospace) {
        f.insert(0, "plex-mono".into());
    }
    let mut semi = vec!["plex-semibold".to_string()];
    semi.extend(prop_fallbacks);
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD.into()), semi);
    let _ = mono_fallbacks;
    ctx.set_fonts(fonts);
}

/// WCAG relative luminance (0 = black, 1 = white).
pub fn luminance(c: Color32) -> f32 {
    let f = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}

pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Darken (on light backgrounds) or lighten (on dark ones) `c` until it reaches `min` contrast.
pub fn ensure_contrast(c: Color32, bg: Color32, min: f32) -> Color32 {
    let target = if luminance(bg) > 0.4 {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    let mut out = c;
    let mut t = 0.0;
    while contrast(out, bg) < min && t < 1.0 {
        t += 0.05;
        out = mix(c, target, t);
    }
    out
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn with_alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a.clamp(0.0, 1.0) * 255.0) as u8)
}

/// Apply visuals and spacing. `translucent` = a background image is shown.
pub fn apply(ctx: &Context, a: &Appearance, translucent: bool) {
    let p = a.preset.palette();
    let dark = a.is_dark();
    // Text always readable: if a custom background flips light/dark, use the matching text color.
    let text = if dark == a.preset.dark() {
        rgb(p[6])
    } else if dark {
        Color32::from_rgb(226, 230, 234)
    } else {
        Color32::from_rgb(33, 37, 43)
    };

    // Custom background color: derive the other surfaces from it.
    let (panel, extreme, faint, widget, hovered, stroke) = match a.custom_bg {
        Some(bg) => {
            let b = rgb(bg);
            let toward = if dark { Color32::WHITE } else { Color32::BLACK };
            (
                mix(b, toward, 0.04),
                b,
                mix(b, toward, 0.08),
                mix(b, toward, 0.12),
                mix(b, toward, 0.20),
                mix(b, toward, 0.18),
            )
        }
        None => (
            rgb(p[0]),
            rgb(p[1]),
            rgb(p[2]),
            rgb(p[3]),
            rgb(p[4]),
            rgb(p[5]),
        ),
    };
    let op = if translucent {
        a.panel_opacity.max(0.55)
    } else {
        1.0
    };
    // Accent must stay readable as text (status line, tab underline) on the panels.
    let accent = ensure_contrast(a.accent(), panel, 3.0);

    let mut v = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.panel_fill = with_alpha(panel, op);
    v.window_fill = with_alpha(panel, op.max(0.94));
    v.extreme_bg_color = with_alpha(extreme, (op + 0.1).min(1.0));
    v.faint_bg_color = with_alpha(faint, if translucent { 0.55 } else { 1.0 });
    v.code_bg_color = faint;
    v.text_edit_bg_color = Some(with_alpha(extreme, (op + 0.1).min(1.0)));
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_stroke = Stroke::new(1.0f32, stroke);
    v.window_shadow = Shadow {
        offset: [0, 6],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 110 } else { 40 }),
    };
    v.popup_shadow = Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 100 } else { 35 }),
    };
    v.hyperlink_color = accent;
    v.selection.bg_fill = with_alpha(accent, if dark { 0.42 } else { 0.30 });
    v.selection.stroke = Stroke::new(
        1.0f32,
        if dark {
            Color32::WHITE
        } else {
            mix(accent, Color32::BLACK, 0.4)
        },
    );
    v.collapsing_header_frame = false;
    v.indent_has_left_vline = false;
    v.striped = true;
    v.slider_trailing_fill = true;

    let r = CornerRadius::same(6);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = panel;
    w.noninteractive.weak_bg_fill = panel;
    w.noninteractive.bg_stroke = Stroke::new(1.0f32, with_alpha(stroke, 0.7));
    w.noninteractive.fg_stroke = Stroke::new(1.0f32, text);
    w.noninteractive.corner_radius = r;
    w.inactive.bg_fill = widget;
    w.inactive.weak_bg_fill = with_alpha(widget, 0.85);
    w.inactive.bg_stroke = Stroke::NONE;
    w.inactive.fg_stroke = Stroke::new(1.0f32, text);
    w.inactive.corner_radius = r;
    w.hovered.bg_fill = hovered;
    w.hovered.weak_bg_fill = hovered;
    w.hovered.bg_stroke = Stroke::new(1.0f32, with_alpha(accent, 0.55));
    w.hovered.fg_stroke = Stroke::new(1.5f32, text);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;
    w.active.bg_fill = with_alpha(accent, 0.55);
    w.active.weak_bg_fill = with_alpha(accent, 0.45);
    w.active.bg_stroke = Stroke::new(1.0f32, accent);
    w.active.fg_stroke = Stroke::new(2.0f32, if dark { Color32::WHITE } else { Color32::BLACK });
    w.active.corner_radius = r;
    w.active.expansion = 0.0;
    w.open.bg_fill = hovered;
    w.open.weak_bg_fill = hovered;
    w.open.bg_stroke = Stroke::new(1.0f32, with_alpha(accent, 0.6));
    w.open.fg_stroke = Stroke::new(1.0f32, text);
    w.open.corner_radius = r;

    let theme = if dark { Theme::Dark } else { Theme::Light };
    ctx.set_theme(theme);
    ctx.set_visuals_of(theme, v);

    let size = a.text_size.clamp(11.0, 20.0);
    ctx.style_mut_of(theme, |style| {
        use TextStyle::*;
        style.text_styles.insert(Body, FontId::proportional(size));
        style.text_styles.insert(Button, FontId::proportional(size));
        style
            .text_styles
            .insert(Monospace, FontId::monospace(size - 1.0));
        style
            .text_styles
            .insert(Small, FontId::proportional((size - 2.5).max(9.0)));
        style.text_styles.insert(
            Heading,
            FontId::new(size + 5.0, FontFamily::Name(SEMIBOLD.into())),
        );
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.menu_margin = egui::Margin::same(8);
        style.spacing.window_margin = egui::Margin::same(12);
        style.spacing.interact_size.y = size + 10.0;
        style.spacing.scroll.bar_width = 6.0;
        style.spacing.scroll.floating = true;
        style.interaction.tooltip_delay = 0.35;
        style.interaction.show_tooltips_only_when_still = true;
    });
}

/// Small uppercase section label (sidebar, tables).
pub fn caption(text: &str) -> egui::RichText {
    egui::RichText::new(text.to_uppercase())
        .small()
        .weak()
        .extra_letter_spacing(0.8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_custom_bg_gives_dark_text_and_readable_accent() {
        let a = Appearance {
            preset: Preset::Slate,
            custom_bg: Some([245, 240, 220]),
            accent: Some([250, 230, 120]),
            ..Default::default()
        };
        assert!(!a.is_dark());
        let bg = Color32::from_rgb(245, 240, 220);
        let acc = ensure_contrast(a.accent(), bg, 3.0);
        assert!(contrast(acc, bg) >= 3.0);
        let d = Appearance {
            preset: Preset::Paper,
            custom_bg: Some([20, 25, 30]),
            ..Default::default()
        };
        assert!(d.is_dark());
        assert_eq!(Appearance::default().preset, Preset::Paper);
    }
}
