//! "Find datasets" window and the data-type filter of the file list.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use egui::{Align, Button, Context, Layout, RichText, Sense, TextEdit, Ui};
use egui_extras::{Column, TableBuilder};

use super::{fmt_int, Action, App, SaveDlg, SaveKind};
use crate::find::{self, Msg, Query, Row};
use crate::meta::extent::Relation;
use crate::paths;
use crate::scan::Kind;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Folder,
    Name,
    Type,
    Size,
    Modified,
}

pub(super) struct FindUi {
    root: String,
    recursive: bool,
    hidden: bool,
    types: Vec<String>,
    use_bbox: bool,
    /// west, south, east, north (as typed)
    bbox: [String; 4],
    relation: Relation,
    rows: Vec<Row>,
    sort: (SortBy, bool),
    selected: Option<usize>,
    rx: Option<Receiver<Msg>>,
    cancel: Arc<AtomicBool>,
    progress: (u64, u64),
    /// Summary of the last finished search
    done: Option<String>,
    error: Option<String>,
}

fn parse_deg(s: &str) -> Option<f64> {
    s.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

fn fmt_deg(v: f64) -> String {
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn fmt_ll(b: [f64; 4]) -> String {
    format!(
        "{}, {} … {}, {}",
        fmt_deg(b[0]),
        fmt_deg(b[1]),
        fmt_deg(b[2]),
        fmt_deg(b[3])
    )
}

impl FindUi {
    fn running(&self) -> bool {
        self.rx.is_some()
    }

    fn types_label(&self) -> String {
        match self.types.len() {
            0 => "All GIS datasets".into(),
            1 => self.types[0].clone(),
            2 => format!("{}, {}", self.types[0], self.types[1]),
            n => format!("{}, {} +{}", self.types[0], self.types[1], n - 2),
        }
    }

    fn sort_rows(&mut self) {
        let (key, desc) = self.sort;
        self.rows.sort_by(|a, b| {
            let o = match key {
                SortBy::Folder => paths::natural_cmp(&a.folder, &b.folder)
                    .then_with(|| paths::natural_cmp(&a.name, &b.name)),
                SortBy::Name => paths::natural_cmp(&a.name, &b.name),
                SortBy::Type => a
                    .type_label
                    .cmp(b.type_label)
                    .then_with(|| paths::natural_cmp(&a.name, &b.name)),
                SortBy::Size => a.size.cmp(&b.size),
                SortBy::Modified => a.modified.cmp(&b.modified),
            };
            if desc {
                o.reverse()
            } else {
                o
            }
        });
    }

    fn query(&self) -> Result<Query, String> {
        let root = PathBuf::from(self.root.trim());
        if self.root.trim().is_empty() || !root.is_dir() {
            return Err("The folder to search does not exist".into());
        }
        let bbox = if self.use_bbox {
            let v: Vec<Option<f64>> = self.bbox.iter().map(|s| parse_deg(s)).collect();
            let (Some(w), Some(s), Some(e), Some(n)) = (v[0], v[1], v[2], v[3]) else {
                return Err("Enter the four limits of the area (decimal degrees)".into());
            };
            if !(-180.0..=180.0).contains(&w) || !(-180.0..=180.0).contains(&e) {
                return Err("Longitudes must be between -180 and 180".into());
            }
            if !(-90.0..=90.0).contains(&s) || !(-90.0..=90.0).contains(&n) {
                return Err("Latitudes must be between -90 and 90".into());
            }
            if w >= e || s >= n {
                return Err("West must be less than East, and South less than North".into());
            }
            Some([w, s, e, n])
        } else {
            None
        };
        Ok(Query {
            root,
            recursive: self.recursive,
            types: self.types.clone(),
            bbox,
            relation: self.relation,
            include_hidden: self.hidden,
        })
    }
}

impl App {
    pub(super) fn open_find(&mut self) {
        if self.find.is_some() {
            return;
        }
        let root = self
            .ps
            .cur_dir
            .as_ref()
            .map(|d| paths::display(d))
            .unwrap_or_default();
        let types = self.ps.type_filter.iter().cloned().collect();
        let s = &self.settings;
        self.find = Some(FindUi {
            root,
            recursive: true,
            hidden: s.show_hidden,
            types,
            use_bbox: s.find_bbox.is_some(),
            bbox: match s.find_bbox {
                Some(b) => b.map(fmt_deg),
                None => Default::default(),
            },
            relation: s.find_relation,
            rows: Vec::new(),
            sort: (SortBy::Folder, false),
            selected: None,
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            progress: (0, 0),
            done: None,
            error: None,
        });
    }

    /// Data-type filter next to the filter box: types present in this folder.
    pub(super) fn type_filter_combo(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let mut counts: Vec<(&'static str, Kind, usize)> = Vec::new();
        for it in &self.ps.items {
            if it.kind == Kind::Folder || (it.hidden && !self.settings.show_hidden) {
                continue;
            }
            match counts.iter_mut().find(|c| c.0 == it.type_label) {
                Some(c) => c.2 += 1,
                None => counts.push((it.type_label, it.kind, 1)),
            }
        }
        counts.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(b.0)));
        let active = self.ps.type_filter.clone();
        let text = match &active {
            Some(t) => RichText::new(t).strong().color(ui.visuals().hyperlink_color),
            None => RichText::new("All types"),
        };
        let mut pick: Option<Option<String>> = None;
        egui::ComboBox::from_id_salt("type_filter")
            .selected_text(text)
            .width(150.0)
            .height(420.0)
            .show_ui(ui, |ui| {
                if ui.selectable_label(active.is_none(), "All types").clicked() {
                    pick = Some(None);
                }
                if let Some(t) = &active {
                    if !counts.iter().any(|c| c.0 == t) {
                        // keep the active type visible even if this folder has none
                        let _ = ui.selectable_label(true, format!("{t}  (0)"));
                    }
                }
                ui.separator();
                for (label, kind, n) in &counts {
                    let sel = active.as_deref() == Some(*label);
                    let r = ui
                        .horizontal(|ui| {
                            crate::icons::icon(ui, *kind, 14.0);
                            ui.selectable_label(sel, format!("{label}  ({n})"))
                        })
                        .inner;
                    if r.clicked() {
                        pick = Some(Some(label.to_string()));
                    }
                }
            })
            .response
            .on_hover_text("Show only one type of dataset (folders stay visible). Kept while you move between folders.");
        if let Some(p) = pick {
            if p != self.ps.type_filter {
                self.ps.type_filter = p;
                actions.push(Action::RebuildView);
            }
        }
    }

    fn poll_find(&mut self) {
        let Some(f) = self.find.as_mut() else { return };
        let Some(rx) = f.rx.as_ref() else { return };
        let mut new_rows = false;
        let mut finished = None;
        while let Ok(m) = rx.try_recv() {
            match m {
                Msg::Progress { dirs, checked } => f.progress = (dirs, checked),
                Msg::Row(r) => {
                    f.rows.push(r);
                    new_rows = true;
                }
                Msg::Done {
                    cancelled,
                    no_extent,
                    unreadable_dirs,
                } => finished = Some((cancelled, no_extent, unreadable_dirs)),
            }
        }
        if new_rows {
            f.sort_rows();
            f.selected = None;
        }
        if let Some((cancelled, no_extent, unreadable)) = finished {
            f.rx = None;
            let mut msg = format!(
                "{} found · {} datasets checked in {} folders",
                fmt_int(f.rows.len() as u64),
                fmt_int(f.progress.1),
                fmt_int(f.progress.0)
            );
            if cancelled {
                msg.push_str(" · stopped");
            }
            if no_extent > 0 {
                msg.push_str(&format!(
                    " · {} without a usable extent or CRS (not shown)",
                    fmt_int(no_extent)
                ));
            }
            if unreadable > 0 {
                msg.push_str(&format!(" · {unreadable} folders not readable"));
            }
            f.done = Some(msg);
        } else {
            self.ctx
                .request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    pub(super) fn find_window(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        self.poll_find();
        let sel_ll = self.vis.as_ref().and_then(|v| v.ll_bbox);
        let cur_dir = self.ps.cur_dir.clone();
        let open_qgis = self.settings.open_gis_in_qgis;
        let Some(mut f) = self.find.take() else { return };
        let mut open = true;
        let mut start = false;
        let mut export = false;
        let mut close = false;
        egui::Window::new("Find datasets")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size(egui::vec2(980.0, 620.0))
            .min_width(620.0)
            .show(ctx, |ui| {
                let running = f.running();
                egui::Grid::new("find_q")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Look in");
                        ui.horizontal(|ui| {
                            ui.add_enabled(
                                !running,
                                TextEdit::singleline(&mut f.root)
                                    .id_salt("find_root")
                                    .desired_width(520.0),
                            );
                            if ui
                                .add_enabled(!running && cur_dir.is_some(), Button::new("Current folder"))
                                .clicked()
                            {
                                if let Some(d) = &cur_dir {
                                    f.root = paths::display(d);
                                }
                            }
                        });
                        ui.end_row();
                        ui.label("");
                        ui.horizontal(|ui| {
                            ui.add_enabled(!running, egui::Checkbox::new(&mut f.recursive, "Include subfolders"));
                            ui.add_enabled(!running, egui::Checkbox::new(&mut f.hidden, "Hidden files and folders"));
                        });
                        ui.end_row();

                        ui.label("Types");
                        ui.add_enabled_ui(!running, |ui| {
                            ui.menu_button(format!("{}  ⏷", f.types_label()), |ui| {
                                if ui
                                    .selectable_label(f.types.is_empty(), "All GIS datasets")
                                    .clicked()
                                {
                                    f.types.clear();
                                }
                                ui.separator();
                                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                                    for t in find::TYPES {
                                        let mut on = f.types.iter().any(|x| x == t);
                                        if ui.checkbox(&mut on, *t).changed() {
                                            if on {
                                                f.types.push(t.to_string());
                                            } else {
                                                f.types.retain(|x| x != t);
                                            }
                                        }
                                    }
                                });
                            });
                        });
                        ui.end_row();

                        ui.label("Area");
                        ui.add_enabled(
                            !running,
                            egui::Checkbox::new(
                                &mut f.use_bbox,
                                "Only datasets in this area (longitude / latitude, WGS 84, decimal degrees)",
                            ),
                        );
                        ui.end_row();
                        if f.use_bbox {
                            ui.label("");
                            ui.add_enabled_ui(!running, |ui| {
                                ui.horizontal(|ui| {
                                    for (i, l) in ["West", "South", "East", "North"].iter().enumerate() {
                                        ui.label(RichText::new(*l).weak());
                                        ui.add(
                                            TextEdit::singleline(&mut f.bbox[i])
                                                .id_salt(("find_bb", i))
                                                .desired_width(72.0)
                                                .hint_text(["9.5", "44.0", "10.8", "45.3"][i]),
                                        );
                                    }
                                    if ui
                                        .add_enabled(sel_ll.is_some(), Button::new("From selected dataset"))
                                        .on_hover_text("Use the extent of the dataset selected in the browser")
                                        .on_disabled_hover_text("Select a dataset with a known location in the browser")
                                        .clicked()
                                    {
                                        if let Some(b) = sel_ll {
                                            f.bbox = b.map(fmt_deg);
                                        }
                                    }
                                });
                            });
                            ui.end_row();
                            ui.label("");
                            ui.add_enabled_ui(!running, |ui| {
                                ui.horizontal(|ui| {
                                    ui.radio_value(&mut f.relation, Relation::Intersects, "Overlapping the area");
                                    ui.radio_value(&mut f.relation, Relation::Within, "Entirely inside the area");
                                });
                            });
                            ui.end_row();
                        }
                    });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if running {
                        if ui.button("Stop").clicked() {
                            f.cancel.store(true, Ordering::Relaxed);
                        }
                        ui.spinner();
                        ui.label(
                            RichText::new(format!(
                                "Searching… {} folders, {} datasets checked, {} found",
                                fmt_int(f.progress.0),
                                fmt_int(f.progress.1),
                                fmt_int(f.rows.len() as u64)
                            ))
                            .weak(),
                        );
                    } else {
                        if ui.button(RichText::new("Search").strong()).clicked() {
                            start = true;
                        }
                        if let Some(e) = &f.error {
                            ui.colored_label(ui.visuals().warn_fg_color, e);
                        } else if let Some(d) = &f.done {
                            ui.label(RichText::new(d).weak());
                        }
                    }
                });
                ui.separator();

                // results
                let bottom_h = 34.0;
                // keep the whole window on screen: the table scrolls
                let avail = (ctx.content_rect().height() - ui.min_rect().height() - bottom_h - 120.0)
                    .clamp(200.0, 640.0);
                let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
                let mut clicked: Option<usize> = None;
                let mut dbl: Option<usize> = None;
                let mut resort: Option<SortBy> = None;
                ui.allocate_ui(egui::vec2(ui.available_width(), avail), |ui| {
                    ui.set_min_height(avail);
                    if f.rows.is_empty() {
                        ui.add_space(20.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(if f.done.is_some() {
                                    "No dataset matches"
                                } else {
                                    "Choose where to look, the types and, if you like, an area; then Search"
                                })
                                .weak(),
                            );
                        });
                        return;
                    }
                    let sort = f.sort;
                    let arrow = |k: SortBy| {
                        if sort.0 == k {
                            if sort.1 { " ⏶" } else { " ⏷" }
                        } else {
                            ""
                        }
                    };
                    TableBuilder::new(ui)
                        .id_salt("find_results")
                        .striped(true)
                        .resizable(true)
                        .sense(Sense::click())
                        .cell_layout(Layout::left_to_right(Align::Center))
                        .column(Column::initial(200.0).at_least(80.0).clip(true))
                        .column(Column::initial(120.0).at_least(60.0).clip(true))
                        .column(Column::initial(150.0).at_least(60.0).clip(true))
                        .column(Column::initial(170.0).at_least(60.0).clip(true))
                        .column(Column::initial(200.0).at_least(60.0).clip(true))
                        .column(Column::initial(190.0).at_least(60.0).clip(true))
                        .column(Column::initial(70.0).at_least(45.0))
                        .column(Column::remainder().at_least(125.0).clip(true))
                        .min_scrolled_height(0.0)
                        .max_scroll_height(avail)
                        .auto_shrink([false, false])
                        .header(row_h + 2.0, |mut h| {
                            let mut head = |h: &mut egui_extras::TableRow, t: &str, k: Option<SortBy>| {
                                h.col(|ui| {
                                    let txt = format!("{t}{}", k.map(arrow).unwrap_or(""));
                                    let r = ui.add(
                                        Button::new(crate::theme::caption(&txt)).frame(false),
                                    );
                                    if let (Some(k), true) = (k, r.clicked()) {
                                        resort = Some(k);
                                    }
                                });
                            };
                            head(&mut h, "Name", Some(SortBy::Name));
                            head(&mut h, "Type", Some(SortBy::Type));
                            head(&mut h, "Folder", Some(SortBy::Folder));
                            head(&mut h, "CRS", None);
                            head(&mut h, "Description", None);
                            head(&mut h, "Extent (lon, lat)", None);
                            head(&mut h, "Size", Some(SortBy::Size));
                            head(&mut h, "Modified", Some(SortBy::Modified));
                        })
                        .body(|body| {
                            body.rows(row_h, f.rows.len(), |mut row| {
                                let i = row.index();
                                let r = &f.rows[i];
                                row.set_selected(f.selected == Some(i));
                                row.col(|ui| {
                                    crate::icons::icon(ui, r.kind, 14.0);
                                    ui.add(egui::Label::new(&r.name).truncate().selectable(false));
                                });
                                row.col(|ui| {
                                    ui.add(egui::Label::new(RichText::new(r.type_label).weak()).truncate().selectable(false));
                                });
                                row.col(|ui| {
                                    ui.add(egui::Label::new(&r.folder).truncate().selectable(false));
                                });
                                row.col(|ui| {
                                    ui.add(egui::Label::new(r.sum.crs_label()).truncate().selectable(false));
                                });
                                row.col(|ui| {
                                    ui.add(egui::Label::new(RichText::new(&r.sum.info).weak()).truncate().selectable(false));
                                });
                                row.col(|ui| {
                                    let t = r.sum.ll.map(fmt_ll).unwrap_or_default();
                                    ui.add(egui::Label::new(RichText::new(t).monospace().small()).truncate().selectable(false));
                                });
                                row.col(|ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(paths::human_size(r.size));
                                    });
                                });
                                row.col(|ui| {
                                    ui.label(RichText::new(paths::fmt_time(r.modified)).weak());
                                });
                                let resp = row.response();
                                if resp.double_clicked() {
                                    dbl = Some(i);
                                } else if resp.clicked() {
                                    clicked = Some(i);
                                }
                                resp.on_hover_text(paths::display(&r.path));
                            });
                        });
                });
                if let Some(k) = resort {
                    f.sort = if f.sort.0 == k { (k, !f.sort.1) } else { (k, false) };
                    f.sort_rows();
                    f.selected = None;
                }
                if let Some(i) = clicked.or(dbl) {
                    f.selected = Some(i);
                    actions.push(Action::RevealPath(f.rows[i].path.clone()));
                }
                if let Some(i) = dbl {
                    let r = &f.rows[i];
                    actions.push(if open_qgis && r.kind.is_gis() && r.kind != Kind::Table {
                        Action::OpenInQgis(r.path.clone())
                    } else {
                        Action::OpenPath(r.path.clone())
                    });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!f.rows.is_empty() && !f.running(), Button::new("Export CSV…"))
                        .on_hover_text("Path, type, CRS, description, extent (native and lon/lat), size and date of every row")
                        .clicked()
                    {
                        export = true;
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                    ui.label(
                        RichText::new("Click a row to show it in the browser · double-click to open it")
                            .weak()
                            .small(),
                    );
                });
            });
        if start {
            match f.query() {
                Ok(q) => {
                    self.settings.find_bbox = q.bbox;
                    self.settings.find_relation = q.relation;
                    f.error = None;
                    f.done = None;
                    f.rows.clear();
                    f.selected = None;
                    f.progress = (0, 0);
                    f.cancel = Arc::new(AtomicBool::new(false));
                    let (tx, rx) = std::sync::mpsc::channel();
                    find::spawn(q, tx, f.cancel.clone(), self.ctx.clone());
                    f.rx = Some(rx);
                }
                Err(e) => f.error = Some(e),
            }
        }
        if export {
            let dir = PathBuf::from(f.root.trim());
            let stamp = chrono::Local::now().format("%Y%m%d_%H%M");
            self.save_dlg = Some(SaveDlg {
                kind: SaveKind::Find(Arc::new(f.rows.clone())),
                dir,
                name: format!("cartella_search_{stamp}.csv"),
                layer: 0,
                delim: 0,
                bom: cfg!(windows),
                xy: false,
                png: false,
                confirm: false,
                error: None,
            });
        }
        if !open || close {
            f.cancel.store(true, Ordering::Relaxed);
            return;
        }
        self.find = Some(f);
    }
}
