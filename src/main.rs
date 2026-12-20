#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod apps;
mod background;
mod figure;
mod find;
mod icons;
mod launch;
mod meta;
mod paths;
use geocrs::proj;
mod qgis_link;
mod render;
mod scan;
mod theme;
mod tree;
mod vfs;

/// The program was called GeoBrowse: carry its settings (favorites, appearance…) over once.
fn migrate_settings() {
    let (Some(new), Some(old)) = (
        eframe::storage_dir("Cartella"),
        eframe::storage_dir("GeoBrowse"),
    ) else {
        return;
    };
    let (n, o) = (new.join("app.ron"), old.join("app.ron"));
    if !n.exists() && o.exists() && std::fs::create_dir_all(&new).is_ok() {
        let _ = std::fs::copy(&o, &n);
    }
}

fn main() -> eframe::Result<()> {
    migrate_settings();
    let start_path = std::env::args().nth(1);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Cartella")
            .with_inner_size([1280.0, 760.0])
            .with_min_inner_size([700.0, 400.0])
            .with_icon(app_icon()),
        persist_window: true,
        ..Default::default()
    };
    eframe::run_native(
        "Cartella",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, start_path)))),
    )
}

/// Small procedurally drawn icon: a folder with a map pin.
fn app_icon() -> egui::IconData {
    const N: usize = 32;
    let mut rgba = vec![0u8; N * N * 4];
    for y in 0..N {
        for x in 0..N {
            let i = (y * N + x) * 4;
            let (xf, yf) = (x as f32, y as f32);
            let mut c: Option<[u8; 4]> = None;
            // folder tab + body
            if (3..14).contains(&x) && (6..10).contains(&y) {
                c = Some([214, 160, 46, 255]);
            }
            if (3..29).contains(&x) && (9..27).contains(&y) {
                c = Some([240, 186, 64, 255]);
            }
            // pin (circle + tip)
            let (cx, cy) = (20.0, 15.0);
            let d = ((xf - cx).powi(2) + (yf - cy).powi(2)).sqrt();
            if d <= 6.0 || (yf > cy && yf < 25.0 && (xf - cx).abs() < (25.0 - yf) * 0.6) {
                c = Some([40, 110, 200, 255]);
            }
            if d <= 2.2 {
                c = Some([255, 255, 255, 255]);
            }
            if let Some(c) = c {
                rgba[i..i + 4].copy_from_slice(&c);
            }
        }
    }
    egui::IconData {
        rgba,
        width: N as u32,
        height: N as u32,
    }
}
