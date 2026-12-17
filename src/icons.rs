//! Small vector icons painted with egui shapes (no image assets, crisp at any DPI).

use egui::{pos2, vec2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui};

use crate::scan::Kind;

const FOLDER: Color32 = Color32::from_rgb(230, 178, 58);
const FOLDER_DARK: Color32 = Color32::from_rgb(196, 146, 36);
const GREEN: Color32 = Color32::from_rgb(60, 160, 90);
const BLUE: Color32 = Color32::from_rgb(60, 120, 210);
const TEAL: Color32 = Color32::from_rgb(30, 150, 150);
const PURPLE: Color32 = Color32::from_rgb(130, 100, 200);
const RED: Color32 = Color32::from_rgb(210, 80, 70);
const ORANGE: Color32 = Color32::from_rgb(225, 130, 50);

pub fn icon(ui: &mut Ui, kind: Kind, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    paint(ui, rect, kind);
}

fn p(r: Rect, x: f32, y: f32) -> Pos2 {
    // coordinates in a 16x16 design grid
    pos2(
        r.left() + x / 16.0 * r.width(),
        r.top() + y / 16.0 * r.height(),
    )
}

fn rr(r: Rect, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
    Rect::from_min_max(p(r, x0, y0), p(r, x1, y1))
}

pub fn paint(ui: &Ui, r: Rect, kind: Kind) {
    let pt = ui.painter();
    let s = r.width() / 16.0;
    let ink = ui.visuals().text_color().gamma_multiply(0.75);
    let thin = Stroke::new(1.0 * s.max(1.0), ink);
    let page = |pt: &egui::Painter| {
        pt.rect_filled(
            rr(r, 3.0, 1.0, 13.0, 15.0),
            CornerRadius::same(1),
            ui.visuals().extreme_bg_color,
        );
        pt.rect_stroke(
            rr(r, 3.0, 1.0, 13.0, 15.0),
            CornerRadius::same(1),
            thin,
            StrokeKind::Inside,
        );
    };
    match kind {
        Kind::Folder => {
            pt.rect_filled(
                rr(r, 1.0, 3.0, 7.0, 6.0),
                CornerRadius::same(1),
                FOLDER_DARK,
            );
            pt.rect_filled(rr(r, 1.0, 5.0, 15.0, 14.0), CornerRadius::same(2), FOLDER);
        }
        Kind::FileGdb => {
            for (i, y) in [2.0, 6.5, 11.0].iter().enumerate() {
                let c = if i == 0 {
                    PURPLE
                } else {
                    PURPLE.gamma_multiply(0.85)
                };
                pt.rect_filled(
                    rr(r, 2.0, *y, 14.0, y + 3.5),
                    CornerRadius::same((2.0 * s) as u8),
                    c,
                );
            }
        }
        Kind::Shapefile | Kind::Vector => {
            let pts = vec![
                p(r, 2.0, 12.0),
                p(r, 6.0, 5.0),
                p(r, 10.0, 10.0),
                p(r, 14.0, 3.0),
            ];
            pt.line(pts.clone(), Stroke::new(1.8 * s, GREEN));
            for q in pts {
                pt.rect_filled(
                    Rect::from_center_size(q, vec2(3.2 * s, 3.2 * s)),
                    CornerRadius::ZERO,
                    GREEN.gamma_multiply(0.8),
                );
            }
        }
        Kind::Raster => {
            let cols = [
                [
                    Color32::from_rgb(70, 140, 70),
                    Color32::from_rgb(120, 170, 80),
                    Color32::from_rgb(190, 170, 90),
                ],
                [
                    Color32::from_rgb(80, 120, 200),
                    Color32::from_rgb(90, 160, 90),
                    Color32::from_rgb(160, 130, 80),
                ],
                [
                    Color32::from_rgb(60, 100, 190),
                    Color32::from_rgb(70, 130, 200),
                    Color32::from_rgb(100, 160, 90),
                ],
            ];
            for (j, row) in cols.iter().enumerate() {
                for (i, c) in row.iter().enumerate() {
                    let x = 2.0 + i as f32 * 4.0;
                    let y = 2.0 + j as f32 * 4.0;
                    pt.rect_filled(rr(r, x, y, x + 4.0, y + 4.0), CornerRadius::ZERO, *c);
                }
            }
            pt.rect_stroke(
                rr(r, 2.0, 2.0, 14.0, 14.0),
                CornerRadius::ZERO,
                thin,
                StrokeKind::Outside,
            );
        }
        Kind::GeoPackage => {
            pt.rect_filled(
                rr(r, 1.5, 1.5, 14.5, 14.5),
                CornerRadius::same((3.0 * s) as u8),
                TEAL,
            );
            let w = Stroke::new(1.6 * s, Color32::WHITE);
            pt.line(
                vec![
                    p(r, 4.0, 11.0),
                    p(r, 7.0, 6.0),
                    p(r, 9.5, 9.0),
                    p(r, 12.0, 4.5),
                ],
                w,
            );
        }
        Kind::Table => {
            let b = rr(r, 1.5, 2.5, 14.5, 13.5);
            pt.rect_filled(b, CornerRadius::same(1), ui.visuals().extreme_bg_color);
            pt.rect_filled(
                rr(r, 1.5, 2.5, 14.5, 5.5),
                CornerRadius::same(1),
                BLUE.gamma_multiply(0.8),
            );
            for y in [8.0, 10.75] {
                pt.line_segment([p(r, 1.5, y), p(r, 14.5, y)], thin);
            }
            for x in [6.0, 10.0] {
                pt.line_segment([p(r, x, 5.5), p(r, x, 13.5)], thin);
            }
            pt.rect_stroke(b, CornerRadius::same(1), thin, StrokeKind::Inside);
        }
        Kind::Seismic => {
            for (k, x0) in [3.5f32, 8.0, 12.5].iter().enumerate() {
                let pts: Vec<Pos2> = (0..=14)
                    .map(|i| {
                        let y = 1.0 + i as f32;
                        let a = ((i as f32 * 0.9 + k as f32 * 1.3).sin()) * 1.8;
                        p(r, x0 + a, y)
                    })
                    .collect();
                pt.line(pts, Stroke::new(1.3 * s, if k == 1 { BLUE } else { ink }));
            }
        }
        Kind::PointCloud => {
            let dots = [
                (3.0, 11.0),
                (5.5, 8.0),
                (7.0, 12.5),
                (8.5, 6.0),
                (10.0, 9.5),
                (12.5, 5.0),
                (13.0, 11.5),
                (6.0, 4.0),
                (11.0, 13.0),
                (3.5, 6.0),
            ];
            for (i, (x, y)) in dots.iter().enumerate() {
                let c = if i % 3 == 0 { ORANGE } else { GREEN };
                pt.circle_filled(p(r, *x, *y), 1.3 * s, c);
            }
        }
        Kind::WellLog => {
            pt.line_segment([p(r, 3.0, 1.0), p(r, 3.0, 15.0)], thin);
            let pts: Vec<Pos2> = (0..=14)
                .map(|i| {
                    let y = 1.0 + i as f32;
                    let x = 8.0 + ((i as f32 * 1.7).sin() + (i as f32 * 0.6).cos()) * 2.6;
                    p(r, x, y)
                })
                .collect();
            pt.line(pts, Stroke::new(1.5 * s, RED));
        }
        Kind::Text | Kind::Other => {
            page(pt);
            if kind == Kind::Text {
                for y in [4.5, 7.0, 9.5, 12.0] {
                    pt.line_segment([p(r, 5.0, y), p(r, 11.0, y)], thin);
                }
            }
        }
        Kind::Document => {
            page(pt);
            pt.rect_filled(rr(r, 3.0, 1.0, 13.0, 5.0), CornerRadius::same(1), RED);
        }
        Kind::Project => {
            for (i, c) in [BLUE.gamma_multiply(0.6), GREEN, ORANGE].iter().enumerate() {
                let o = i as f32 * 3.0;
                let pts = vec![
                    p(r, 8.0, 2.0 + o),
                    p(r, 14.0, 5.0 + o),
                    p(r, 8.0, 8.0 + o),
                    p(r, 2.0, 5.0 + o),
                ];
                pt.add(egui::Shape::convex_polygon(pts, *c, Stroke::NONE));
            }
        }
        Kind::Archive => {
            pt.rect_filled(
                rr(r, 2.0, 2.0, 14.0, 14.0),
                CornerRadius::same(2),
                FOLDER_DARK,
            );
            for i in 0..5 {
                let y = 3.0 + i as f32 * 2.2;
                pt.rect_filled(
                    rr(r, 7.0, y, 9.0, y + 1.1),
                    CornerRadius::ZERO,
                    Color32::from_gray(60),
                );
            }
        }
    }
}
