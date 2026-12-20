//! The egui application: toolbar, sidebar, file list, details panel.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

use egui::text::{CCursor, CCursorRange};
use egui::{
    Align, Button, CollapsingHeader, Color32, Context, Event, Grid, Key, Label, Layout, Modifiers,
    PointerButton, RichText, ScrollArea, Sense, TextEdit, TextStyle, TextWrapMode, Ui,
};
use egui_extras::{Column, TableBuilder};

mod find_ui;
use serde::{Deserialize, Serialize};

use crate::meta::{self, preview::Visuals, Details};
use crate::paths::{self, CopyFormat};
use crate::scan::{self, Item, Kind, RawEntry, ScanMsg};

struct HoverPrev {
    tex: Option<egui::TextureHandle>,
    facts: Vec<String>,
    text: Option<String>,
}

enum DetMsg {
    Details(u64, Details),
    Visuals(u64, Visuals),
    Stats(u64, Option<Result<meta::stats::Stats, String>>),
    GpkgRows(u64, String, Result<meta::gpkg::TablePreview, String>),
    GpkgStats(u64, String, Result<meta::stats::Stats, String>),
    Hires(
        u64,
        f32,
        egui::Vec2,
        bool,
        egui::ColorImage,
        Option<std::sync::Arc<meta::pick::GridPick>>,
    ),
    Attrs(u64, String, Result<Vec<(String, String)>, String>),
    /// The dataset as read (the extracted copy, for members of a zip archive)
    Item(u64, Item),
}

#[derive(Default)]
struct VisState {
    loading: bool,
    preview: Option<egui::TextureHandle>,
    preview_alt: Option<egui::TextureHandle>,
    alt_labels: Option<(String, String)>,
    alt_note: Option<String>,
    // zoom / pan of the preview
    zoom: f32,
    center: egui::Vec2,
    scene: Option<std::sync::Arc<meta::preview::VectorScene>>,
    scene_alt: Option<std::sync::Arc<meta::preview::VectorScene>>,
    hires: Option<(egui::TextureHandle, f32, egui::Vec2, bool)>,
    hires_req: Option<(f32, egui::Vec2, bool)>,
    last_change: f64,
    /// previous views, for "Back"
    history: Vec<(f32, egui::Vec2)>,
    grid: Option<std::sync::Arc<meta::pick::GridPick>>,
    grid_alt: Option<std::sync::Arc<meta::pick::GridPick>>,
    uses_ramp: bool,
    large: Option<meta::preview::LargeRaster>,
    /// produced by a forced full-resolution read
    full: bool,
    preview_note: Option<String>,
    legend: Vec<(String, [u8; 4])>,
    world: Option<egui::TextureHandle>,
    region: Option<egui::TextureHandle>,
    ll_bbox: Option<[f64; 4]>,
    location_note: Option<String>,
    /// mosaic: zooming re-renders it from the sources
    mosaic: Option<std::sync::Arc<meta::mosaic::MosaicScene>>,
    /// values behind the sharp re-render of a zoomed mosaic
    hires_grid: Option<std::sync::Arc<meta::pick::GridPick>>,
}

impl VisState {
    /// Values for identify: the zoomed re-render when it matches the view.
    fn pick_grid(&self, alt: bool) -> Option<std::sync::Arc<meta::pick::GridPick>> {
        if !alt && self.zoom > 1.01 {
            if let (Some(g), Some((_, z, c, a))) = (&self.hires_grid, &self.hires) {
                if (*z - self.zoom).abs() < 1e-4 && (*c - self.center).length() < 1e-6 && !*a {
                    return Some(g.clone());
                }
            }
        }
        if alt {
            self.grid_alt.clone()
        } else {
            self.grid.clone()
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Favorite {
    pub name: String,
    pub path: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Name,
    Type,
    Size,
    Modified,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub favorites: Vec<Favorite>,
    pub recent: Vec<String>,
    pub last_dir: Option<String>,
    pub show_sidecars: bool,
    pub show_hidden: bool,
    pub gis_only: bool,
    pub prefer_unc: bool,
    pub sort: SortKey,
    pub sort_desc: bool,
    pub appearance: crate::theme::Appearance,
    pub ui_version: u32,
    /// Last area used in Find datasets (west, south, east, north)
    pub find_bbox: Option<[f64; 4]>,
    pub find_relation: crate::meta::extent::Relation,
    pub open_gis_in_qgis: bool,
    pub qgis_path: String,
    pub split: bool,
    pub other_dir: Option<String>,
    /// Color scale for value-colored previews (index into render::RAMPS)
    pub ramp: usize,
    /// Send datasets to an already running QGIS (Cartella Link plugin) when possible
    pub qgis_link: bool,
    pub rustgis_path: String,
    pub saga_path: String,
    pub grass_path: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            favorites: Vec::new(),
            recent: Vec::new(),
            last_dir: None,
            show_sidecars: false,
            show_hidden: false,
            gis_only: false,
            prefer_unc: true,
            sort: SortKey::Name,
            sort_desc: false,
            appearance: Default::default(),
            ui_version: 2,
            find_bbox: None,
            find_relation: Default::default(),
            open_gis_in_qgis: true,
            qgis_path: String::new(),
            split: false,
            other_dir: None,
            ramp: 0,
            qgis_link: true,
            rustgis_path: String::new(),
            saga_path: String::new(),
            grass_path: String::new(),
        }
    }
}

enum Action {
    Navigate(PathBuf),
    NavigateInput(String),
    Open(usize),
    Click(usize, Modifiers),
    RightClick(usize),
    CopySel(CopyFormat),
    CopyDatasetFiles(usize),
    CopyText(String, String),
    ShowInExplorer(PathBuf),
    AddFavorite(PathBuf),
    RemoveFavorite(usize),
    MoveFavorite(usize, isize),
    StartRenameFavorite(usize),
    Sort(SortKey),
    ToggleExpand(usize),
    SetBackground(PathBuf),
    ToggleSplit,
    SwitchPane,
    Activate,
    ClearTree,
    OpenSelInQgis,
    OpenInQgis(PathBuf),
    OpenSelWith(crate::apps::ExtApp),
    OpenWith(crate::apps::ExtApp, PathBuf),
    InstallQgisPlugin,
    ClearBackground,
    ReloadBackground,
    SelectSidecar(usize, usize),
    SelectSub(usize, usize),
    RevealPath(PathBuf),
    /// QGIS layer URI (file|layername=x) and the file to open when QGIS must start
    OpenQgisLayer(PathBuf, PathBuf),
    OpenPath(PathBuf),
    Back,
    Forward,
    Up,
    Refresh,
    Regroup,
    RebuildView,
    OpenFind,
    /// Build a virtual mosaic of these rasters (shown in `dir`)
    MakeMosaic(PathBuf, Vec<Item>),
    /// Save the mosaic at this (virtual) path as VRT or GeoTIFF
    SaveMosaic(PathBuf),
    CancelMosaicSave,
}

/// Everything that belongs to one file pane (two of them in split view).
#[derive(Default)]
struct PaneState {
    cur_dir: Option<PathBuf>,
    back: Vec<PathBuf>,
    fwd: Vec<PathBuf>,
    address: String,
    raw: Vec<RawEntry>,
    items: Vec<Item>,
    view: Vec<usize>,
    loading: bool,
    load_error: Option<String>,
    scan_gen: u64,
    pending_select: Option<String>,
    selected: BTreeSet<usize>,
    anchor: Option<usize>,
    cursor: Option<usize>,
    scroll_to: Option<usize>,
    filter: String,
    /// Show only this data type (type label), folders excepted
    type_filter: Option<String>,
    expanded: std::collections::HashSet<usize>,
    sel_sidecar: Option<(usize, usize)>,
    /// selected layer inside a GeoPackage / project row: (item, layer)
    sel_sub: Option<(usize, usize)>,
}

pub struct App {
    ctx: Context,
    settings: Settings,

    /// State of the active file pane
    ps: PaneState,
    /// State of the other pane (split view)
    other: PaneState,
    active: usize,
    scan_counter: u64,
    tree: crate::tree::Tree,

    focus_address: bool,

    scan_tx: Sender<ScanMsg>,
    scan_rx: Receiver<ScanMsg>,

    focus_filter: bool,

    details: Details,
    details_for: Option<PathBuf>,
    det_gen: u64,
    det_pending: Option<(Item, f64)>,
    det_tx: Sender<DetMsg>,
    det_rx: Receiver<DetMsg>,
    vis: Option<VisState>,
    gpkg_preview: Option<(String, Result<meta::gpkg::TablePreview, String>)>,
    gpkg_sel: Option<String>,
    /// Item whose details are shown (for re-rendering the preview)
    det_item: Option<Item>,
    keep_view: bool,
    rerender_pending: bool,
    full_job: Option<std::sync::Arc<meta::preview::FullProgress>>,
    full_pending: bool,
    full_running: bool,
    picked: Option<Picked>,
    hover_pick: Option<Picked>,
    /// pointer position / time it stopped there (hover identify on vector data)
    hover_rest: (egui::Pos2, f64),
    attr_cache: std::collections::HashMap<String, Result<Vec<(String, String)>, String>>,
    attr_pending: std::collections::HashSet<String>,
    save_dlg: Option<SaveDlg>,
    /// Dataset search window
    find: Option<find_ui::FindUi>,
    /// Preview shown in its own (large) window instead of the details panel
    preview_big: bool,
    drives_checked: f64,
    /// Layers / tables inside GeoPackages and projects, listed when the row is expanded
    subs: std::collections::HashMap<PathBuf, SubState>,
    subs_tx: std::sync::mpsc::Sender<(PathBuf, Result<Vec<SubRow>, String>)>,
    subs_rx: std::sync::mpsc::Receiver<(PathBuf, Result<Vec<SubRow>, String>)>,
    /// Other GIS found on this machine, and the settings they were detected for
    ext_apps: Vec<(crate::apps::ExtApp, Option<crate::launch::Qgis>)>,
    ext_apps_for: Option<[String; 3]>,
    status_tx: std::sync::mpsc::Sender<String>,
    status_rx: std::sync::mpsc::Receiver<String>,
    job: Option<ExportJob>,
    mosaic_build: Option<std::sync::mpsc::Receiver<(PathBuf, PathBuf, Result<geoformats::mosaic::Mosaic, String>)>>,
    mosaic_job: Option<MosaicJob>,
    gpkg_stats: Option<Result<meta::stats::Stats, String>>,
    stats: Option<Result<meta::stats::Stats, String>>,
    stats_loading: bool,
    stats_field: usize,
    stats_band: usize,
    tab: Tab,
    text_as_table: bool,
    /// Delimited text with coordinate columns: show the points map
    text_map: bool,

    drives: Vec<paths::DriveInfo>,
    status: String,
    status_time: f64,
    type_ahead: String,
    type_ahead_time: f64,
    renaming_fav: Option<usize>,
    fav_name_buf: String,
    bg_tex: Option<egui::TextureHandle>,
    bg_tx: Sender<Result<egui::ColorImage, String>>,
    bg_rx: Receiver<Result<egui::ColorImage, String>>,
    bg_loading: bool,
    applied: Option<(crate::theme::Appearance, bool)>,
    show_appearance: bool,
    show_alt: bool,
    address_editing: bool,
    appearance_snapshot: Option<crate::theme::Appearance>,
    qgis: Option<crate::launch::Qgis>,
    qgis_for: Option<String>,
    hover_cache: std::collections::HashMap<PathBuf, HoverPrev>,
    hover_pending: std::collections::HashSet<PathBuf>,
    hover_tx: Sender<(
        PathBuf,
        Option<egui::ColorImage>,
        Vec<String>,
        Option<String>,
    )>,
    hover_rx: Receiver<(
        PathBuf,
        Option<egui::ColorImage>,
        Vec<String>,
        Option<String>,
    )>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, start: Option<String>) -> Self {
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();

        crate::theme::install_fonts(&cc.egui_ctx);
        let mut settings = settings;
        if settings.ui_version < 2 {
            // New default look: Paper
            let img = settings.appearance.bg_image.take();
            settings.appearance = Default::default();
            settings.appearance.bg_image = img;
            settings.ui_version = 2;
        }
        let (bg_tx, bg_rx) = channel();
        let (hover_tx, hover_rx) = channel();
        let (scan_tx, scan_rx) = channel();
        let (st_tx, st_rx) = channel();
        let (sb_tx, sb_rx) = channel();
        let (det_tx, det_rx) = channel();
        let mut app = Self {
            ctx: cc.egui_ctx.clone(),
            settings,
            ps: PaneState::default(),
            other: PaneState::default(),
            active: 0,
            scan_counter: 0,
            tree: crate::tree::Tree::new(),
            focus_address: false,
            scan_tx,
            scan_rx,
            focus_filter: false,
            details: Details::None,
            details_for: None,
            det_gen: 0,
            det_pending: None,
            det_tx,
            det_rx,
            vis: None,
            gpkg_preview: None,
            gpkg_sel: None,
            det_item: None,
            keep_view: false,
            rerender_pending: false,
            full_job: None,
            full_pending: false,
            full_running: false,
            picked: None,
            hover_pick: None,
            hover_rest: (egui::Pos2::ZERO, 0.0),
            attr_cache: Default::default(),
            attr_pending: Default::default(),
            save_dlg: None,
            find: None,
            preview_big: false,
            drives_checked: 0.0,
            subs: Default::default(),
            subs_tx: sb_tx,
            subs_rx: sb_rx,
            ext_apps: Vec::new(),
            ext_apps_for: None,
            status_tx: st_tx,
            status_rx: st_rx,
            job: None,
            mosaic_build: None,
            mosaic_job: None,
            gpkg_stats: None,
            stats: None,
            stats_loading: false,
            stats_field: 0,
            stats_band: 0,
            tab: Tab::Preview,
            text_as_table: true,
            text_map: true,
            drives: paths::list_drives(),
            status: String::new(),
            status_time: 0.0,
            type_ahead: String::new(),
            type_ahead_time: 0.0,
            renaming_fav: None,
            fav_name_buf: String::new(),
            bg_tex: None,
            bg_tx,
            bg_rx,
            bg_loading: false,
            applied: None,
            show_appearance: false,
            show_alt: false,
            address_editing: false,
            appearance_snapshot: None,
            qgis: None,
            qgis_for: None,
            hover_cache: Default::default(),
            hover_pending: Default::default(),
            hover_tx,
            hover_rx,
        };
        app.detect_qgis();
        std::thread::spawn(crate::vfs::clean_cache);
        app.detect_apps();
        app.load_background();
        crate::render::set_ramp(app.settings.ramp);

        let start = start
            .or_else(|| app.settings.last_dir.clone())
            .unwrap_or_else(default_dir);
        let p = paths::resolve(&start, app.settings.prefer_unc);
        app.navigate(p, false);
        if app.settings.split {
            let od = app
                .settings
                .other_dir
                .clone()
                .map(|d| paths::resolve(&d, app.settings.prefer_unc))
                .or_else(|| app.ps.cur_dir.clone());
            if let Some(d) = od {
                app.in_other(|a| a.navigate(d, false));
            }
        }
        app
    }

    fn load_background(&mut self) {
        let Some(p) = self.settings.appearance.bg_image.clone() else {
            self.bg_tex = None;
            return;
        };
        let (tx, ctx, blur) = (
            self.bg_tx.clone(),
            self.ctx.clone(),
            self.settings.appearance.blur,
        );
        self.bg_loading = true;
        std::thread::spawn(move || {
            let r = crate::background::load(std::path::Path::new(&p), blur);
            let _ = tx.send(r);
            ctx.request_repaint();
        });
    }

    fn poll_background(&mut self) {
        while let Ok(r) = self.bg_rx.try_recv() {
            self.bg_loading = false;
            match r {
                Ok(img) => {
                    self.bg_tex = Some(self.ctx.load_texture(
                        "background",
                        img,
                        egui::TextureOptions::LINEAR,
                    ))
                }
                Err(e) => {
                    self.bg_tex = None;
                    self.set_status(format!("Background image not loaded: {e}"));
                }
            }
        }
        let want = (self.settings.appearance.clone(), self.bg_tex.is_some());
        if self.applied.as_ref() != Some(&want) {
            crate::theme::apply(&self.ctx, &want.0, want.1);
            self.applied = Some(want);
        }
    }

    fn paint_background(&self, ctx: &Context) {
        let screen = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::background());
        painter.rect_filled(screen, 0.0, self.settings.appearance.base());
        if let Some(t) = &self.bg_tex {
            let sz = t.size_vec2();
            let scale = (screen.width() / sz.x).max(screen.height() / sz.y);
            let r = egui::Rect::from_center_size(screen.center(), sz * scale);
            painter.image(
                t.id(),
                r,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }

    fn appearance_window(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        use crate::theme::{caption, Preset};
        let mut open = self.show_appearance;
        egui::Window::new("Appearance")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(330.0)
            .show(ctx, |ui| {
                let a = &mut self.settings.appearance;
                ui.label(caption("Theme"));
                ui.horizontal_wrapped(|ui| {
                    for p in Preset::ALL {
                        if ui.selectable_label(a.preset == p, p.label()).clicked() {
                            a.preset = p;
                            a.custom_bg = None;
                        }
                    }
                });
                ui.add_space(6.0);
                ui.label(caption("Accent color"));
                ui.horizontal(|ui| {
                    for c in [[63u8, 180, 166], [96, 165, 250], [242, 153, 74], [235, 87, 87], [155, 120, 230], [110, 190, 90], [31, 122, 140], [181, 101, 43]] {
                        let (r, resp) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), Sense::click());
                        ui.painter().circle_filled(r.center(), 8.0, Color32::from_rgb(c[0], c[1], c[2]));
                        if a.accent() == Color32::from_rgb(c[0], c[1], c[2]) {
                            ui.painter().circle_stroke(r.center(), 9.5, egui::Stroke::new(1.5f32, ui.visuals().strong_text_color()));
                        }
                        if resp.clicked() {
                            a.accent = Some(c);
                        }
                    }
                    let c = a.accent().to_array();
                    let mut rgb = [c[0], c[1], c[2]];
                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                        a.accent = Some(rgb);
                    }
                });
                ui.add_space(6.0);
                ui.label(caption("Background color"));
                ui.horizontal(|ui| {
                    let b = a.base();
                    let mut rgb = [b.r(), b.g(), b.b()];
                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                        a.custom_bg = Some(rgb);
                    }
                    if a.custom_bg.is_some() && ui.small_button("Theme default").clicked() {
                        a.custom_bg = None;
                    }
                });
                ui.add_space(6.0);
                ui.label(caption("Background image"));
                match a.bg_image.clone() {
                    Some(p) => {
                        ui.horizontal(|ui| {
                            let name = Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(p.clone());
                            ui.add(Label::new(RichText::new(name).strong()).truncate()).on_hover_text(&p);
                            if self.bg_loading {
                                ui.spinner();
                            }
                        });
                        ui.horizontal(|ui| {
                            if ui.button("Remove").clicked() {
                                actions.push(Action::ClearBackground);
                            }
                            if ui.checkbox(&mut a.blur, "Soft blur").changed() {
                                actions.push(Action::ReloadBackground);
                            }
                        });
                        ui.add(egui::Slider::new(&mut a.panel_opacity, 0.55..=0.98).text("Panel opacity"));
                    }
                    None => {
                        ui.label(RichText::new("Right-click a GeoTIFF, PNG or JPEG in the list → Set as background").weak().small());
                    }
                }
                ui.add_space(6.0);
                ui.label(caption("Text size"));
                ui.add(egui::Slider::new(&mut a.text_size, 12.0..=18.0).step_by(0.5));
                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    let changed = self.appearance_snapshot.as_ref().map(|s| s != &*a).unwrap_or(false);
                    if ui
                        .add_enabled(changed, Button::new("↶  Reset changes"))
                        .on_hover_text("Back to how it was when this window was opened")
                        .clicked()
                    {
                        if let Some(snap) = self.appearance_snapshot.clone() {
                            let img_changed = snap.bg_image != a.bg_image || snap.blur != a.blur;
                            *a = snap;
                            if img_changed {
                                actions.push(Action::ReloadBackground);
                            }
                        }
                    }
                    if ui.button("Restore defaults").on_hover_text("Paper theme, default accent and text size (keeps the background image)").clicked() {
                        let img = a.bg_image.take();
                        let blur = a.blur;
                        *a = Default::default();
                        a.bg_image = img;
                        if a.blur != blur {
                            actions.push(Action::ReloadBackground);
                        }
                    }
                });
            });
        if !open {
            self.appearance_snapshot = None;
        }
        self.show_appearance = open;
    }

    // ---------------------------------------------------------------- navigation

    fn navigate(&mut self, target: PathBuf, push_history: bool) {
        if push_history {
            if let Some(cur) = &self.ps.cur_dir {
                if cur != &target {
                    self.ps.back.push(cur.clone());
                    self.ps.fwd.clear();
                }
            }
        }
        // Coming from a child folder: preselect it.
        let came_from = self.ps.cur_dir.as_ref().and_then(|c| {
            (c.parent() == Some(target.as_path()))
                .then(|| c.file_name().map(|n| n.to_string_lossy().into_owned()))
                .flatten()
        });
        self.ps.cur_dir = Some(target);
        self.ps.pending_select = came_from;
        self.ps.filter.clear();
        self.start_scan();
    }

    fn start_scan(&mut self) {
        let Some(dir) = self.ps.cur_dir.clone() else {
            return;
        };
        self.ps.address = paths::display(&dir);
        self.scan_counter += 1;
        self.ps.scan_gen = self.scan_counter;
        self.ps.raw.clear();
        self.ps.items.clear();
        self.ps.view.clear();
        self.ps.selected.clear();
        self.ps.anchor = None;
        self.ps.cursor = None;
        self.ps.loading = true;
        self.ps.load_error = None;
        self.details = Details::None;
        self.details_for = None;
        self.gpkg_preview = None;
        self.ps.expanded.clear();
        self.ps.sel_sidecar = None;
        self.ps.sel_sub = None;
        scan::spawn_scan(
            dir,
            self.ps.scan_gen,
            self.scan_tx.clone(),
            self.ctx.clone(),
        );
    }

    fn refresh(&mut self) {
        self.ps.pending_select = self
            .ps
            .cursor
            .and_then(|i| self.ps.items.get(i))
            .map(|it| it.name.clone());
        let f = std::mem::take(&mut self.ps.filter);
        self.start_scan();
        self.ps.filter = f;
        self.drives = paths::list_drives();
    }

    fn go_up(&mut self) {
        if let Some(p) = self
            .ps
            .cur_dir
            .as_ref()
            .and_then(|c| c.parent())
            .map(|p| p.to_path_buf())
        {
            self.navigate(p, true);
        }
    }

    fn go_back(&mut self) {
        if let Some(p) = self.ps.back.pop() {
            if let Some(c) = self.ps.cur_dir.clone() {
                self.ps.fwd.push(c);
            }
            self.navigate(p, false);
        }
    }

    fn go_forward(&mut self) {
        if let Some(p) = self.ps.fwd.pop() {
            if let Some(c) = self.ps.cur_dir.clone() {
                self.ps.back.push(c);
            }
            self.navigate(p, false);
        }
    }

    fn navigate_input(&mut self, s: &str) {
        let s = s.trim();
        if s.is_empty() {
            return;
        }
        let p = paths::resolve(s, self.settings.prefer_unc);
        self.navigate(p, true);
    }

    // ---------------------------------------------------------------- background results

    fn poll_scan(&mut self) {
        let msgs: Vec<ScanMsg> = self.scan_rx.try_iter().collect();
        for msg in msgs {
            let gen = match &msg {
                ScanMsg::Redirect { gen, .. }
                | ScanMsg::Batch { gen, .. }
                | ScanMsg::Done { gen, .. } => *gen,
            };
            let swap = gen != self.ps.scan_gen && gen == self.other.scan_gen;
            if swap {
                std::mem::swap(&mut self.ps, &mut self.other);
            }
            self.handle_scan_msg(msg);
            if swap {
                std::mem::swap(&mut self.ps, &mut self.other);
                self.update_title();
            }
        }
        while let Ok(msg) = self.det_rx.try_recv() {
            match msg {
                DetMsg::Details(gen, d) if gen == self.det_gen => {
                    if let Details::Text(t) = &d {
                        self.text_as_table = matches!(t.delim, Some(meta::text::Delim::Char(_)));
                        self.text_map = t.coords.is_some();
                    }
                    let has_visuals = matches!(&d, Details::Text(t) if t.coords.is_some())
                        || matches!(&d, Details::Pdf(_) | Details::GeoJson(_))
                        || matches!(
                            d,
                            Details::Shapefile(_)
                                | Details::GeoPackage(_)
                                | Details::Raster(_)
                                | Details::Segy(_)
                                | Details::Lidar(_)
                                | Details::Parquet(_)
                                | Details::Xyz(_)
                        );
                    self.vis = has_visuals.then(|| VisState {
                        loading: true,
                        ..Default::default()
                    });
                    self.stats_loading = matches!(
                        d,
                        Details::GeoJson(_)
                            | Details::Shapefile(_)
                            | Details::Dbf(_)
                            | Details::Raster(_)
                            | Details::Segy(_)
                            | Details::Parquet(_)
                            | Details::Xyz(_)
                    );
                    let want = self.det_item.as_ref().and_then(|i| i.sub.clone());
                    let first_layer = if let Details::GeoPackage(g) = &d {
                        g.layers
                            .iter()
                            .find(|l| Some(&l.name) == want.as_ref())
                            .or_else(|| g.layers.iter().find(|l| l.geom_col.is_some()))
                            .or(g.layers.first())
                            .map(|l| (l.name.clone(), l.geom_col.clone()))
                    } else {
                        None
                    };
                    self.details = d;
                    if let Some((l, g)) = first_layer {
                        self.start_gpkg_load(l, g);
                    }
                }
                DetMsg::Visuals(gen, v) if gen == self.det_gen => {
                    if let Some(p) = self.full_job.take() {
                        // a forced full read finished (or was cancelled)
                        self.full_running = !p.cancel.load(std::sync::atomic::Ordering::Relaxed)
                            && v.preview.is_some();
                    }
                    let kept = if std::mem::take(&mut self.keep_view) {
                        self.vis
                            .as_ref()
                            .map(|o| (o.zoom, o.center, o.history.clone()))
                    } else {
                        None
                    };
                    let opts = egui::TextureOptions::LINEAR;
                    let ctx = &self.ctx;
                    self.vis = Some(VisState {
                        loading: false,
                        preview: v.preview.map(|i| ctx.load_texture("preview", i, opts)),
                        preview_alt: v
                            .preview_alt
                            .map(|i| ctx.load_texture("preview_alt", i, opts)),
                        alt_labels: v.alt_labels,
                        alt_note: v.alt_note,
                        zoom: 1.0,
                        center: egui::vec2(0.5, 0.5),
                        scene: v.scene,
                        scene_alt: v.scene_alt,
                        hires: None,
                        hires_req: None,
                        last_change: 0.0,
                        history: Vec::new(),
                        grid: v.grid,
                        grid_alt: v.grid_alt,
                        uses_ramp: v.uses_ramp,
                        large: v.large,
                        full: std::mem::take(&mut self.full_running),
                        preview_note: v.preview_note,
                        legend: v.legend,
                        world: v.world.map(|i| ctx.load_texture("loc_world", i, opts)),
                        region: v.region.map(|i| ctx.load_texture("loc_region", i, opts)),
                        ll_bbox: v.ll_bbox,
                        location_note: v.location_note,
                        mosaic: v.mosaic,
                        hires_grid: None,
                    });
                    if let (Some((z, c, h)), Some(vs)) = (kept, self.vis.as_mut()) {
                        vs.zoom = z;
                        vs.center = c;
                        vs.history = h;
                        vs.last_change = 0.0;
                    }
                }
                DetMsg::Hires(gen, z, c, alt, img, hg) if gen == self.det_gen => {
                    if let Some(vs) = self.vis.as_mut() {
                        let t = self.ctx.load_texture(
                            "preview_hires",
                            img,
                            egui::TextureOptions::LINEAR,
                        );
                        vs.hires = Some((t, z, c, alt));
                        vs.hires_grid = hg;
                        vs.hires_req = None;
                    }
                }
                DetMsg::Attrs(gen, key, r) if gen == self.det_gen => {
                    self.attr_pending.remove(&key);
                    self.attr_cache.insert(key, r);
                }
                DetMsg::Item(gen, it) if gen == self.det_gen => {
                    self.det_item = Some(it);
                }
                DetMsg::Stats(gen, st) if gen == self.det_gen => {
                    self.stats = st;
                    self.stats_loading = false;
                }
                DetMsg::GpkgRows(gen, layer, r) if gen == self.det_gen => {
                    if self.gpkg_sel.as_deref() == Some(layer.as_str()) {
                        self.gpkg_preview = Some((layer, r));
                    }
                }
                DetMsg::GpkgStats(gen, layer, r) if gen == self.det_gen => {
                    if self.gpkg_sel.as_deref() == Some(layer.as_str()) {
                        self.gpkg_stats = Some(r);
                    }
                }
                _ => {}
            }
        }
    }

    fn regroup(&mut self) {
        let keep: Vec<String> = self
            .ps
            .selected
            .iter()
            .filter_map(|&i| self.ps.items.get(i))
            .map(|i| i.name.clone())
            .collect();
        self.ps.items = scan::group(self.ps.raw.clone(), self.settings.show_sidecars);
        for it in &mut self.ps.items {
            if it.kind == Kind::Raster && meta::mosaic::is_virtual(&it.path) {
                it.type_label = meta::mosaic::LABEL;
            }
        }
        self.ps.expanded.clear();
        self.ps.sel_sidecar = None;
        self.ps.sel_sub = None;
        self.ps.selected.clear();
        self.ps.cursor = None;
        self.ps.anchor = None;
        for name in keep {
            if let Some(ii) = self.ps.items.iter().position(|it| it.name == name) {
                self.ps.selected.insert(ii);
                self.ps.cursor = Some(ii);
                self.ps.anchor = Some(ii);
            }
        }
        self.rebuild_view();
    }

    fn rebuild_view(&mut self) {
        let s = &self.settings;
        let items = &self.ps.items;
        let mut view: Vec<usize> = (0..items.len())
            .filter(|&i| {
                let it = &items[i];
                (s.show_hidden || !it.hidden)
                    && (!s.gis_only || it.is_dir || it.kind.is_gis())
                    && paths::filter_match(&it.name_lower, &self.ps.filter)
                    && self
                        .ps
                        .type_filter
                        .as_deref()
                        .map(|t| it.kind == Kind::Folder || it.type_label == t)
                        .unwrap_or(true)
            })
            .collect();
        let (key, desc) = (s.sort, s.sort_desc);
        view.sort_by(|&a, &b| {
            let (x, y) = (&items[a], &items[b]);
            let o = match key {
                SortKey::Name => paths::natural_cmp(&x.name, &y.name),
                SortKey::Type => x
                    .type_label
                    .cmp(y.type_label)
                    .then_with(|| paths::natural_cmp(&x.name, &y.name)),
                SortKey::Size => x.size.cmp(&y.size),
                SortKey::Modified => x.modified.cmp(&y.modified),
            };
            x.kind
                .rank()
                .cmp(&y.kind.rank())
                .then(if desc { o.reverse() } else { o })
        });
        self.ps.view = view;
        let visible: BTreeSet<usize> = self.ps.view.iter().copied().collect();
        self.ps.selected.retain(|i| visible.contains(i));
        if let Some(c) = self.ps.cursor {
            if !visible.contains(&c) {
                self.ps.cursor = None;
            } else {
                self.ps.scroll_to = Some(c);
            }
        }
    }

    /// Item shown for the selected layer of a GeoPackage / project row.
    fn sub_item(&self) -> Option<Item> {
        let (i, k) = self.ps.sel_sub?;
        let it = self.ps.items.get(i)?;
        let SubState::Ready(rows) = self.subs.get(&it.path)? else {
            return None;
        };
        let r = rows.get(k)?;
        Some(match &r.target {
            SubTarget::GpkgLayer(name) => {
                let mut x = it.clone();
                x.sub = Some(name.clone());
                x.name = name.clone();
                x.type_label = "GeoPackage layer";
                x.via = Some(format!("in {}", it.name));
                x.sidecars.clear();
                x
            }
            SubTarget::Source { file, sub } => {
                let mut x = scan::item_from_path(file);
                if let Some(s) = sub {
                    if x.kind == Kind::GeoPackage {
                        x.name = s.clone();
                        x.type_label = "GeoPackage layer";
                    }
                    x.sub = Some(s.clone());
                }
                x.via = Some(format!("layer «{}» of {}", r.label, it.name));
                x
            }
            SubTarget::Unavailable => {
                let mut x = it.clone();
                x.sub = Some(r.name.clone());
                x.via = Some(format!("layer of {}", it.name));
                x.name = r.label.clone();
                x.sidecars.clear();
                x
            }
        })
    }

    fn request_subs(&mut self, it: &Item) {
        if !has_subs(it)
            || matches!(
                self.subs.get(&it.path),
                Some(SubState::Ready(_)) | Some(SubState::Loading)
            )
        {
            return;
        }
        self.subs.insert(it.path.clone(), SubState::Loading);
        let (tx, ctx, p, kind) = (
            self.subs_tx.clone(),
            self.ctx.clone(),
            it.path.clone(),
            it.kind,
        );
        std::thread::spawn(move || {
            let r = match crate::vfs::real_path(&p) {
                Ok(real) => list_subs(&real, kind),
                Err(e) => Err(e),
            };
            let _ = tx.send((p, r));
            ctx.request_repaint();
        });
    }

    fn update_details_request(&mut self) {
        let target = if self.ps.sel_sub.is_some() {
            self.sub_item()
        } else if let Some((i, si)) = self.ps.sel_sidecar {
            self.ps
                .items
                .get(i)
                .and_then(|it| it.sidecars.get(si))
                .map(scan::item_from_raw)
        } else if self.ps.selected.len() == 1 {
            self.ps
                .selected
                .iter()
                .next()
                .and_then(|&i| self.ps.items.get(i))
                .cloned()
        } else {
            None
        };
        let tp = target.as_ref().map(|t| match &t.sub {
            Some(s) => PathBuf::from(format!("{}|{}", t.path.display(), s)),
            None => t.path.clone(),
        });
        if tp == self.details_for {
            return;
        }
        self.details_for = tp;
        self.det_gen += 1;
        self.gpkg_preview = None;
        self.gpkg_sel = None;
        self.gpkg_stats = None;
        self.stats = None;
        self.stats_loading = false;
        self.stats_field = 0;
        self.stats_band = 0;
        self.vis = None;
        match target {
            None => {
                self.details = Details::None;
                self.det_pending = None;
            }
            Some(item) => {
                // Debounce: wait until the selection is stable (fast keyboard scrolling
                // over a network share should not start dozens of reads).
                self.details = Details::Loading;
                self.det_pending = Some((item, self.ctx.input(|i| i.time)));
            }
        }
    }

    fn start_pending_details(&mut self) {
        const DELAY: f64 = 0.12;
        let now = self.ctx.input(|i| i.time);
        match &self.det_pending {
            Some((_, t)) if now - t >= DELAY => {
                let (item, _) = self.det_pending.take().unwrap();
                self.det_item = Some(item.clone());
                self.picked = None;
                self.hover_pick = None;
                self.attr_cache.clear();
                self.attr_pending.clear();
                let (gen, tx, ctx) = (self.det_gen, self.det_tx.clone(), self.ctx.clone());
                std::thread::spawn(move || {
                    let (real, d) = load_prepared(&item, u64::MAX);
                    if real.path != item.path {
                        let _ = tx.send(DetMsg::Item(gen, real.clone()));
                    }
                    let item = real;
                    let _ = tx.send(DetMsg::Details(gen, d.clone()));
                    ctx.request_repaint();
                    let v = meta::preview::visuals(&item, &d);
                    let _ = tx.send(DetMsg::Visuals(gen, v));
                    ctx.request_repaint();
                    let st = meta::stats::compute(&item, &d);
                    let _ = tx.send(DetMsg::Stats(gen, st));
                    ctx.request_repaint();
                });
            }
            Some((_, t)) => {
                self.ctx
                    .request_repaint_after(std::time::Duration::from_secs_f64(
                        DELAY - (now - t) + 0.01,
                    ));
            }
            None => {}
        }
    }

    // ---------------------------------------------------------------- selection & actions

    fn select_only(&mut self, ii: usize) {
        self.ps.selected.clear();
        self.ps.selected.insert(ii);
        self.ps.anchor = Some(ii);
        self.ps.cursor = Some(ii);
        self.ps.scroll_to = Some(ii);
        self.ps.sel_sidecar = None;
        self.ps.sel_sub = None;
    }

    fn click(&mut self, ii: usize, m: Modifiers) {
        if m.command {
            if !self.ps.selected.remove(&ii) {
                self.ps.selected.insert(ii);
            }
            self.ps.anchor = Some(ii);
        } else if m.shift && self.ps.anchor.is_some() {
            let a = self
                .ps
                .view
                .iter()
                .position(|&v| Some(v) == self.ps.anchor)
                .unwrap_or(0);
            let b = self.ps.view.iter().position(|&v| v == ii).unwrap_or(0);
            let (lo, hi) = (a.min(b), a.max(b));
            self.ps.selected = self.ps.view[lo..=hi].iter().copied().collect();
        } else {
            self.ps.selected.clear();
            self.ps.selected.insert(ii);
            self.ps.anchor = Some(ii);
        }
        self.ps.cursor = Some(ii);
        self.ps.sel_sidecar = None;
        self.ps.sel_sub = None;
    }

    fn move_cursor(&mut self, delta: isize, extend: bool) {
        if self.ps.view.is_empty() {
            return;
        }
        let pos = self
            .ps
            .cursor
            .and_then(|c| self.ps.view.iter().position(|&v| v == c));
        let new = match pos {
            None => 0,
            Some(p) => (p as isize + delta).clamp(0, self.ps.view.len() as isize - 1) as usize,
        };
        let ii = self.ps.view[new];
        if extend && self.ps.anchor.is_some() {
            self.click(ii, Modifiers::SHIFT);
        } else {
            self.select_only(ii);
        }
        self.ps.scroll_to = Some(ii);
    }

    fn open_item(&mut self, ii: usize) {
        let Some(it) = self.ps.items.get(ii).cloned() else {
            return;
        };
        if it.is_dir || crate::vfs::is_browsable_zip(&it) {
            self.navigate(it.path, true);
        } else if meta::mosaic::is_virtual(&it.path) {
            if self.qgis.is_some() {
                self.open_in_qgis(&[it.path]);
            } else {
                self.set_status("A virtual mosaic opens in QGIS, or save it first".into());
            }
        } else if it.kind == Kind::Archive && crate::vfs::inside(&it.path) {
            self.set_status("Archives nested inside an archive cannot be browsed".into());
        } else if self.settings.open_gis_in_qgis
            && self.qgis.is_some()
            && crate::launch::qgis_default(&it)
        {
            self.open_in_qgis(&[it.path]);
        } else {
            match crate::vfs::real_path(&it.path)
                .and_then(|p| crate::launch::open_path(&p).map_err(|e| e.to_string()))
            {
                Ok(_) => self.set_status(format!("Opened {}", it.name)),
                Err(e) => self.set_status(format!("Cannot open: {e}")),
            }
        }
    }

    fn request_hover(&mut self, ii: usize) {
        let Some(item) = self.ps.items.get(ii).cloned() else {
            return;
        };
        if self.hover_cache.contains_key(&item.path)
            || !self.hover_pending.insert(item.path.clone())
        {
            return;
        }
        let (tx, ctx) = (self.hover_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let key = item.path.clone();
            let (item, d) = load_prepared(&item, HOVER_ZIP_MAX);
            let facts = hover_summary(&d);
            let text = match &d {
                Details::Text(t) => Some(
                    t.text
                        .lines()
                        .take(14)
                        .map(|l| l.chars().take(90).collect::<String>())
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
                _ => None,
            };
            let img = match &d {
                // a mosaic may be large: no preview just for a tooltip
                Details::Raster(r) if r.mosaic.is_some() => None,
                Details::Shapefile(_)
                | Details::GeoPackage(_)
                | Details::Raster(_)
                | Details::Segy(_)
                | Details::Lidar(_)
                | Details::Parquet(_)
                | Details::Xyz(_) => meta::preview::visuals(&item, &d).preview,
                Details::Text(t) if t.coords.is_some() => meta::preview::visuals(&item, &d).preview,
                Details::Pdf(_) => meta::pdf::first_page(&item.path, 420.0).ok(),
                Details::GeoJson(_) => meta::preview::visuals(&item, &d).preview,
                _ => None,
            };
            let _ = tx.send((key, img, facts, text));
            ctx.request_repaint();
        });
    }

    fn poll_hover(&mut self) {
        while let Ok((p, img, facts, text)) = self.hover_rx.try_recv() {
            self.hover_pending.remove(&p);
            if self.hover_cache.len() > 150 {
                self.hover_cache.clear();
            }
            let tex = img.map(|i| {
                self.ctx
                    .load_texture("hover", i, egui::TextureOptions::LINEAR)
            });
            self.hover_cache.insert(p, HoverPrev { tex, facts, text });
        }
    }

    /// Run `f` with the other pane swapped in as the current one.
    fn in_other(&mut self, f: impl FnOnce(&mut Self)) {
        std::mem::swap(&mut self.ps, &mut self.other);
        f(self);
        std::mem::swap(&mut self.ps, &mut self.other);
    }

    fn switch_active(&mut self) {
        std::mem::swap(&mut self.ps, &mut self.other);
        self.active ^= 1;
        self.update_title();
    }

    fn pane_ui(&mut self, ui: &mut Ui, i: usize, out: &mut Vec<(usize, Action)>) {
        let swapped = i != self.active;
        if swapped {
            std::mem::swap(&mut self.ps, &mut self.other);
        }
        ui.push_id(("pane", i), |ui| {
            let active = !swapped;
            let h = ui.text_style_height(&TextStyle::Body) + 10.0;
            let (rect, resp) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::click());
            let vis = ui.visuals().clone();
            let painter = ui.painter_at(rect);
            painter.rect_filled(
                rect,
                6.0,
                if active {
                    vis.selection.bg_fill.gamma_multiply(0.45)
                } else {
                    vis.faint_bg_color
                },
            );
            if active {
                painter.line_segment(
                    [
                        egui::pos2(rect.left() + 4.0, rect.bottom() - 1.0),
                        egui::pos2(rect.right() - 4.0, rect.bottom() - 1.0),
                    ],
                    egui::Stroke::new(2.0f32, vis.hyperlink_color),
                );
            }
            let (name, full) = match &self.ps.cur_dir {
                Some(d) => (
                    d.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| paths::display(d)),
                    paths::display(d),
                ),
                None => ("—".into(), String::new()),
            };
            let font_b =
                egui::FontId::new(13.5, egui::FontFamily::Name(crate::theme::SEMIBOLD.into()));
            let g1 = painter.layout_no_wrap(
                name,
                font_b,
                if active {
                    vis.strong_text_color()
                } else {
                    vis.text_color()
                },
            );
            let x = rect.left() + 10.0;
            let y = rect.center().y - g1.size().y / 2.0;
            let w1 = g1.size().x;
            painter.galley(egui::pos2(x, y), g1, vis.text_color());
            let g2 = painter.layout(
                full.clone(),
                egui::FontId::proportional(11.5),
                vis.weak_text_color(),
                (rect.right() - x - w1 - 20.0).max(10.0),
            );
            let y2 = rect.center().y - g2.size().y / 2.0;
            painter.galley(egui::pos2(x + w1 + 10.0, y2), g2, vis.weak_text_color());
            if resp
                .on_hover_text(if active {
                    "Active pane"
                } else {
                    "Click to make this the active pane (Tab)"
                })
                .clicked()
            {
                out.push((i, Action::Activate));
            }
            ui.add_space(2.0);
            let mut acts = Vec::new();
            self.file_list(ui, &mut acts);
            out.extend(acts.into_iter().map(|a| (i, a)));
        });
        if swapped {
            std::mem::swap(&mut self.ps, &mut self.other);
        }
    }

    fn handle_scan_msg(&mut self, msg: ScanMsg) {
        match msg {
            ScanMsg::Redirect { gen, dir, select } if gen == self.ps.scan_gen => {
                self.ps.address = paths::display(&dir);
                self.ps.cur_dir = Some(dir);
                self.ps.pending_select = Some(select);
            }
            ScanMsg::Batch { gen, entries } if gen == self.ps.scan_gen => {
                self.ps.raw.extend(entries);
            }
            ScanMsg::Done { gen, error } if gen == self.ps.scan_gen => {
                self.ps.loading = false;
                if let Some(e) = error {
                    self.ps.load_error = Some(e);
                } else {
                    self.add_virtual_mosaics();
                    self.regroup();
                    if let Some(name) = self.ps.pending_select.take() {
                        let nl = name.to_lowercase();
                        if let Some(ii) = self.ps.items.iter().position(|it| it.name_lower == nl) {
                            self.select_only(ii);
                        }
                    }
                    if let Some(d) = self.ps.cur_dir.clone() {
                        self.push_recent(&d);
                    }
                }
                self.update_title();
            }
            _ => {}
        }
    }

    fn detect_apps(&mut self) {
        let key = [
            self.settings.rustgis_path.clone(),
            self.settings.saga_path.clone(),
            self.settings.grass_path.clone(),
        ];
        if self.ext_apps_for.as_ref() == Some(&key) {
            return;
        }
        self.ext_apps = crate::apps::ExtApp::ALL
            .iter()
            .zip(key.iter())
            .map(|(a, p)| (*a, crate::apps::find(*a, p)))
            .collect();
        self.ext_apps_for = Some(key);
    }

    fn open_with(&mut self, app: crate::apps::ExtApp, items: Vec<(PathBuf, bool)>) {
        let Some(l) = self
            .ext_apps
            .iter()
            .find(|(a, _)| *a == app)
            .and_then(|(_, l)| l.clone())
        else {
            self.set_status(format!(
                "{} not found: set its path in ☰ › Other GIS",
                app.name()
            ));
            return;
        };
        if items.is_empty() {
            return;
        }
        self.set_status(format!("Opening in {}…", app.name()));
        let (tx, ctx) = (self.status_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            // members of zip archives are extracted first
            let items: Result<Vec<(PathBuf, bool)>, String> = items
                .into_iter()
                .map(|(p, r)| crate::vfs::real_path(&p).map(|p| (p, r)))
                .collect();
            let msg = match items.and_then(|items| {
                crate::apps::open(app, &l, &items).map_err(|e| e.to_string())
            }) {
                Ok(m) => m,
                Err(e) => format!("{}: {e}", app.name()),
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    fn detect_qgis(&mut self) {
        if self.qgis_for.as_deref() == Some(self.settings.qgis_path.as_str()) {
            return;
        }
        self.qgis = crate::launch::find_qgis(&self.settings.qgis_path);
        self.qgis_for = Some(self.settings.qgis_path.clone());
    }

    fn open_in_qgis(&mut self, files: &[PathBuf]) {
        self.open_in_qgis_ex(files, files)
    }

    /// `uris` go to a running QGIS (they may carry |layername=…); `files` start a new one.
    fn open_in_qgis_ex(&mut self, uris: &[PathBuf], files: &[PathBuf]) {
        if files.is_empty() {
            return;
        }
        // Members of zip archives: a running QGIS reads them in place through /vsizip/,
        // a new QGIS gets the extracted copies.
        // A virtual mosaic goes to QGIS as a VRT in the temporary folder.
        let virt = |p: &PathBuf| -> Result<PathBuf, String> {
            match meta::mosaic::get(p).filter(|_| !p.exists()) {
                Some(m) => meta::mosaic::temp_vrt(p, &m),
                None => Ok(p.clone()),
            }
        };
        let mut uris2 = Vec::new();
        let mut files2 = Vec::new();
        for (u, f) in uris.iter().zip(files.iter()) {
            match (virt(u), virt(f)) {
                (Ok(u), Ok(f)) => {
                    uris2.push(u);
                    files2.push(f);
                }
                (Err(e), _) | (_, Err(e)) => {
                    self.set_status(format!("Cannot open: {e}"));
                    return;
                }
            }
        }
        let (uris, files) = (&uris2[..], &files2[..]);
        let uris: Vec<PathBuf> = uris
            .iter()
            .map(|u| crate::vfs::vsi(u).unwrap_or_else(|| u.clone()))
            .collect();
        let uris = &uris[..];
        let mut real = Vec::with_capacity(files.len());
        for f in files {
            match crate::vfs::real_path(f) {
                Ok(r) => real.push(r),
                Err(e) => {
                    self.set_status(format!("Cannot open: {e}"));
                    return;
                }
            }
        }
        let files = &real[..];
        if self.settings.qgis_link && crate::qgis_link::send(uris).is_ok() {
            self.set_status(format!(
                "Sent {} dataset{} to the running QGIS",
                files.len(),
                if files.len() == 1 { "" } else { "s" }
            ));
            return;
        }
        let Some(q) = self.qgis.clone() else {
            self.set_status("QGIS not found: set its path in the ☰ menu".into());
            return;
        };
        match crate::launch::open_in_qgis(&q, files) {
            Ok(_) => {
                let what = if files.len() == 1 {
                    files[0]
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                } else {
                    format!("{} layers", files.len())
                };
                self.set_status(format!("Opening {what} in QGIS…"));
            }
            Err(e) => self.set_status(format!("Cannot start QGIS: {e}")),
        }
    }

    fn selection_paths(&self) -> Vec<PathBuf> {
        if let Some((i, si)) = self.ps.sel_sidecar {
            if let Some(s) = self.ps.items.get(i).and_then(|it| it.sidecars.get(si)) {
                return vec![s.path.clone()];
            }
        }
        let mut v: Vec<PathBuf> = self
            .ps
            .view
            .iter()
            .filter(|i| self.ps.selected.contains(i))
            .map(|&i| self.ps.items[i].path.clone())
            .collect();
        if v.is_empty() {
            if let Some(d) = &self.ps.cur_dir {
                v.push(d.clone());
            }
        }
        v
    }

    fn copy_paths(&mut self, paths_: &[PathBuf], fmt: CopyFormat) {
        if paths_.is_empty() {
            return;
        }
        let lines: Vec<String> = paths_.iter().map(|p| paths::format_path(p, fmt)).collect();
        let msg = if lines.len() == 1 {
            format!("Copied: {}", lines[0])
        } else {
            format!("Copied {} paths", lines.len())
        };
        self.ctx.copy_text(paths::join_lines(&lines));
        self.set_status(msg);
    }

    fn set_status(&mut self, s: String) {
        self.status = s;
        self.status_time = self.ctx.input(|i| i.time);
    }

    fn push_recent(&mut self, d: &Path) {
        let s = paths::display(d);
        self.settings.recent.retain(|r| r != &s);
        self.settings.recent.insert(0, s);
        self.settings.recent.truncate(15);
    }

    fn add_favorite(&mut self, p: PathBuf) {
        let s = paths::display(&p);
        if self.settings.favorites.iter().any(|f| f.path == s) {
            self.set_status("Already in favorites".into());
            return;
        }
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| s.clone());
        self.settings.favorites.push(Favorite {
            name: name.clone(),
            path: s,
        });
        self.set_status(format!("Added to favorites: {name}"));
    }

    fn update_title(&self) {
        let t = match &self.ps.cur_dir {
            Some(d) => format!("{} — Cartella", paths::display(d)),
            None => "Cartella".into(),
        };
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Title(t));
    }

    fn apply(&mut self, a: Action) {
        match a {
            Action::Navigate(p) => self.navigate(p, true),
            Action::NavigateInput(s) => self.navigate_input(&s),
            Action::Open(i) => self.open_item(i),
            Action::Click(i, m) => self.click(i, m),
            Action::RightClick(i) => {
                if !self.ps.selected.contains(&i) {
                    self.select_only(i);
                    self.ps.scroll_to = None;
                }
            }
            Action::CopySel(fmt) => {
                let p = self.selection_paths();
                self.copy_paths(&p, fmt);
            }
            Action::CopyDatasetFiles(i) => {
                if let Some(it) = self.ps.items.get(i) {
                    let mut v = vec![it.path.clone()];
                    v.extend(it.sidecars.iter().map(|s| s.path.clone()));
                    self.copy_paths(&v, CopyFormat::Native);
                }
            }
            Action::CopyText(t, what) => {
                self.ctx.copy_text(t);
                self.set_status(format!("Copied {what}"));
            }
            Action::ShowInExplorer(p) => show_in_explorer(&crate::vfs::outer(&p)),
            Action::AddFavorite(p) => self.add_favorite(p),
            Action::RemoveFavorite(i) => {
                if i < self.settings.favorites.len() {
                    self.settings.favorites.remove(i);
                }
            }
            Action::MoveFavorite(i, d) => {
                let j = i as isize + d;
                if j >= 0 && (j as usize) < self.settings.favorites.len() {
                    self.settings.favorites.swap(i, j as usize);
                }
            }
            Action::StartRenameFavorite(i) => {
                self.renaming_fav = Some(i);
                self.fav_name_buf = self
                    .settings
                    .favorites
                    .get(i)
                    .map(|f| f.name.clone())
                    .unwrap_or_default();
            }
            Action::Sort(k) => {
                if self.settings.sort == k {
                    self.settings.sort_desc = !self.settings.sort_desc;
                } else {
                    self.settings.sort = k;
                    self.settings.sort_desc = false;
                }
                self.rebuild_view();
            }
            Action::SetBackground(p) => {
                self.settings.appearance.bg_image = Some(paths::display(&p));
                self.load_background();
            }
            Action::OpenSelInQgis if self.ps.sel_sub.is_some() => {
                if let Some(it) = self.sub_item() {
                    let uri = match (&it.sub, it.kind) {
                        (Some(s), Kind::GeoPackage) => {
                            PathBuf::from(format!("{}|layername={s}", it.path.display()))
                        }
                        _ => it.path.clone(),
                    };
                    if it.path.exists() || crate::vfs::inside(&it.path) {
                        self.open_in_qgis_ex(&[uri], &[it.path.clone()]);
                    }
                }
            }
            Action::OpenSelInQgis => {
                let files: Vec<PathBuf> = if let Some((i, si)) = self.ps.sel_sidecar {
                    self.ps
                        .items
                        .get(i)
                        .and_then(|it| it.sidecars.get(si))
                        .map(|s| vec![s.path.clone()])
                        .unwrap_or_default()
                } else {
                    let sel: Vec<usize> = self
                        .ps
                        .view
                        .iter()
                        .copied()
                        .filter(|i| self.ps.selected.contains(i))
                        .collect();
                    // One item: anything QGIS can read. Several: only real GIS datasets
                    // (no text files, well logs or tables picked up by a broad selection).
                    let ok = |it: &Item| {
                        if sel.len() == 1 {
                            crate::launch::qgis_can_open(it)
                        } else {
                            crate::launch::qgis_default(it)
                        }
                    };
                    sel.iter()
                        .filter(|&&i| ok(&self.ps.items[i]))
                        .map(|&i| self.ps.items[i].path.clone())
                        .collect()
                };
                self.open_in_qgis(&files);
            }
            Action::OpenInQgis(p) => self.open_in_qgis(&[p]),
            Action::OpenWith(app, p) => {
                let raster = self
                    .ps
                    .items
                    .iter()
                    .find(|it| it.path == p)
                    .map(|it| it.kind == Kind::Raster)
                    .unwrap_or(false);
                self.open_with(app, vec![(p, raster)]);
            }
            Action::OpenSelWith(app) => {
                let items: Vec<(PathBuf, bool)> = self
                    .ps
                    .view
                    .iter()
                    .filter(|i| self.ps.selected.contains(i))
                    .map(|&i| &self.ps.items[i])
                    .filter(|it| app.can_open(it))
                    .map(|it| (it.path.clone(), it.kind == Kind::Raster))
                    .collect();
                self.open_with(app, items);
            }
            Action::InstallQgisPlugin => match crate::qgis_link::install_plugin() {
                Ok(dirs) => self.set_status(format!(
                    "QGIS plugin installed in {} — enable \"Cartella Link\" in QGIS › Plugins › Manage and Install Plugins",
                    dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
                )),
                Err(e) => self.set_status(format!("Cannot install the QGIS plugin: {e}")),
            },
            Action::ToggleSplit => {
                self.settings.split = !self.settings.split;
                if self.settings.split && self.other.cur_dir.is_none() {
                    let d = self.ps.cur_dir.clone();
                    if let Some(d) = d {
                        self.in_other(|app| app.navigate(d, false));
                    }
                }
            }
            Action::SwitchPane => {
                if self.settings.split {
                    self.switch_active();
                }
            }
            Action::Activate => {}
            Action::ClearTree => self.tree.clear(),
            Action::ClearBackground => {
                self.settings.appearance.bg_image = None;
                self.bg_tex = None;
            }
            Action::ReloadBackground => self.load_background(),
            Action::SelectSub(i, k) => {
                self.ps.expanded.insert(i);
                self.ps.sel_sidecar = None;
                self.ps.sel_sub = Some((i, k));
                self.ps.cursor = Some(i);
            }
            Action::OpenFind => self.open_find(),
            Action::MakeMosaic(dir, items) => self.make_mosaic(dir, items),
            Action::SaveMosaic(p) => {
                if let Some(m) = meta::mosaic::get(&p).or_else(|| {
                    meta::mosaic::load_vrt(&p).ok().map(std::sync::Arc::new)
                }) {
                    let dir = p.parent().map(Path::to_path_buf).unwrap_or_default();
                    let stem = p
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "mosaic".into());
                    let vrt = meta::mosaic::is_virtual(&p);
                    self.save_dlg = Some(SaveDlg {
                        kind: SaveKind::Mosaic(m, p.clone()),
                        dir,
                        name: format!("{stem}.{}", if vrt { "vrt" } else { "tif" }),
                        layer: 0,
                        delim: 0,
                        bom: false,
                        xy: true,
                        png: vrt,
                        confirm: false,
                        error: None,
                    });
                }
            }
            Action::CancelMosaicSave => {
                if let Some(j) = &self.mosaic_job {
                    j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
            Action::RevealPath(p) => {
                if let Some(dir) = p.parent() {
                    self.ps.pending_select = p.file_name().map(|n| n.to_string_lossy().into_owned());
                    self.navigate(dir.to_path_buf(), true);
                    self.ps.pending_select = p.file_name().map(|n| n.to_string_lossy().into_owned());
                }
            }
            Action::OpenQgisLayer(uri, file) => self.open_in_qgis_ex(&[uri], &[file]),
            Action::ToggleExpand(i) => {
                if let Some(it) = self.ps.items.get(i).cloned() {
                    if !self.ps.expanded.contains(&i) {
                        self.request_subs(&it);
                    }
                }
                if !self.ps.expanded.remove(&i) {
                    self.ps.expanded.insert(i);
                }
            }
            Action::SelectSidecar(i, si) => {
                self.ps.selected.clear();
                self.ps.cursor = Some(i);
                self.ps.anchor = Some(i);
                self.ps.expanded.insert(i);
                self.ps.sel_sidecar = Some((i, si));
            }
            Action::OpenPath(p) => match crate::vfs::real_path(&p)
                .and_then(|r| crate::launch::open_path(&r).map_err(|e| e.to_string()))
            {
                Ok(_) => self.set_status(format!("Opened {}", paths::display(&p))),
                Err(e) => self.set_status(format!("Cannot open: {e}")),
            },
            Action::Back => self.go_back(),
            Action::Forward => self.go_forward(),
            Action::Up => self.go_up(),
            Action::Refresh => {
                self.hover_cache.clear();
                if let Some(d) = self.ps.cur_dir.clone() {
                    self.tree.invalidate(&d);
                }
                self.refresh();
            }
            Action::Regroup => self.regroup(),
            Action::RebuildView => self.rebuild_view(),
        }
    }

    // ---------------------------------------------------------------- keyboard

    fn handle_input(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::L)) {
            self.focus_address = true;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::F)) {
            actions.push(Action::OpenFind);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            self.focus_filter = true;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
            actions.push(Action::Refresh);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F3)) {
            actions.push(Action::ToggleSplit);
        }
        let (x1, x2) = ctx.input(|i| {
            (
                i.pointer.button_pressed(PointerButton::Extra1),
                i.pointer.button_pressed(PointerButton::Extra2),
            )
        });
        if x1 {
            actions.push(Action::Back);
        }
        if x2 {
            actions.push(Action::Forward);
        }

        // Files dropped from Explorer: go there.
        let dropped = ctx.input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone()));
        if let Some(p) = dropped {
            actions.push(Action::NavigateInput(paths::display(&p)));
        }

        if ctx.wants_keyboard_input() {
            return;
        }
        let (events, now) = ctx.input(|i| (i.events.clone(), i.time));
        for ev in events {
            match ev {
                Event::Copy => {
                    let shift = ctx.input(|i| i.modifiers.shift);
                    actions.push(Action::CopySel(if shift {
                        CopyFormat::ForwardSlash
                    } else {
                        CopyFormat::Native
                    }));
                }
                Event::Paste(s) => {
                    let s = s.trim().to_string();
                    if !s.contains('\n') && (s.contains('\\') || s.contains('/') || s.contains(':'))
                    {
                        actions.push(Action::NavigateInput(s));
                    }
                }
                Event::Text(t) => {
                    if now - self.type_ahead_time > 1.0 {
                        self.type_ahead.clear();
                    }
                    self.type_ahead_time = now;
                    self.type_ahead.push_str(&t.to_lowercase());
                    let ta = self.type_ahead.clone();
                    if let Some(&ii) = self
                        .ps
                        .view
                        .iter()
                        .find(|&&i| self.ps.items[i].name_lower.starts_with(&ta))
                    {
                        self.select_only(ii);
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let page = 15;
                    match key {
                        Key::ArrowLeft if modifiers.alt => actions.push(Action::Back),
                        Key::ArrowRight if modifiers.alt => actions.push(Action::Forward),
                        Key::ArrowUp if modifiers.alt => actions.push(Action::Up),
                        Key::ArrowRight => {
                            if let Some(c) = self.ps.cursor {
                                if self
                                    .ps
                                    .items
                                    .get(c)
                                    .map(|i| !i.sidecars.is_empty() || has_subs(i))
                                    .unwrap_or(false)
                                {
                                    if let Some(it) = self.ps.items.get(c).cloned() {
                                        self.request_subs(&it);
                                    }
                                    self.ps.expanded.insert(c);
                                }
                            }
                        }
                        Key::ArrowLeft => {
                            if let Some(c) = self.ps.cursor {
                                self.ps.expanded.remove(&c);
                                if self.ps.sel_sidecar.is_some() {
                                    self.select_only(c);
                                }
                            }
                        }
                        Key::ArrowDown => self.move_cursor(1, modifiers.shift),
                        Key::ArrowUp => self.move_cursor(-1, modifiers.shift),
                        Key::PageDown => self.move_cursor(page, modifiers.shift),
                        Key::PageUp => self.move_cursor(-page, modifiers.shift),
                        Key::Home => {
                            self.move_cursor(-(self.ps.view.len() as isize), modifiers.shift)
                        }
                        Key::End => self.move_cursor(self.ps.view.len() as isize, modifiers.shift),
                        Key::Enter => {
                            if let Some(c) = self.ps.cursor {
                                actions.push(Action::Open(c));
                            }
                        }
                        Key::Backspace => actions.push(Action::Up),
                        Key::Tab => actions.push(Action::SwitchPane),
                        Key::Escape => {
                            if !self.ps.filter.is_empty() {
                                self.ps.filter.clear();
                                actions.push(Action::RebuildView);
                            } else {
                                self.ps.selected.clear();
                            }
                        }
                        Key::A if modifiers.command => {
                            self.ps.selected = self.ps.view.iter().copied().collect();
                        }
                        Key::D if modifiers.command => {
                            if let Some(d) = self.ps.cur_dir.clone() {
                                actions.push(Action::AddFavorite(d));
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    // ---------------------------------------------------------------- UI: toolbar

    fn toolbar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.ps.back.is_empty(),
                    Button::new(RichText::new("←").size(18.0)).frame_when_inactive(false),
                )
                .on_hover_text("Back (Alt+Left)")
                .clicked()
            {
                actions.push(Action::Back);
            }
            if ui
                .add_enabled(
                    !self.ps.fwd.is_empty(),
                    Button::new(RichText::new("→").size(18.0)).frame_when_inactive(false),
                )
                .on_hover_text("Forward (Alt+Right)")
                .clicked()
            {
                actions.push(Action::Forward);
            }
            let has_parent = self.ps.cur_dir.as_ref().and_then(|c| c.parent()).is_some();
            if ui
                .add_enabled(
                    has_parent,
                    Button::new(RichText::new("↑").size(18.0)).frame_when_inactive(false),
                )
                .on_hover_text("Up (Backspace)")
                .clicked()
            {
                actions.push(Action::Up);
            }
            if ui
                .add(Button::new(RichText::new("⟳").size(16.0)).frame_when_inactive(false))
                .on_hover_text("Refresh (F5)")
                .clicked()
            {
                actions.push(Action::Refresh);
            }
            if ui
                .add(Button::selectable(self.settings.split, "Split"))
                .on_hover_text("Two folder panes side by side (F3); Tab switches pane")
                .clicked()
            {
                actions.push(Action::ToggleSplit);
            }
            if ui
                .add(Button::selectable(self.find.is_some(), "Find…"))
                .on_hover_text("Find datasets by type and area in this folder and its subfolders (Ctrl+Shift+F)")
                .clicked()
            {
                actions.push(Action::OpenFind);
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button("☰", |ui| {
                    let s = &mut self.settings;
                    if ui.checkbox(&mut s.gis_only, "GIS datasets only").changed() {
                        actions.push(Action::RebuildView);
                    }
                    if ui
                        .checkbox(&mut s.show_sidecars, "Show sidecar files separately")
                        .changed()
                    {
                        actions.push(Action::Regroup);
                    }
                    if ui
                        .checkbox(&mut s.show_hidden, "Show hidden files")
                        .changed()
                    {
                        actions.push(Action::RebuildView);
                        actions.push(Action::ClearTree);
                    }
                    ui.checkbox(&mut s.prefer_unc, "Convert mapped drives to UNC")
                        .on_hover_text(r"Z:\data  becomes  \\server\share\data");
                    ui.separator();
                    ui.checkbox(&mut s.open_gis_in_qgis, "Open GIS data in QGIS (Enter / double-click)")
                        .on_hover_text("Shapefiles, GeoTIFF and other rasters, GeoPackage, File GDB, vector files, QGIS projects. Images and text use the default application.");
                    ui.label(crate::theme::caption("QGIS"));
                    match &self.qgis {
                        Some(q) => ui.label(RichText::new(format!("✔ {}", q.describe())).small()),
                        None => ui.label(RichText::new("Not found: enter the path below").small().color(Color32::from_rgb(220, 140, 40))),
                    };
                    ui.add(
                        TextEdit::singleline(&mut s.qgis_path)
                            .id_salt("qgis_path")
                            .hint_text(if cfg!(windows) { r"auto, or C:\…\bin\qgis-ltr-bin.exe" } else { "auto, or /path/to/qgis" })
                            .desired_width(280.0),
                    );
                    ui.checkbox(&mut s.qgis_link, "Add to the running QGIS (Cartella Link plugin)")
                        .on_hover_text("When QGIS is open with the Cartella Link plugin enabled, datasets are added to its current project instead of starting a new QGIS");
                    let installed = crate::qgis_link::plugin_installed();
                    ui.horizontal(|ui| {
                        if ui
                            .small_button(if installed { "Update QGIS plugin" } else { "Install QGIS plugin" })
                            .on_hover_text("Copies the Cartella Link plugin into your QGIS profile; then enable it once in Plugins › Manage and Install Plugins")
                            .clicked()
                        {
                            actions.push(Action::InstallQgisPlugin);
                        }
                        ui.label(RichText::new(if installed { "installed" } else { "not installed" }).small().weak());
                    });
                    ui.separator();
                    ui.label(crate::theme::caption("Other GIS"));
                    let found: Vec<(crate::apps::ExtApp, Option<String>)> = self
                        .ext_apps
                        .iter()
                        .map(|(a, l)| (*a, l.as_ref().map(|l| l.describe())))
                        .collect();
                    for (app, desc) in found {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(app.name()).small().strong());
                            match desc {
                                Some(d) => ui.label(RichText::new(format!("✔ {d}")).small()),
                                None => ui.label(RichText::new("not found").small().weak()),
                            };
                        });
                        let (field, id) = match app {
                            crate::apps::ExtApp::RustGis => (&mut s.rustgis_path, "rustgis_path"),
                            crate::apps::ExtApp::Saga => (&mut s.saga_path, "saga_path"),
                            crate::apps::ExtApp::Grass => (&mut s.grass_path, "grass_path"),
                        };
                        ui.add(
                            TextEdit::singleline(field)
                                .id_salt(id)
                                .hint_text("auto, or path to the program")
                                .desired_width(280.0),
                        );
                    }
                    ui.separator();
                    if ui.button("🎨  Appearance…").clicked() {
                        self.show_appearance = true;
                        self.appearance_snapshot = Some(self.settings.appearance.clone());
                        ui.close();
                    }
                    ui.separator();
                    ui.label(
                        RichText::new(format!("Cartella {}", env!("CARGO_PKG_VERSION"))).weak(),
                    );
                });
                if !self.ps.filter.is_empty()
                    && ui
                        .small_button("✖")
                        .on_hover_text("Clear filter (Esc)")
                        .clicked()
                {
                    self.ps.filter.clear();
                    actions.push(Action::RebuildView);
                }
                let fr = ui.add(
                    TextEdit::singleline(&mut self.ps.filter)
                        .id_salt("filter_box")
                        .margin(egui::Margin::symmetric(8, 5))
                        .desired_width(160.0)
                        .hint_text("🔍 Filter (Ctrl+F)"),
                );
                let fr = fr.on_hover_text(
                    "Text, or wildcards: *.shp *.tif  (several patterns separated by space)",
                );
                if self.focus_filter {
                    self.focus_filter = false;
                    fr.request_focus();
                }
                if fr.changed() {
                    actions.push(Action::RebuildView);
                }
                self.type_filter_combo(ui, actions);
                if ui
                    .add(Button::new("⭐").frame_when_inactive(false))
                    .on_hover_text("Add current folder to favorites (Ctrl+D)")
                    .clicked()
                {
                    if let Some(d) = self.ps.cur_dir.clone() {
                        actions.push(Action::AddFavorite(d));
                    }
                }
                if ui
                    .add(Button::new("Copy path").frame_when_inactive(false))
                    .on_hover_text("Copy the path shown in the address bar (selected dataset, or the folder)")
                    .clicked()
                {
                    let p = PathBuf::from(self.ps.address.clone());
                    self.copy_paths(&[p], CopyFormat::Native);
                }

                let out = TextEdit::singleline(&mut self.ps.address)
                    .id_salt("address_bar")
                    .font(TextStyle::Monospace)
                    .margin(egui::Margin::symmetric(10, 5))
                    .desired_width(ui.available_width())
                    .hint_text(r"Paste a path: \\server\share\…  or  Z:\…  (Ctrl+L)")
                    .show(ui);
                if self.focus_address {
                    self.focus_address = false;
                    out.response.request_focus();
                    let mut st = out.state.clone();
                    let n = self.ps.address.chars().count();
                    st.cursor
                        .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(n))));
                    st.store(ui.ctx(), out.response.id);
                }
                self.address_editing = out.response.has_focus();
                if out.response.lost_focus() {
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        actions.push(Action::NavigateInput(self.ps.address.clone()));
                    } else if let Some(d) = &self.ps.cur_dir {
                        self.ps.address = paths::display(d);
                    }
                }
            });
        });
    }

    // ---------------------------------------------------------------- UI: sidebar

    fn sidebar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let cur = self
            .ps
            .cur_dir
            .as_ref()
            .map(|d| paths::display(d))
            .unwrap_or_default();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                CollapsingHeader::new(crate::theme::caption("Favorites"))
                    .default_open(true)
                    .show(ui, |ui| {
                        if self.settings.favorites.is_empty() {
                            ui.label(
                                RichText::new("Add folders with ⭐ or Ctrl+D")
                                    .weak()
                                    .small(),
                            );
                        }
                        let n = self.settings.favorites.len();
                        for i in 0..n {
                            let f = self.settings.favorites[i].clone();
                            if self.renaming_fav == Some(i) {
                                let r = ui.text_edit_singleline(&mut self.fav_name_buf);
                                r.request_focus();
                                if r.lost_focus() {
                                    if !ui.input(|inp| inp.key_pressed(Key::Escape))
                                        && !self.fav_name_buf.trim().is_empty()
                                    {
                                        self.settings.favorites[i].name =
                                            self.fav_name_buf.trim().to_string();
                                    }
                                    self.renaming_fav = None;
                                }
                                continue;
                            }
                            let r = ui
                                .selectable_label(cur == f.path, &f.name)
                                .on_hover_text(&f.path);
                            if r.clicked() {
                                actions.push(Action::Navigate(PathBuf::from(&f.path)));
                            }
                            r.context_menu(|ui| {
                                if ui.button("Copy path").clicked() {
                                    actions.push(Action::CopyText(f.path.clone(), "path".into()));
                                    ui.close();
                                }
                                if ui.button("Rename").clicked() {
                                    actions.push(Action::StartRenameFavorite(i));
                                    ui.close();
                                }
                                if i > 0 && ui.button("Move up").clicked() {
                                    actions.push(Action::MoveFavorite(i, -1));
                                    ui.close();
                                }
                                if i + 1 < n && ui.button("Move down").clicked() {
                                    actions.push(Action::MoveFavorite(i, 1));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Remove").clicked() {
                                    actions.push(Action::RemoveFavorite(i));
                                    ui.close();
                                }
                            });
                        }
                    });

                CollapsingHeader::new(crate::theme::caption("Recent"))
                    .default_open(false)
                    .show(ui, |ui| {
                        for r in &self.settings.recent {
                            let name = Path::new(r)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| r.clone());
                            let resp = ui.selectable_label(cur == *r, name).on_hover_text(r);
                            if resp.clicked() {
                                actions.push(Action::Navigate(PathBuf::from(r)));
                            }
                        }
                    });

                ui.add_space(4.0);
                ui.label(crate::theme::caption("Folders"));
                // Roots: drives (UNC for mapped ones) + the roots of the open panes
                let mut roots: Vec<(String, PathBuf)> = Vec::new();
                for d in &self.drives {
                    let (label, path) = match (&d.unc, self.settings.prefer_unc) {
                        (Some(u), true) => (format!("{}  {}", d.label, u), PathBuf::from(u)),
                        (Some(u), false) => (format!("{}  {}", d.label, u), d.path.clone()),
                        _ => (d.label.clone(), d.path.clone()),
                    };
                    roots.push((label, path));
                }
                for d in [self.ps.cur_dir.clone(), self.other.cur_dir.clone()]
                    .into_iter()
                    .flatten()
                {
                    let r = crate::tree::root_of(&d);
                    let k = crate::tree::key(&r);
                    if !roots.iter().any(|(_, p)| crate::tree::key(p) == k) {
                        roots.push((paths::display(&r), r));
                    }
                }
                let mut tacts = Vec::new();
                let cur_dir = self.ps.cur_dir.clone();
                self.tree.ui(
                    ui,
                    &roots,
                    cur_dir.as_deref(),
                    self.settings.show_hidden,
                    &mut tacts,
                );
                for t in tacts {
                    match t {
                        crate::tree::TreeAction::Navigate(p) => actions.push(Action::Navigate(p)),
                        crate::tree::TreeAction::AddFavorite(p) => {
                            actions.push(Action::AddFavorite(p))
                        }
                        crate::tree::TreeAction::CopyPath(p) => {
                            actions.push(Action::CopyText(paths::display(&p), "path".into()))
                        }
                    }
                }
            });
    }

    // ---------------------------------------------------------------- UI: file list

    fn file_list(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ui.style_mut().interaction.selectable_labels = false;

        if let Some(err) = self.ps.load_error.clone() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("⚠").size(32.0));
                ui.label(RichText::new(err).strong());
                if let Some(d) = &self.ps.cur_dir {
                    ui.label(RichText::new(paths::display(d)).monospace().weak());
                }
                ui.add_space(8.0);
                if ui.button("Retry").clicked() {
                    actions.push(Action::Refresh);
                }
            });
            return;
        }
        if self.ps.loading && self.ps.raw.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.label("Loading…");
            });
            return;
        }
        if self.ps.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("Loading… {} entries", self.ps.raw.len()));
            });
            return;
        }
        if self.ps.view.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                let msg = if self.ps.items.is_empty() {
                    "Empty folder"
                } else if self.ps.type_filter.is_some() && self.ps.filter.is_empty() {
                    "No datasets of this type here"
                } else {
                    "Nothing matches the current filter"
                };
                ui.label(RichText::new(msg).weak());
            });
            return;
        }

        let mods = ui.input(|i| i.modifiers);
        let (sort, desc) = (self.settings.sort, self.settings.sort_desc);
        let arrow = |k: SortKey| {
            if k == sort {
                if desc {
                    " ⏷"
                } else {
                    " ⏶"
                }
            } else {
                ""
            }
        };
        let text_h = ui.text_style_height(&TextStyle::Body);
        let row_h = text_h + 6.0;
        // Narrow pane (split view): no Type column, short dates.
        let compact = ui.available_width() < 640.0;
        let name_w = if compact {
            (ui.available_width() - 62.0 - 78.0 - 20.0).max(120.0)
        } else {
            (ui.available_width() - 130.0 - 80.0 - 130.0 - 30.0).max(200.0)
        };
        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));

        let mut table = TableBuilder::new(ui)
            .id_salt(if compact { "files_compact" } else { "files" })
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::initial(name_w).at_least(100.0).clip(true));
        if !compact {
            table = table.column(Column::initial(130.0).at_least(60.0).clip(true));
        }
        table = table
            .column(Column::initial(if compact { 62.0 } else { 80.0 }).at_least(45.0))
            .column(
                Column::remainder()
                    .at_least(if compact { 70.0 } else { 120.0 })
                    .clip(true),
            )
            .min_scrolled_height(0.0)
            .auto_shrink([false, false]);
        let fmt_t = move |t| {
            let s = paths::fmt_time(t);
            if compact && s.len() > 10 {
                s[2..10].to_string()
            } else {
                s
            }
        };
        let rows: Vec<(usize, Option<usize>)> = {
            let mut r = Vec::with_capacity(self.ps.view.len());
            for &ii in &self.ps.view {
                r.push((ii, None));
                if self.ps.expanded.contains(&ii) {
                    let it = &self.ps.items[ii];
                    match self.subs.get(&it.path) {
                        Some(SubState::Ready(v)) => {
                            for k in 0..v.len() {
                                r.push((ii, Some(SUB_BASE + k)));
                            }
                        }
                        Some(_) => r.push((ii, Some(SUB_BASE - 1))),
                        None => {}
                    }
                    for si in 0..it.sidecars.len() {
                        r.push((ii, Some(si)));
                    }
                }
            }
            r
        };
        if let Some(target) = self.ps.scroll_to.take() {
            if let Some(r) = rows.iter().position(|&(i, s)| i == target && s.is_none()) {
                table = table.scroll_to_row(r, None);
            }
        }

        let items = &self.ps.items;
        let selected = &self.ps.selected;
        let expanded = &self.ps.expanded;
        let sel_sidecar = self.ps.sel_sidecar;
        let sel_sub = self.ps.sel_sub;
        let subs = &self.subs;
        let qgis_ok = self.qgis.is_some();
        let avail: Vec<(crate::apps::ExtApp, bool)> = self
            .ext_apps
            .iter()
            .map(|(a, l)| (*a, l.is_some()))
            .collect();
        let hover_cache = &self.hover_cache;
        let mut hover_req: Option<usize> = None;
        table
            .header(row_h + 2.0, |mut h| {
                for (k, label) in [
                    (SortKey::Name, "Name"),
                    (SortKey::Type, "Type"),
                    (SortKey::Size, "Size"),
                    (SortKey::Modified, "Modified"),
                ] {
                    if compact && k == SortKey::Type {
                        continue;
                    }
                    h.col(|ui| {
                        if ui
                            .add(
                                Button::new(crate::theme::caption(&format!("{label}{}", arrow(k))))
                                    .frame(false),
                            )
                            .clicked()
                        {
                            actions.push(Action::Sort(k));
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(row_h, rows.len(), |mut row| {
                    let (ii, sub) = rows[row.index()];
                    let it = &items[ii];
                    if let Some(code) = sub.filter(|c| *c >= SUB_BASE - 1) {
                        // ---- layer / table inside the dataset or project
                        let entry = match subs.get(&it.path) {
                            Some(SubState::Ready(v)) if code >= SUB_BASE => {
                                v.get(code - SUB_BASE).cloned()
                            }
                            _ => None,
                        };
                        let k = code.saturating_sub(SUB_BASE);
                        row.set_selected(entry.is_some() && sel_sub == Some((ii, k)));
                        row.col(|ui| {
                            ui.add_space(30.0);
                            match (&entry, subs.get(&it.path)) {
                                (Some(e), _) => {
                                    crate::icons::icon(ui, e.kind, 14.0);
                                    let mut t = RichText::new(&e.label);
                                    if matches!(e.target, SubTarget::Unavailable) {
                                        t = t.weak();
                                    }
                                    ui.add(Label::new(t).truncate());
                                }
                                (None, Some(SubState::Failed(err))) => {
                                    ui.label(RichText::new(format!("⚠ {err}")).weak().small());
                                }
                                _ => {
                                    ui.spinner();
                                    ui.label(RichText::new("Reading layers…").weak().small());
                                }
                            }
                        });
                        if !compact {
                            row.col(|ui| {
                                if let Some(e) = &entry {
                                    ui.add(
                                        Label::new(RichText::new(&e.detail).weak().italics())
                                            .truncate(),
                                    );
                                }
                            });
                        }
                        row.col(|_| {});
                        row.col(|_| {});
                        let Some(e) = entry else { return };
                        let resp = row.response();
                        if resp.double_clicked() {
                            match &e.target {
                                SubTarget::GpkgLayer(name) => actions.push(Action::OpenQgisLayer(
                                    PathBuf::from(format!(
                                        "{}|layername={name}",
                                        it.path.display()
                                    )),
                                    it.path.clone(),
                                )),
                                SubTarget::Source { file, .. } => {
                                    actions.push(Action::RevealPath(file.clone()))
                                }
                                SubTarget::Unavailable => {}
                            }
                        } else if resp.clicked() || resp.secondary_clicked() {
                            actions.push(Action::SelectSub(ii, k));
                        }
                        let path = it.path.clone();
                        resp.context_menu(|ui| {
                            match &e.target {
                                SubTarget::GpkgLayer(name) => {
                                    if ui.button("🗺  Open layer in QGIS").clicked() {
                                        actions.push(Action::OpenQgisLayer(
                                            PathBuf::from(format!(
                                                "{}|layername={name}",
                                                path.display()
                                            )),
                                            path.clone(),
                                        ));
                                        ui.close();
                                    }
                                    if ui.button("Copy layer URI").clicked() {
                                        actions.push(Action::CopyText(
                                            format!("{}|layername={name}", paths::display(&path)),
                                            "layer URI".into(),
                                        ));
                                        ui.close();
                                    }
                                }
                                SubTarget::Source { file, .. } => {
                                    if ui.button("📂  Show source file").clicked() {
                                        actions.push(Action::RevealPath(file.clone()));
                                        ui.close();
                                    }
                                    if ui.button("Copy source path").clicked() {
                                        actions.push(Action::CopyText(
                                            paths::display(file),
                                            "path".into(),
                                        ));
                                        ui.close();
                                    }
                                }
                                SubTarget::Unavailable => {}
                            }
                            if !e.source.is_empty() && ui.button("Copy data source").clicked() {
                                actions
                                    .push(Action::CopyText(e.source.clone(), "data source".into()));
                                ui.close();
                            }
                        });
                        return;
                    }
                    if let Some(si) = sub {
                        // ---- sidecar row
                        let sc = &it.sidecars[si];
                        row.set_selected(sel_sidecar == Some((ii, si)));
                        row.col(|ui| {
                            ui.add_space(30.0);
                            let (kind, _) = scan::classify(&scan::ext_of(&sc.path), false);
                            crate::icons::icon(ui, kind, 14.0);
                            ui.add(
                                Label::new(
                                    RichText::new(&sc.name).color(ui.visuals().weak_text_color()),
                                )
                                .truncate(),
                            );
                        });
                        if !compact {
                            row.col(|ui| {
                                ui.add(
                                    Label::new(
                                        RichText::new(scan::sidecar_label(&sc.name))
                                            .weak()
                                            .italics(),
                                    )
                                    .truncate(),
                                );
                            });
                        }
                        row.col(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(paths::human_size(sc.size)).weak());
                            });
                        });
                        row.col(|ui| {
                            ui.label(RichText::new(fmt_t(sc.modified)).weak());
                        });
                        let resp = row.response();
                        if resp.double_clicked() {
                            actions.push(Action::OpenPath(sc.path.clone()));
                        } else if resp.clicked() || resp.secondary_clicked() {
                            actions.push(Action::SelectSidecar(ii, si));
                        }
                        let p = sc.path.clone();
                        resp.context_menu(|ui| {
                            if ui.button("↗ Open").clicked() {
                                actions.push(Action::OpenPath(p.clone()));
                                ui.close();
                            }
                            if ui.button("Show in Explorer").clicked() {
                                actions.push(Action::ShowInExplorer(p.clone()));
                                ui.close();
                            }
                            ui.separator();
                            for f in [
                                CopyFormat::Native,
                                CopyFormat::ForwardSlash,
                                CopyFormat::PythonRaw,
                                CopyFormat::Quoted,
                                CopyFormat::NameOnly,
                            ] {
                                if ui.button(f.label()).clicked() {
                                    actions.push(Action::CopyText(
                                        paths::format_path(&p, f),
                                        "path".into(),
                                    ));
                                    ui.close();
                                }
                            }
                        });
                        return;
                    }
                    // ---- main row
                    row.set_selected(selected.contains(&ii));
                    let mut toggle = false;
                    row.col(|ui| {
                        if it.sidecars.is_empty() && !has_subs(it) {
                            ui.add_space(14.0);
                        } else {
                            let (r, resp) =
                                ui.allocate_exact_size(egui::vec2(14.0, row_h), Sense::click());
                            let open = expanded.contains(&ii);
                            let c = if resp.hovered() {
                                ui.visuals().strong_text_color()
                            } else {
                                ui.visuals().weak_text_color()
                            };
                            let m = r.center();
                            let pts = if open {
                                vec![
                                    egui::pos2(m.x - 4.0, m.y - 2.0),
                                    egui::pos2(m.x + 4.0, m.y - 2.0),
                                    egui::pos2(m.x, m.y + 3.0),
                                ]
                            } else {
                                vec![
                                    egui::pos2(m.x - 2.0, m.y - 4.0),
                                    egui::pos2(m.x + 3.0, m.y),
                                    egui::pos2(m.x - 2.0, m.y + 4.0),
                                ]
                            };
                            ui.painter().add(egui::Shape::convex_polygon(
                                pts,
                                c,
                                egui::Stroke::NONE,
                            ));
                            if resp
                                .on_hover_text(if has_subs(it) {
                                    "Show / hide layers and files (→ / ←)"
                                } else {
                                    "Show / hide the dataset files (→ / ←)"
                                })
                                .clicked()
                            {
                                toggle = true;
                            }
                        }
                        crate::icons::icon(ui, it.kind, 16.0);
                        let mut name = RichText::new(&it.name);
                        if it.hidden {
                            name = name.weak();
                        }
                        ui.add(Label::new(name).truncate());
                        if !it.sidecars.is_empty() && !expanded.contains(&ii) {
                            ui.label(
                                RichText::new(format!("+{}", it.sidecars.len()))
                                    .small()
                                    .weak(),
                            );
                        }
                    });
                    if !compact {
                        row.col(|ui| {
                            ui.add(Label::new(RichText::new(it.type_label).weak()).truncate());
                        });
                    }
                    row.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !it.is_dir {
                                ui.label(paths::human_size(it.size));
                            }
                        });
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(fmt_t(it.modified)).weak());
                    });
                    let resp = row.response();
                    if toggle {
                        actions.push(Action::ToggleExpand(ii));
                    } else if resp.double_clicked() {
                        actions.push(Action::Open(ii));
                    } else if resp.clicked() {
                        actions.push(Action::Click(ii, mods));
                    }
                    if resp.secondary_clicked() {
                        actions.push(Action::RightClick(ii));
                    }
                    let resp = if hover_preview_kind(it.kind) {
                        resp.on_hover_ui_at_pointer(|ui| {
                            if !hover_cache.contains_key(&it.path) {
                                hover_req = Some(ii);
                            }
                            hover_tooltip(ui, it, hover_cache.get(&it.path));
                        })
                    } else {
                        resp
                    };
                    resp.context_menu(|ui| row_menu(ui, it, ii, qgis_ok, &avail, actions));
                });
            });
        if let Some(ii) = hover_req {
            self.request_hover(ii);
        }
    }

    // ---------------------------------------------------------------- UI: details

    fn details_panel(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        if self.ps.sel_sub.is_some() {
            if let Some(it) = self.sub_item() {
                let details = std::mem::replace(&mut self.details, Details::None);
                self.item_details(ui, &it, None, &details, actions);
                self.details = details;
                return;
            }
        }
        if let Some((i, si)) = self.ps.sel_sidecar {
            if let Some(raw) = self
                .ps
                .items
                .get(i)
                .and_then(|it| it.sidecars.get(si))
                .cloned()
            {
                let it = scan::item_from_raw(&raw);
                let details = std::mem::replace(&mut self.details, Details::None);
                self.item_details(ui, &it, None, &details, actions);
                self.details = details;
                return;
            }
        }
        {
            let sel: Vec<usize> = self
                .ps
                .view
                .iter()
                .copied()
                .filter(|i| self.ps.selected.contains(i))
                .collect();
            if sel.len() == 1 {
                let it = self.ps.items[sel[0]].clone();
                let details = std::mem::replace(&mut self.details, Details::None);
                self.item_details(ui, &it, Some(sel[0]), &details, actions);
                self.details = details;
                return;
            }
        }
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let sel: Vec<usize> = self
                    .ps
                    .view
                    .iter()
                    .copied()
                    .filter(|i| self.ps.selected.contains(i))
                    .collect();
                match sel.len() {
                    0 => self.folder_summary(ui, actions),
                    n => {
                        let total: u64 = sel.iter().map(|&i| self.ps.items[i].size).sum();
                        ui.heading(format!("{n} items selected"));
                        ui.label(RichText::new(paths::human_size(total)).weak());
                        ui.add_space(6.0);
                        copy_buttons(ui, actions);
                        let usable: Vec<Item> = sel
                            .iter()
                            .map(|&i| &self.ps.items[i])
                            .filter(|it| meta::mosaic::usable(it))
                            .cloned()
                            .collect();
                        if usable.len() >= 2 {
                            if let Some(dir) = self.ps.cur_dir.clone() {
                                ui.add_space(6.0);
                                mosaic_button(ui, &dir, usable, self.mosaic_build.is_some(), "selected", actions);
                            }
                        }
                        ui.add_space(6.0);
                        for &i in sel.iter().take(200) {
                            ui.horizontal(|ui| {
                                crate::icons::icon(ui, self.ps.items[i].kind, 14.0);
                                ui.label(&self.ps.items[i].name);
                            });
                        }
                    }
                }
            });
    }

    fn folder_summary(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Some(dir) = self.ps.cur_dir.clone() else {
            return;
        };
        ui.horizontal(|ui| {
            crate::icons::icon(ui, Kind::Folder, 22.0);
            ui.heading(
                dir.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| paths::display(&dir)),
            );
        });
        path_line(ui, &dir);
        copy_buttons(ui, actions);
        ui.add_space(8.0);
        if !self.ps.loading && self.ps.load_error.is_none() {
            let mut counts: Vec<(&'static str, Kind, usize)> = Vec::new();
            for it in self.ps.view.iter().map(|&i| &self.ps.items[i]) {
                match counts.iter_mut().find(|c| c.0 == it.type_label) {
                    Some(c) => c.2 += 1,
                    None => counts.push((it.type_label, it.kind, 1)),
                }
            }
            counts.sort_by(|a, b| b.2.cmp(&a.2));
            let usable: Vec<Item> = self
                .ps
                .view
                .iter()
                .map(|&i| &self.ps.items[i])
                // earlier mosaics saved here are not mosaicked again
                .filter(|it| meta::mosaic::usable(it) && !it.name_lower.starts_with("mosaic_"))
                .cloned()
                .collect();
            if usable.len() >= 2 {
                mosaic_button(ui, &dir, usable, self.mosaic_build.is_some(), "in this folder", actions);
                ui.add_space(8.0);
            }
            Grid::new("folder_counts")
                .num_columns(2)
                .striped(true)
                .show(ui, |ui| {
                    for (label, kind, n) in counts {
                        ui.horizontal(|ui| {
                            crate::icons::icon(ui, kind, 14.0);
                            ui.label(label);
                        });
                        ui.label(fmt_int(n as u64));
                        ui.end_row();
                    }
                });
        }
        ui.add_space(12.0);
        CollapsingHeader::new("⌨ Keyboard shortcuts")
            .default_open(false)
            .show(ui, |ui| {
                Grid::new("keys").num_columns(2).show(ui, |ui| {
                    for (k, v) in [
                        ("Ctrl+C", "Copy selected path(s)"),
                        ("Ctrl+Shift+C", "Copy with forward slashes"),
                        ("Ctrl+V", "Paste a path anywhere to go there"),
                        ("Ctrl+L", "Edit address"),
                        ("Ctrl+F", "Filter"),
                        ("Ctrl+Shift+F", "Find datasets (type, area)"),
                        ("Ctrl+D", "Add folder to favorites"),
                        ("Enter / double-click", "Open"),
                        ("Backspace, Alt+Up", "Parent folder"),
                        ("Alt+Left / Alt+Right", "Back / forward"),
                        ("F5", "Refresh"),
                        ("Type letters", "Jump to name"),
                        ("Drop a file", "Go to its folder"),
                    ] {
                        ui.label(RichText::new(k).monospace());
                        ui.label(v);
                        ui.end_row();
                    }
                });
            });
    }

    // ---------------------------------------------------------------- details: key facts, tabs

    fn key_facts(&self, it: &Item, details: &Details) -> Vec<Fact> {
        let mut f = Vec::new();
        let crs_fact = |code: Option<u32>, inferred: bool, name: Option<String>| -> Fact {
            match (code, name) {
                (None, None) => Fact::warn("CRS", "Unknown", Some("no .prj / CRS info".into())),
                (code, name) => {
                    let value = match code {
                        Some(c) => format!("EPSG:{c}"),
                        None => "No EPSG code".into(),
                    };
                    let mut sub = name
                        .or_else(|| code.and_then(meta::crs::epsg_name))
                        .unwrap_or_default();
                    if inferred {
                        sub.push_str("  (code inferred from name)");
                    }
                    Fact::accent("CRS", value, Some(sub))
                }
            }
        };
        let stats_band0 = || -> Option<&meta::stats::NumStats> {
            match &self.stats {
                Some(Ok(meta::stats::Stats::Raster(r))) => r.bands.first(),
                _ => None,
            }
        };
        match details {
            Details::Shapefile(s) => {
                f.push(match &s.crs {
                    Some(c) => crs_fact(c.epsg, c.epsg_inferred, Some(c.name.clone())),
                    None => crs_fact(None, false, None),
                });
                f.push(Fact::new(
                    "Features",
                    s.n_features.map(fmt_int).unwrap_or("?".into()),
                    None,
                ));
                f.push(Fact::new("Geometry", s.geom_type.clone(), None));
                if let Some(d) = &s.dbf {
                    f.push(Fact::new("Fields", d.fields.len().to_string(), None));
                }
            }
            Details::Dbf(d) => {
                f.push(Fact::new("Records", fmt_int(d.n_records as u64), None));
                f.push(Fact::new("Fields", d.fields.len().to_string(), None));
            }
            Details::GeoPackage(g) if it.sub.is_some() => {
                if let Some(l) = g.layers.iter().find(|l| Some(&l.name) == it.sub.as_ref()) {
                    if l.geom_col.is_some() {
                        let name = l
                            .srs
                            .as_ref()
                            .map(|s| s.split(" – ").nth(1).unwrap_or(s).to_string());
                        f.push(crs_fact(l.srs_code, false, name));
                        f.push(Fact::new(
                            "Geometry",
                            l.geom_type.clone().unwrap_or_default(),
                            None,
                        ));
                    }
                    if let Some(n) = l.n_rows {
                        f.push(Fact::new(
                            if l.geom_col.is_some() {
                                "Features"
                            } else {
                                "Rows"
                            },
                            fmt_int(n.max(0) as u64),
                            None,
                        ));
                    }
                }
            }
            Details::GeoPackage(g) => {
                let feats: Vec<_> = g.layers.iter().filter(|l| l.geom_col.is_some()).collect();
                if let Some(l) = feats.first() {
                    let name = l
                        .srs
                        .as_ref()
                        .map(|s| s.split(" – ").nth(1).unwrap_or(s).to_string());
                    f.push(crs_fact(l.srs_code, false, name));
                }
                f.push(Fact::new(
                    "Layers",
                    g.layers.len().to_string(),
                    Some(format!("{} with geometry", feats.len())),
                ));
                let tot: i64 = feats.iter().filter_map(|l| l.n_rows).sum();
                f.push(Fact::new(
                    "Features",
                    fmt_int(tot as u64),
                    Some("all layers".into()),
                ));
            }
            Details::Raster(r) => {
                let (code, name) = match &r.tiff {
                    Some(t) if t.epsg.is_some() => (
                        t.epsg,
                        t.epsg.and_then(meta::crs::epsg_name).or(t.citation.clone()),
                    ),
                    _ => match &r.crs {
                        Some(c) => (c.epsg, Some(c.name.clone())),
                        None => (None, None),
                    },
                };
                let inferred = r.tiff.as_ref().and_then(|t| t.epsg).is_none()
                    && r.crs.as_ref().map(|c| c.epsg_inferred).unwrap_or(false);
                f.push(crs_fact(code, inferred, name));
                let dims = if let Some(t) = &r.tiff {
                    Some((
                        t.width,
                        t.height,
                        t.bands,
                        meta::tiff::data_type_name(
                            t.bits.first().copied().unwrap_or(8),
                            t.sample_format,
                        ),
                    ))
                } else {
                    let g = |k: &str| {
                        r.ascii_header
                            .iter()
                            .find(|(a, _)| a == k)
                            .and_then(|(_, v)| v.parse::<u64>().ok())
                    };
                    match (g("ncols"), g("nrows"), &r.hfa) {
                        _ if r.mosaic.is_some() => {
                            let m = r.mosaic.as_ref().unwrap();
                            Some((m.width as u64, m.height as u64, 1, m.data_type.clone()))
                        }
                        (Some(c), Some(rw), _) => Some((c, rw, 1, "ASCII".to_string())),
                        (_, _, Some(h)) => Some((
                            h.width() as u64,
                            h.height() as u64,
                            h.bands.len() as u64,
                            h.bands[0].pixel_type.name().to_string(),
                        )),
                        _ => None,
                    }
                };
                if let Some((w, h, b, dt)) = dims {
                    f.push(Fact::new(
                        "Columns × rows",
                        format!("{} × {}", fmt_int(w), fmt_int(h)),
                        Some(format!("{b} band(s) · {dt}")),
                    ));
                    f.push(Fact::new("Cells", fmt_int(w * h), None));
                    match stats_band0() {
                        Some(s) => {
                            let pct = |n: u64| {
                                if s.total > 0 {
                                    100.0 * n as f64 / s.total as f64
                                } else {
                                    0.0
                                }
                            };
                            f.push(Fact::new(
                                "Valid cells",
                                fmt_int(s.valid),
                                Some(format!("{:.1}%", pct(s.valid))),
                            ));
                            f.push(Fact::new(
                                "NoData cells",
                                fmt_int(s.nodata),
                                Some(format!("{:.1}%", pct(s.nodata))),
                            ));
                        }
                        None if self.stats_loading => {
                            f.push(Fact::new("Valid / NoData", "computing…", None))
                        }
                        None => {}
                    }
                }
                if let Some(t) = &r.tiff {
                    if let Some(ps) = t.pixel_scale {
                        f.push(Fact::new(
                            "Pixel size",
                            format!("{} × {}", fmt_coord(ps[0]), fmt_coord(ps[1])),
                            None,
                        ));
                    }
                }
                if let Some(m) = &r.mosaic {
                    f.push(Fact::new(
                        "Pixel size",
                        format!("{} × {}", fmt_coord(m.res_x), fmt_coord(m.res_y)),
                        None,
                    ));
                    f.push(Fact::new(
                        "Sources",
                        fmt_int(m.sources.len() as u64),
                        Some(if m.aligned {
                            "on one grid".to_string()
                        } else {
                            "resampled (bilinear)".to_string()
                        }),
                    ));
                }
                if let Some(m) = r.hfa.as_ref().and_then(|h| h.map.as_ref()) {
                    f.push(Fact::new(
                        "Pixel size",
                        format!("{} × {}", fmt_coord(m.pixel_size[0]), fmt_coord(m.pixel_size[1])),
                        (!m.units.is_empty()).then(|| m.units.clone()),
                    ));
                }
            }
            Details::Segy(s) => {
                f.push(Fact::new(
                    "Traces",
                    s.n_traces.map(fmt_int).unwrap_or("?".into()),
                    None,
                ));
                f.push(Fact::new(
                    "Samples",
                    s.samples_per_trace.to_string(),
                    Some(format!("{} µs", s.sample_interval_us)),
                ));
                f.push(Fact::new(
                    "Format",
                    s.format_code.to_string(),
                    Some(meta::segy::format_name(s.format_code).into()),
                ));
            }
            Details::Project(p) if it.sub.is_some() => {
                if let Some(l) = p.layers.iter().find(|l| Some(&l.name) == it.sub.as_ref()) {
                    f.push(Fact::new("Layer type", l.kind.clone(), None));
                    if !l.provider.is_empty() {
                        f.push(Fact::new("Provider", l.provider.clone(), None));
                    }
                    if l.file.is_some() && !l.exists {
                        f.push(Fact::warn(
                            "Source",
                            "Missing",
                            Some("file not found".into()),
                        ));
                    }
                }
            }
            Details::Project(p) => {
                f.push(Fact::new("Layers", p.layers.len().to_string(), None));
                let miss = p.missing();
                if miss > 0 {
                    f.push(Fact::warn(
                        "Missing sources",
                        miss.to_string(),
                        Some("files not found".into()),
                    ));
                }
                if let Some(c) = &p.crs {
                    f.push(Fact::new("Project CRS", c.clone(), None));
                }
            }
            Details::GeoJson(g) => {
                f.push(if g.crs_suspect() {
                    Fact::warn(
                        "CRS",
                        "Missing",
                        Some("no \"crs\" member, coordinates are not lon/lat".into()),
                    )
                } else if g.crs_declared {
                    crs_fact(g.epsg, false, g.crs_name.clone())
                } else {
                    crs_fact(Some(4326), false, Some("WGS 84 (GeoJSON default)".into()))
                });
                f.push(Fact::new("Features", fmt_int(g.n_features as u64), None));
                if !g.geom_types.is_empty() {
                    f.push(Fact::new("Geometry", g.geom_types.join(", "), None));
                }
                f.push(Fact::new("Fields", g.fields.len().to_string(), None));
            }
            Details::Pdf(p) => {
                f.push(Fact::new("Pages", fmt_int(p.pages as u64), None));
                f.push(Fact::new(
                    "Page size",
                    p.page_size_label(),
                    Some("first page".into()),
                ));
                f.push(Fact::new("PDF version", p.version.clone(), None));
            }
            Details::Lidar(l) => {
                f.push(Fact::warn(
                    "CRS",
                    "Not read",
                    Some("LAS CRS records are not parsed".into()),
                ));
                f.push(Fact::new("Points", fmt_int(l.n_points), None));
                f.push(Fact::new(
                    "LAS version",
                    l.version.clone(),
                    Some(format!("point format {}", l.point_format)),
                ));
            }
            Details::Text(t) => {
                if let Some(c) = &t.coords {
                    let mut v = format!("{} · {}", c.names.0.trim(), c.names.1.trim());
                    if let Some(z) = &c.names.2 {
                        v.push_str(&format!(" · {}", z.trim()));
                    }
                    f.push(Fact::new(
                        "Coordinates",
                        v,
                        Some(if c.lonlat {
                            "lon / lat".into()
                        } else {
                            "x / y columns".into()
                        }),
                    ));
                }
                f.push(Fact::new("Encoding", t.encoding.clone(), None));
                if let (Some(d), Some(rows)) = (t.delim, &t.table) {
                    let cols = rows.first().map(|r| r.len()).unwrap_or(0);
                    f.push(Fact::new("Columns", cols.to_string(), Some(d.label())));
                }
                f.push(Fact::new(
                    "Lines",
                    fmt_int(t.lines_shown as u64),
                    Some(if t.truncated {
                        "in preview (64 KB)".into()
                    } else {
                        "whole file".into()
                    }),
                ));
            }
            Details::Parquet(pq) => {
                if let Some(g) = pq.primary_geo() {
                    f.push(if g.crs_missing {
                        Fact::warn(
                            "CRS",
                            "Missing",
                            Some("not in the file; coordinates are projected".into()),
                        )
                    } else if g.declared {
                        crs_fact(g.epsg, false, g.crs_name.clone())
                    } else {
                        Fact::warn("CRS", "Not declared", Some("no GeoParquet metadata".into()))
                    });
                    if !g.geom_types.is_empty() {
                        f.push(Fact::new(
                            "Geometry",
                            g.geom_types.join(", "),
                            Some(format!("{} · column {}", g.encoding, g.name)),
                        ));
                    }
                }
                f.push(Fact::new(
                    "Rows",
                    fmt_int(pq.n_rows.max(0) as u64),
                    Some(format!("{} row group(s)", pq.n_row_groups)),
                ));
                f.push(Fact::new("Columns", pq.columns.len().to_string(), None));
            }
            Details::Xyz(x) => {
                f.push(Fact::new(
                    "Points",
                    fmt_int(x.n),
                    Some(if x.truncated {
                        "first part of the file".into()
                    } else {
                        "whole file".into()
                    }),
                ));
                match &x.grid {
                    Some(g) => f.push(Fact::accent(
                        "Structure",
                        "Regular grid",
                        Some(format!(
                            "{} × {} · step {} × {}",
                            g.nx,
                            g.ny,
                            fmt_coord(g.dx),
                            fmt_coord(g.dy)
                        )),
                    )),
                    None => f.push(Fact::new("Structure", "Scattered points", None)),
                }
                f.push(Fact::new(
                    "Z range",
                    format!("{} … {}", fmt_coord(x.zr[0]), fmt_coord(x.zr[1])),
                    None,
                ));
            }
            Details::Folder(fi) => {
                f.push(Fact::new("Files", fmt_int(fi.files), None));
                f.push(Fact::new("Folders", fmt_int(fi.dirs), None));
                if let Some(t) = fi.gdb_tables {
                    f.push(Fact::new(
                        "GDB tables",
                        fmt_int(t),
                        Some("content not read".into()),
                    ));
                }
            }
            _ => {}
        }
        let _ = it;
        f
    }

    fn tabs_for(&self, it: &Item, details: &Details) -> Vec<Tab> {
        let vis_prev = self
            .vis
            .as_ref()
            .map(|v| {
                v.loading || v.preview.is_some() || v.preview_note.is_some() || v.large.is_some()
            })
            .unwrap_or(false);
        let vis_loc = self
            .vis
            .as_ref()
            .map(|v| v.loading || v.world.is_some() || v.location_note.is_some())
            .unwrap_or(false);
        let mut t = Vec::new();
        let mut push = |c: bool, x: Tab| {
            if c {
                t.push(x)
            }
        };
        match details {
            Details::Project(_) if it.sub.is_some() => push(true, Tab::Info),
            Details::Project(p) => {
                push(true, Tab::Info);
                push(!p.layers.is_empty(), Tab::Layers);
            }
            Details::GeoJson(g) => {
                push(vis_prev, Tab::Preview);
                push(vis_loc, Tab::Location);
                push(true, Tab::Info);
                push(!g.fields.is_empty(), Tab::Fields);
                push(!g.fields.is_empty(), Tab::Attributes);
                push(!g.fields.is_empty(), Tab::Statistics);
            }
            Details::Shapefile(s) => {
                push(vis_prev, Tab::Preview);
                push(vis_loc, Tab::Location);
                push(true, Tab::Info);
                push(s.dbf.is_some(), Tab::Fields);
                push(s.dbf.is_some(), Tab::Attributes);
                push(s.dbf.is_some(), Tab::Statistics);
                push(s.crs.is_some(), Tab::Crs);
            }
            Details::Dbf(_) => {
                push(true, Tab::Info);
                push(true, Tab::Fields);
                push(true, Tab::Attributes);
                push(true, Tab::Statistics);
            }
            Details::GeoPackage(_) => {
                push(vis_prev, Tab::Preview);
                push(vis_loc, Tab::Location);
                push(true, Tab::Layers);
                push(true, Tab::Attributes);
                push(true, Tab::Statistics);
            }
            Details::Raster(r) => {
                push(vis_prev, Tab::Preview);
                push(vis_loc, Tab::Location);
                push(true, Tab::Info);
                push(
                    r.tiff.is_some()
                        || r.hfa.is_some()
                        || r.mosaic.is_some()
                        || !r.ascii_header.is_empty(),
                    Tab::Statistics,
                );
                push(r.crs.is_some(), Tab::Crs);
            }
            Details::Segy(_) => {
                push(true, Tab::Preview);
                push(true, Tab::Header);
                push(true, Tab::Info);
                push(true, Tab::Statistics);
            }
            Details::Lidar(_) => {
                push(vis_prev, Tab::Preview);
                push(vis_loc, Tab::Location);
                push(true, Tab::Info);
            }
            Details::Pdf(_) => {
                push(true, Tab::Preview);
                push(true, Tab::Info);
            }
            Details::Text(t) => {
                push(true, Tab::Preview);
                push(t.coords.is_some() && vis_loc, Tab::Location);
            }
            Details::Xyz(_) => {
                push(vis_prev, Tab::Preview);
                push(vis_loc, Tab::Location);
                push(true, Tab::Info);
                push(true, Tab::Statistics);
                push(true, Tab::Header);
            }
            Details::Parquet(pq) => {
                push(vis_prev, Tab::Preview);
                push(vis_loc, Tab::Location);
                push(true, Tab::Info);
                push(true, Tab::Fields);
                push(true, Tab::Attributes);
                push(true, Tab::Statistics);
                push(
                    pq.primary_geo()
                        .map(|g| g.crs_wkt_or_json.is_some())
                        .unwrap_or(false),
                    Tab::Crs,
                );
            }
            Details::Folder(_) | Details::None | Details::Error(_) | Details::Loading => {
                push(true, Tab::Info)
            }
        }
        if !it.sidecars.is_empty() {
            t.push(Tab::Files);
        }
        t
    }

    #[allow(clippy::too_many_arguments)]
    fn item_details(
        &mut self,
        ui: &mut Ui,
        it: &Item,
        ii: Option<usize>,
        details: &Details,
        actions: &mut Vec<Action>,
    ) {
        // Header
        ui.horizontal(|ui| {
            crate::icons::icon(ui, it.kind, 22.0);
            ui.add(Label::new(RichText::new(&it.name).heading()).wrap());
        });
        ui.label(RichText::new(it.type_label).weak());
        if let Some(v) = &it.via {
            ui.label(RichText::new(v).small().color(ui.visuals().hyperlink_color));
        }
        path_line(ui, &it.path);
        copy_buttons(ui, actions);
        if let Some(j) = self.mosaic_job.as_ref().filter(|j| j.src == it.path) {
            let n = j.rows.load(std::sync::atomic::Ordering::Relaxed);
            ui.horizontal(|ui| {
                ui.add(
                    egui::ProgressBar::new(n as f32 / j.total.max(1) as f32)
                        .desired_width(220.0)
                        .text(format!(
                            "Writing {}",
                            j.out.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                        )),
                );
                if ui.button("Cancel").clicked() {
                    actions.push(Action::CancelMosaicSave);
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            if self.qgis.is_some()
                && crate::launch::qgis_can_open(it)
                && (it.path.exists()
                    || crate::vfs::inside(&it.path)
                    || meta::mosaic::is_virtual(&it.path))
                && ui.button("🗺 Open in QGIS").clicked()
            {
                actions.push(match (&it.sub, it.kind) {
                    (Some(s), Kind::GeoPackage) => Action::OpenQgisLayer(
                        PathBuf::from(format!("{}|layername={s}", it.path.display())),
                        it.path.clone(),
                    ),
                    _ => Action::OpenInQgis(it.path.clone()),
                });
            }
            let browsable = it.is_dir || crate::vfs::is_browsable_zip(it);
            let default_label = if browsable {
                "📂 Open"
            } else if self.qgis.is_some() && crate::launch::qgis_can_open(it) {
                "↗ Default app"
            } else {
                "↗ Open"
            };
            if ui.button(default_label).clicked() {
                actions.push(match ii {
                    Some(i) if browsable => Action::Open(i),
                    Some(i)
                        if !(self.settings.open_gis_in_qgis && crate::launch::qgis_default(it)) =>
                    {
                        Action::Open(i)
                    }
                    _ => Action::OpenPath(it.path.clone()),
                });
            }
            if ui.button("Show in Explorer").clicked() {
                actions.push(Action::ShowInExplorer(it.path.clone()));
            }
            if matches!(details, Details::Raster(r) if r.mosaic.is_some())
                && ui
                    .button("💾 Save mosaic…")
                    .on_hover_text("As a GDAL VRT (points to the rasters) or as one GeoTIFF")
                    .clicked()
            {
                actions.push(Action::SaveMosaic(it.path.clone()));
            }
            let others: Vec<(crate::apps::ExtApp, bool)> = self
                .ext_apps
                .iter()
                .filter(|(a, _)| a.can_open(it))
                .map(|(a, l)| (*a, l.is_some()))
                .collect();
            if others.iter().any(|o| o.1) {
                ui.menu_button("Open with…", |ui| {
                    for (a, ok) in &others {
                        if ui.add_enabled(*ok, Button::new(a.name())).clicked() {
                            actions.push(Action::OpenWith(*a, it.path.clone()));
                            ui.close();
                        }
                    }
                });
            }
            let choices = export_choices(it, details);
            if !choices.is_empty()
                && ui
                    .button("⬇ Export table…")
                    .on_hover_text("Save the attribute table as CSV")
                    .clicked()
            {
                let layer = match (details, &self.gpkg_sel) {
                    (Details::GeoPackage(_), Some(sel)) => {
                        choices.iter().position(|c| &c.label == sel).unwrap_or(0)
                    }
                    _ => 0,
                };
                self.open_save_dlg(SaveKind::Table(choices), it, layer);
            }
            ui.label(
                RichText::new(if it.is_dir {
                    paths::fmt_time(it.modified)
                } else {
                    format!(
                        "{} · {}",
                        paths::human_size(it.size),
                        paths::fmt_time(it.modified)
                    )
                })
                .weak()
                .small(),
            );
        });

        match details {
            Details::Loading => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading…");
                });
                return;
            }
            Details::Error(e) => {
                ui.colored_label(Color32::from_rgb(200, 80, 60), format!("⚠ {e}"));
                return;
            }
            Details::None if it.sidecars.is_empty() => return,
            _ => {}
        }

        // Key facts
        let facts = self.key_facts(it, details);
        if !facts.is_empty() {
            ui.add_space(4.0);
            // Manual flow layout: cards never wrap their text, they move to a new row.
            let avail = ui.available_width();
            let widths: Vec<f32> = facts.iter().map(|f| fact_width(ui, f)).collect();
            let gap = 6.0;
            let mut start = 0;
            while start < facts.len() {
                let mut end = start;
                let mut used = 0.0;
                while end < facts.len() && (end == start || used + gap + widths[end] <= avail) {
                    used += widths[end] + if end > start { gap } else { 0.0 };
                    end += 1;
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for f in &facts[start..end] {
                        fact_card(ui, f);
                    }
                });
                ui.add_space(2.0);
                start = end;
            }
        }

        // Tabs
        let tabs = self.tabs_for(it, details);
        let cur = if tabs.contains(&self.tab) {
            self.tab
        } else {
            tabs.first().copied().unwrap_or(Tab::Info)
        };
        ui.add_space(6.0);
        if tabs.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for t in &tabs {
                    if tab_button(ui, t.label(), *t == cur) {
                        self.tab = *t;
                    }
                }
            });
        }
        ui.separator();

        ScrollArea::vertical()
            .id_salt("details_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| match cur {
                Tab::Preview => self.tab_preview(ui, details),
                Tab::Location => self.tab_location(ui),
                Tab::Info => self.tab_info(ui, details, actions),
                Tab::Fields => {
                    if let Some(d) = dbf_of(details) {
                        fields_table(ui, d);
                    }
                    if let Details::GeoJson(g) = details {
                        Grid::new("gj_fields")
                            .num_columns(2)
                            .striped(true)
                            .show(ui, |ui| {
                                ui.label(RichText::new("Property").strong());
                                ui.label(RichText::new("Type (inferred)").strong());
                                ui.end_row();
                                for (n, t) in &g.fields {
                                    ui.label(RichText::new(n).monospace());
                                    ui.label(RichText::new(*t).small());
                                    ui.end_row();
                                }
                            });
                    }
                    if let Details::Parquet(pq) = details {
                        ui.label(
                            RichText::new(
                                "Min / max and nulls from the file's column statistics (no scan)",
                            )
                            .weak()
                            .small(),
                        );
                        Grid::new("pq_cols")
                            .num_columns(5)
                            .striped(true)
                            .show(ui, |ui| {
                                for h in ["Column", "Type", "Nulls", "Min", "Max"] {
                                    ui.label(RichText::new(h).strong());
                                }
                                ui.end_row();
                                for c in &pq.columns {
                                    ui.label(RichText::new(&c.name).monospace());
                                    let t = if c.ltype.is_empty() {
                                        c.ptype.clone()
                                    } else {
                                        format!("{} ({})", c.ptype, c.ltype)
                                    };
                                    ui.label(RichText::new(t).small());
                                    ui.label(c.nulls.map(fmt_int).unwrap_or_else(|| "?".into()));
                                    ui.label(
                                        RichText::new(c.min.clone().unwrap_or_default()).weak(),
                                    );
                                    ui.label(
                                        RichText::new(c.max.clone().unwrap_or_default()).weak(),
                                    );
                                    ui.end_row();
                                }
                            });
                    }
                }
                Tab::Attributes => match details {
                    Details::GeoPackage(_) => self.gpkg_rows(ui),
                    Details::GeoJson(g) => {
                        let n = g.rows.len().min(meta::geojson::PREVIEW_ROWS);
                        ui.label(
                            RichText::new(format!(
                                "First {} of {} features",
                                n,
                                fmt_int(g.n_features as u64)
                            ))
                            .weak()
                            .small(),
                        );
                        grid_table(ui, "gj_rows", &g.field_names(), &g.rows[..n], 2000.0);
                    }
                    Details::Parquet(pq) => {
                        ui.label(
                            RichText::new(format!(
                                "First {} of {} rows",
                                pq.rows.len(),
                                fmt_int(pq.n_rows.max(0) as u64)
                            ))
                            .weak()
                            .small(),
                        );
                        grid_table(ui, "pq_rows", &pq.headers, &pq.rows, 2000.0);
                    }
                    _ => {
                        if let Some(d) = dbf_of(details) {
                            ui.label(
                                RichText::new(format!(
                                    "First {} of {} records",
                                    d.rows.len(),
                                    fmt_int(d.n_records as u64)
                                ))
                                .weak()
                                .small(),
                            );
                            let headers: Vec<String> =
                                d.fields.iter().map(|f| f.name.clone()).collect();
                            grid_table(ui, "dbf_rows", &headers, &d.rows, 600.0);
                        }
                    }
                },
                Tab::Layers => {
                    if let Details::GeoPackage(g) = details {
                        self.tab_layers(ui, g);
                    }
                    if let Details::Project(p) = details {
                        Grid::new("proj_layers")
                            .num_columns(3)
                            .striped(true)
                            .show(ui, |ui| {
                                for h in ["Layer", "Type", "Source"] {
                                    ui.label(RichText::new(h).strong());
                                }
                                ui.end_row();
                                for (k, l) in p.layers.iter().enumerate() {
                                    let name = match &l.group {
                                        Some(g) => format!("{g} › {}", l.name),
                                        None => l.name.clone(),
                                    };
                                    let r = ui
                                        .add(Label::new(RichText::new(name)).sense(Sense::click()));
                                    if let (true, Some(i)) = (r.clicked(), ii) {
                                        actions.push(Action::SelectSub(i, k));
                                    }
                                    ui.label(RichText::new(&l.kind).small());
                                    let src = match &l.file {
                                        Some(f) if l.exists => paths::display(f),
                                        Some(f) => format!("⚠ missing: {}", paths::display(f)),
                                        None => l.source.chars().take(80).collect(),
                                    };
                                    ui.add(
                                        Label::new(RichText::new(src).small().weak()).truncate(),
                                    );
                                    ui.end_row();
                                }
                            });
                    }
                }
                Tab::Statistics => self.tab_stats(ui, details),
                Tab::Header => {
                    if let Details::Xyz(x) = details {
                        mono_block(ui, "xyz_text", &x.text.text, 2000.0);
                    }
                    if let Details::Segy(s) = details {
                        if ui.small_button("Copy header").clicked() {
                            actions.push(Action::CopyText(
                                s.text_header.clone(),
                                "textual header".into(),
                            ));
                        }
                        mono_block(ui, "segy_txt", &s.text_header, 2000.0);
                    }
                }
                Tab::Crs => {
                    if let Details::Parquet(pq) = details {
                        if let Some(g) = pq.primary_geo() {
                            Grid::new("pq_crs")
                                .num_columns(2)
                                .striped(true)
                                .show(ui, |ui| {
                                    kv(ui, "CRS", g.crs_name.clone().unwrap_or_default());
                                    if let Some(e) = g.epsg {
                                        kv(ui, "EPSG", e.to_string());
                                    }
                                });
                            if let Some(j) = &g.crs_wkt_or_json {
                                if ui.small_button("Copy").clicked() {
                                    actions
                                        .push(Action::CopyText(j.clone(), "CRS definition".into()));
                                }
                                mono_block(ui, "pq_crs_json", j, 2000.0);
                            }
                        }
                    }
                    let c = match details {
                        Details::Shapefile(s) => s.crs.as_ref(),
                        Details::Raster(r) => r.crs.as_ref(),
                        _ => None,
                    };
                    if let Some(c) = c {
                        Grid::new("crs_grid")
                            .num_columns(2)
                            .striped(true)
                            .show(ui, |ui| crs_rows(ui, Some(c)));
                        if ui.small_button("Copy WKT").clicked() {
                            actions.push(Action::CopyText(c.wkt.clone(), "WKT".into()));
                        }
                        mono_block(ui, "wkt", &pretty_wkt(&c.wkt), 2000.0);
                    }
                }
                Tab::Files => {
                    if let Some(i) = ii {
                        if ui.small_button("Copy all paths").clicked() {
                            actions.push(Action::CopyDatasetFiles(i));
                        }
                    }
                    Grid::new("sidecars")
                        .num_columns(3)
                        .striped(true)
                        .show(ui, |ui| {
                            ui.label(RichText::new(&it.name).strong());
                            ui.label(RichText::new("Main file").weak());
                            ui.label(
                                RichText::new(paths::human_size(
                                    it.size - it.sidecars.iter().map(|s| s.size).sum::<u64>(),
                                ))
                                .weak(),
                            );
                            ui.end_row();
                            for (si, s) in it.sidecars.iter().enumerate() {
                                let r = ui
                                    .add(Label::new(&s.name).sense(Sense::click()))
                                    .on_hover_text("Click to show this file");
                                if r.clicked() {
                                    if let Some(i) = ii {
                                        actions.push(Action::SelectSidecar(i, si));
                                    }
                                }
                                ui.label(RichText::new(scan::sidecar_label(&s.name)).weak());
                                ui.label(RichText::new(paths::human_size(s.size)).weak());
                                ui.end_row();
                            }
                        });
                }
            });
    }

    fn tab_preview(&mut self, ui: &mut Ui, details: &Details) {
        if let Details::Text(t) = details {
            let has_map = t.coords.is_some() && self.vis.is_some();
            if t.delim.is_some() {
                ui.horizontal(|ui| {
                    if has_map {
                        ui.selectable_value(&mut self.text_map, true, "Map");
                    }
                    let mut mode = if has_map && self.text_map {
                        0
                    } else if self.text_as_table {
                        2
                    } else {
                        1
                    };
                    let before = mode;
                    ui.selectable_value(&mut mode, 1, "Text");
                    ui.selectable_value(&mut mode, 2, "Table");
                    if mode != before {
                        self.text_map = false;
                        self.text_as_table = mode == 2;
                    }
                });
            }
            if !(has_map && self.text_map) {
                self.text_table_or_text(ui, t);
                return;
            }
        }
        if self.preview_big {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("The preview is shown in its own window").weak());
                ui.add_space(6.0);
                if ui.button("Show it here again").clicked() {
                    self.preview_big = false;
                }
            });
            return;
        }
        self.tab_preview_visual(ui, false);
    }

    /// Large preview in a window of its own (a separate OS window where the platform
    /// allows it, otherwise a window inside Cartella). It follows the selection.
    fn preview_window(&mut self, ctx: &Context) {
        if !self.preview_big {
            return;
        }
        let name = self
            .det_item
            .as_ref()
            .map(|i| match &i.sub {
                Some(s) => format!("{} › {s}", i.name),
                None => i.name.clone(),
            })
            .unwrap_or_default();
        let title = if name.is_empty() {
            "Cartella · Preview".to_string()
        } else {
            format!("{name} · Cartella")
        };
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("cartella_preview_window"),
            egui::ViewportBuilder::default()
                .with_title(title)
                .with_inner_size([1100.0, 780.0])
                .with_min_inner_size([480.0, 360.0]),
            |ctx, _class| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&name).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .button("Back to the panel")
                                .on_hover_text("Close this window (Esc)")
                                .clicked()
                            {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    if self.vis.is_some() {
                        self.tab_preview_visual(ui, true);
                    } else {
                        ui.add_space(40.0);
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new("No preview for the selected item").weak());
                        });
                    }
                });
                if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                    close = true;
                }
            },
        );
        if close {
            self.preview_big = false;
        }
    }

    fn text_table_or_text(&mut self, ui: &mut Ui, t: &meta::text::TextInfo) {
        {
            match (&t.table, self.text_as_table) {
                (Some(rows), true) if !rows.is_empty() => {
                    let header = rows[0].clone();
                    grid_table(ui, "text_table", &header, &rows[1..], 2000.0);
                }
                _ => mono_block(ui, "text_prev", &t.text, 2000.0),
            }
        }
    }

    fn tab_preview_visual(&mut self, ui: &mut Ui, big: bool) {
        let Some(vs) = &self.vis else { return };
        if vs.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Rendering preview…").weak());
            });
            return;
        }
        if vs.preview.is_none() {
            if let Some(l) = vs.large.clone() {
                self.large_raster_card(ui, &l);
            }
        }
        let Some(vs) = &self.vis else { return };
        let mut show_alt = self.show_alt;
        let has_alt = vs.preview_alt.is_some() && vs.alt_labels.is_some();
        let mut ramp = self.settings.ramp;
        if has_alt || vs.uses_ramp {
            ui.horizontal(|ui| {
                if let (true, Some((a, b))) = (has_alt, &vs.alt_labels) {
                    ui.selectable_value(&mut show_alt, false, a.as_str());
                    ui.selectable_value(&mut show_alt, true, b.as_str());
                }
                if vs.uses_ramp {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ramp_combo(ui, &mut ramp);
                    });
                }
            });
        }
        let use_alt = show_alt && vs.preview_alt.is_some();
        let (alt_note, legend, preview_note) = (
            vs.alt_note.clone(),
            vs.legend.clone(),
            vs.preview_note.clone(),
        );
        if show_alt != self.show_alt {
            if let Some(v) = self.vis.as_mut() {
                v.zoom = 1.0;
                v.center = egui::vec2(0.5, 0.5);
                v.history.clear();
            }
        }
        if ramp != self.settings.ramp {
            self.settings.ramp = ramp;
            crate::render::set_ramp(ramp);
            self.hover_cache.clear();
            // details are borrowed out of `self` while the panel is drawn: re-render next frame
            self.rerender_pending = true;
            self.ctx.request_repaint();
        }
        // in its own window the preview takes the height left for it (notes below)
        let max_h = if big {
            (ui.available_height() - 56.0).max(200.0)
        } else {
            520.0
        };
        self.preview_viewer(ui, use_alt, max_h, big);
        self.picked_panel(ui);
        let vs = VisPreviewNotes {
            alt_note,
            legend,
            preview_note,
        };
        if use_alt {
            if let Some(n) = &vs.alt_note {
                ui.label(RichText::new(n).weak().small());
            }
        }
        if !vs.legend.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for (name, c) in &vs.legend {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), Sense::hover());
                    ui.painter()
                        .rect_filled(r, 2.0, Color32::from_rgb(c[0], c[1], c[2]));
                    ui.label(RichText::new(name).small());
                }
            });
        }
        if !use_alt {
            if let Some(n) = &vs.preview_note {
                ui.label(RichText::new(n).weak().small());
            }
        }
        self.show_alt = show_alt;
    }

    /// Preview image with zoom (wheel, +/−, double-click to fit) and pan (drag).
    /// Vector previews are re-rendered sharply at the current zoom.
    fn preview_viewer(&mut self, ui: &mut Ui, use_alt: bool, max_h: f32, big: bool) {
        let now = ui.input(|i| i.time);
        let (tx, gen, ctx) = (self.det_tx.clone(), self.det_gen, self.ctx.clone());
        let show_hover = self
            .hover_pick
            .as_ref()
            .filter(|h| h.alt == use_alt)
            .map(|h| self.pick_rows(h).0)
            .zip(self.hover_pick.as_ref().map(|h| h.title.clone()));
        let pinned = self
            .picked
            .as_ref()
            .filter(|p| p.alt == use_alt)
            .map(|p| (p.title.clone(), self.pick_rows(p)));
        let Some(vs) = self.vis.as_mut() else { return };
        let tex = if use_alt {
            vs.preview_alt.clone()
        } else {
            vs.preview.clone()
        };
        let Some(tex) = tex else { return };
        if vs.zoom < 1.0 {
            vs.zoom = 1.0;
            vs.center = egui::vec2(0.5, 0.5);
        }
        let scene = if use_alt {
            vs.scene_alt.clone()
        } else {
            vs.scene.clone()
        };
        let vector = scene.is_some();
        let mosaic = if use_alt { None } else { vs.mosaic.clone() };
        // vector data and mosaics are drawn again, sharp, when zoomed
        let sharp = vector || mosaic.is_some();
        let max_zoom = match &mosaic {
            Some(m) => m.max_zoom().max(16.0),
            None if vector => 256.0,
            None => 16.0,
        };
        let mut changed = false;
        let mut went_back = false;
        let mut click: Option<(egui::Vec2, f32)> = None;
        let mut hover: Option<(egui::Vec2, f32, egui::Pos2)> = None;
        let mut pin_close = false;
        let mut pin_copy: Option<String> = None;
        let mut pop_out = false;
        let picked_mark = self
            .picked
            .as_ref()
            .filter(|p| p.alt == use_alt)
            .map(|p| p.uv);
        let picked_feat = self
            .picked
            .as_ref()
            .filter(|p| p.alt == use_alt)
            .and_then(|p| p.feature);
        let before = (vs.zoom, vs.center);
        egui::Frame::canvas(ui.style())
            .inner_margin(4.0)
            .show(ui, |ui| {
                let sz = tex.size_vec2();
                let mut w = ui.available_width();
                let mut h = w * sz.y / sz.x;
                if h > max_h {
                    h = max_h;
                    w = h * sz.x / sz.y;
                }
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(w, h), Sense::click_and_drag());
                let zoom_at = |vs: &mut VisState, p: egui::Pos2, f: f32| {
                    let nz = (vs.zoom * f).clamp(1.0, max_zoom);
                    let rel = egui::vec2(
                        (p.x - rect.center().x) / rect.width(),
                        (p.y - rect.center().y) / rect.height(),
                    );
                    let under = vs.center + rel / vs.zoom;
                    vs.center = under - rel / nz;
                    vs.zoom = nz;
                };
                if resp.hovered() {
                    let dy = ui.input(|i| i.smooth_scroll_delta.y);
                    if dy != 0.0 {
                        if let Some(p) = resp.hover_pos() {
                            zoom_at(vs, p, (dy / 250.0).exp());
                            changed = true;
                        }
                        ui.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
                    }
                }
                if resp.dragged() {
                    let d = resp.drag_delta();
                    vs.center -= egui::vec2(d.x / rect.width(), d.y / rect.height()) / vs.zoom;
                    changed = true;
                }
                if let (true, false, Some(p)) = (resp.hovered(), resp.dragged(), resp.hover_pos()) {
                    let rel = egui::vec2(
                        (p.x - rect.center().x) / rect.width(),
                        (p.y - rect.center().y) / rect.height(),
                    );
                    hover = Some((vs.center + rel / vs.zoom, 7.0 / (rect.width() * vs.zoom), p));
                }
                if resp.clicked() {
                    if let Some(p) = resp.interact_pointer_pos() {
                        let rel = egui::vec2(
                            (p.x - rect.center().x) / rect.width(),
                            (p.y - rect.center().y) / rect.height(),
                        );
                        // tolerance (7 screen px) as a fraction of the image width
                        click = Some((vs.center + rel / vs.zoom, 7.0 / (rect.width() * vs.zoom)));
                    }
                }
                if resp.double_clicked() {
                    vs.zoom = 1.0;
                    vs.center = egui::vec2(0.5, 0.5);
                    changed = true;
                }
                let half = 0.5 / vs.zoom;
                vs.center.x = vs.center.x.clamp(half, 1.0 - half);
                vs.center.y = vs.center.y.clamp(half, 1.0 - half);
                let uv = egui::Rect::from_min_max(
                    egui::pos2(vs.center.x - half, vs.center.y - half),
                    egui::pos2(vs.center.x + half, vs.center.y + half),
                );
                let painter = ui.painter_at(rect);
                painter.image(tex.id(), rect, uv, Color32::WHITE);
                if sharp && vs.zoom > 1.01 {
                    if let Some((ht, hz, hc, ha)) = &vs.hires {
                        if (*hz - vs.zoom).abs() < 1e-4
                            && (*hc - vs.center).length() < 1e-6
                            && *ha == use_alt
                        {
                            // cover the blurry base image with the sharp re-render
                            painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
                            painter.image(
                                ht.id(),
                                rect,
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                Color32::WHITE,
                            );
                        }
                    }
                }
                if let (Some((li, fid)), Some(sc)) = (picked_feat, scene.as_ref()) {
                    if let Some((g, _)) = sc.layers.get(li) {
                        let v = sc.view;
                        let (cw, ch) = (sc.w as f64, sc.h as f64);
                        let to_s = |q: &(f64, f64)| {
                            let (x, y) = v.px(q.0, q.1);
                            rect.center()
                                + egui::vec2(
                                    ((x / cw) as f32 - vs.center.x) * vs.zoom * rect.width(),
                                    ((y / ch) as f32 - vs.center.y) * vs.zoom * rect.height(),
                                )
                        };
                        let hl = Color32::from_rgb(230, 50, 40);
                        let mut budget = 200_000usize;
                        for (i, rings) in g.polys.iter().enumerate() {
                            if g.fid_polys.get(i) != Some(&fid) {
                                continue;
                            }
                            for r in rings {
                                if budget < r.len() {
                                    break;
                                }
                                budget -= r.len();
                                let pts: Vec<egui::Pos2> = r.iter().map(to_s).collect();
                                painter.add(egui::Shape::closed_line(
                                    pts,
                                    egui::Stroke::new(2.4f32, hl),
                                ));
                            }
                        }
                        for (i, l) in g.lines.iter().enumerate() {
                            if g.fid_lines.get(i) != Some(&fid) || budget < l.len() {
                                continue;
                            }
                            budget -= l.len();
                            let pts: Vec<egui::Pos2> = l.iter().map(to_s).collect();
                            painter.add(egui::Shape::line(pts, egui::Stroke::new(3.0f32, hl)));
                        }
                        for (i, q) in g.points.iter().enumerate() {
                            if g.fid_pts.get(i) == Some(&fid) {
                                painter.circle_stroke(to_s(q), 7.0, egui::Stroke::new(2.4f32, hl));
                            }
                        }
                    }
                }
                // hover tooltip
                if let (Some(_), Some((rows, title))) = (hover, &show_hover) {
                    if !rows.is_empty() {
                        egui::Tooltip::always_open(
                            ui.ctx().clone(),
                            ui.layer_id(),
                            egui::Id::new("pick_hover"),
                            egui::PopupAnchor::Pointer,
                        )
                        .gap(14.0)
                        .show(|ui| {
                            ui.label(RichText::new(title).strong().small());
                            pick_grid(ui, "hover_grid", rows, 14);
                        });
                    }
                }
                if let Some(m) = picked_mark {
                    let sp = rect.center()
                        + egui::vec2(
                            (m.x - vs.center.x) * vs.zoom * rect.width(),
                            (m.y - vs.center.y) * vs.zoom * rect.height(),
                        );
                    if let (true, Some((title, (rows, loading, err)))) =
                        (rect.contains(sp), &pinned)
                    {
                        // pinned popup next to the marker
                        let pos = egui::pos2(
                            (sp.x + 12.0).min(rect.right() - 60.0),
                            (sp.y + 12.0).min(rect.bottom() - 30.0),
                        );
                        egui::Area::new(egui::Id::new("pick_pinned"))
                            .order(egui::Order::Foreground)
                            .fixed_pos(pos)
                            .show(ui.ctx(), |ui| {
                                egui::Frame::popup(ui.style()).show(ui, |ui| {
                                    ui.set_max_width(300.0);
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(title).strong().small());
                                        if *loading {
                                            ui.spinner();
                                        }
                                        if ui.small_button("Copy").clicked() {
                                            pin_copy = Some(
                                                rows.iter()
                                                    .map(|(k, v)| format!("{k}\t{v}"))
                                                    .collect::<Vec<_>>()
                                                    .join("\n"),
                                            );
                                        }
                                        if ui.small_button("×").clicked() {
                                            pin_close = true;
                                        }
                                    });
                                    if let Some(e) = err {
                                        ui.colored_label(ui.visuals().warn_fg_color, e);
                                    }
                                    egui::ScrollArea::vertical()
                                        .id_salt("pin_scroll")
                                        .max_height(240.0)
                                        .show(ui, |ui| pick_grid(ui, "pin_grid", rows, 200));
                                });
                            });
                    }
                    if rect.contains(sp) {
                        painter.circle_stroke(sp, 6.0, egui::Stroke::new(3.0f32, Color32::WHITE));
                        painter.circle_stroke(
                            sp,
                            6.0,
                            egui::Stroke::new(1.6f32, Color32::from_rgb(220, 40, 40)),
                        );
                    }
                }
                // zoom level
                if vs.zoom > 1.01 {
                    let t = format!("{:.0}%", vs.zoom * 100.0);
                    let g = painter.layout_no_wrap(
                        t,
                        egui::FontId::proportional(11.0),
                        ui.visuals().text_color(),
                    );
                    let r = egui::Rect::from_min_size(
                        rect.left_top() + egui::vec2(6.0, 6.0),
                        g.size() + egui::vec2(8.0, 4.0),
                    );
                    painter.rect_filled(r, 4.0, ui.visuals().window_fill.gamma_multiply(0.9));
                    painter.galley(r.min + egui::vec2(4.0, 2.0), g, ui.visuals().text_color());
                }
                // buttons
                let bh = 22.0;
                let mut x = rect.right() - 6.0;
                let y = rect.top() + 6.0;
                let full = vs.zoom <= 1.0001;
                let can_back = !vs.history.is_empty();
                if !big {
                    let bw = 58.0;
                    x -= bw;
                    let r = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(bw, bh));
                    let b = ui
                        .put(r, |ui: &mut Ui| ui.add(Button::new(RichText::new("Enlarge").small())))
                        .on_hover_text("Show the preview large, in a window of its own");
                    if b.clicked() {
                        pop_out = true;
                    }
                    x -= 8.0;
                }
                for label in ["Full extent", "Back", "−", "+"] {
                    let bw = match label {
                        "Full extent" => 74.0,
                        "Back" => 44.0,
                        _ => 24.0,
                    };
                    x -= bw;
                    let r = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(bw, bh));
                    let (tip, enabled) = match label {
                        "+" => ("Zoom in (mouse wheel)", vs.zoom < max_zoom),
                        "−" => ("Zoom out (mouse wheel)", !full),
                        "Back" => ("Previous view", can_back),
                        _ => ("Zoom to full extent (double-click)", !full),
                    };
                    let b = ui
                        .put(r, |ui: &mut Ui| {
                            ui.add_enabled(enabled, Button::new(RichText::new(label).small()))
                        })
                        .on_hover_text(tip);
                    if b.clicked() {
                        match label {
                            "+" => zoom_at(vs, rect.center(), 1.6),
                            "−" => zoom_at(vs, rect.center(), 1.0 / 1.6),
                            "Back" => {
                                if let Some((z, c)) = vs.history.pop() {
                                    vs.zoom = z;
                                    vs.center = c;
                                    went_back = true;
                                }
                            }
                            _ => {
                                vs.zoom = 1.0;
                                vs.center = egui::vec2(0.5, 0.5);
                            }
                        }
                        changed = true;
                    }
                    x -= 4.0;
                }
            });
        let pick_data = click.map(|(uv, tol)| {
            (
                uv,
                tol,
                if use_alt {
                    vs.scene_alt.clone()
                } else {
                    vs.scene.clone()
                },
                vs.pick_grid(use_alt),
            )
        });
        if changed && !went_back && (vs.zoom, vs.center) != before {
            // a new gesture (after a pause) records the view it started from
            let pause = now - vs.last_change > 0.5;
            if pause && vs.history.last() != Some(&before) {
                vs.history.push(before);
                if vs.history.len() > 50 {
                    vs.history.remove(0);
                }
            }
        }
        if changed {
            vs.last_change = now;
            ctx.request_repaint_after(std::time::Duration::from_millis(260));
        }
        // Sharp re-render of vector data / mosaics once the user stops zooming / panning
        if sharp && vs.zoom > 1.01 && now - vs.last_change > 0.22 {
            let key = (vs.zoom, vs.center, use_alt);
            let have = vs
                .hires
                .as_ref()
                .map(|h| h.1 == key.0 && h.2 == key.1 && h.3 == key.2)
                .unwrap_or(false);
            if !have && vs.hires_req != Some(key) {
                vs.hires_req = Some(key);
                let (z, c, alt) = key;
                let mosaic = mosaic.clone();
                std::thread::spawn(move || {
                    let half = 0.5 / z as f64;
                    let (u0, v0) = (c.x as f64 - half, c.y as f64 - half);
                    let (img, grid) = match (mosaic, scene) {
                        (Some(m), _) => {
                            let (img, g) = m.render(z as f64, u0, v0);
                            (img, Some(std::sync::Arc::new(g)))
                        }
                        (None, Some(sc)) => (sc.render(z as f64, u0, v0), None),
                        (None, None) => return,
                    };
                    let _ = tx.send(DetMsg::Hires(gen, z, c, alt, img, grid));
                    ctx.request_repaint();
                });
            }
        }
        if let Some((uv, tol, scene, grid)) = pick_data {
            self.start_pick(uv, tol, scene, grid, use_alt);
        }
        if pin_close {
            self.picked = None;
        }
        if pop_out {
            self.preview_big = true;
        }
        if let Some(t) = pin_copy {
            self.ctx.copy_text(t);
        }
        // hover identify: grids at once, vector data once the pointer rests
        match hover {
            Some((uv, tol, pos)) => {
                let (scene, grid) = match self.vis.as_ref() {
                    Some(v) => (
                        if use_alt { v.scene_alt.clone() } else { v.scene.clone() },
                        v.pick_grid(use_alt),
                    ),
                    None => (None, None),
                };
                let moved = pos.distance(self.hover_rest.0) > 1.5;
                if moved {
                    self.hover_rest = (pos, now);
                }
                if scene.is_none() {
                    if moved || self.hover_pick.is_none() {
                        self.hover_pick =
                            Self::identify(uv, tol, None, grid.as_deref(), use_alt).map(|r| r.0);
                    }
                } else if moved {
                    self.hover_pick = None;
                    self.ctx
                        .request_repaint_after(std::time::Duration::from_millis(160));
                } else if self.hover_pick.is_none() && now - self.hover_rest.1 > 0.15 {
                    if let Some((p, job)) = Self::identify(uv, tol, scene.as_deref(), None, use_alt)
                    {
                        if let Some(k) = p.attr_key.clone() {
                            self.fetch_attrs(&k, job);
                        }
                        self.hover_pick = Some(p);
                    } else {
                        // nothing under the pointer: remember with an empty pick
                        self.hover_pick = Some(Picked {
                            title: String::new(),
                            rows: Vec::new(),
                            attr_key: None,
                            uv,
                            alt: use_alt,
                            feature: None,
                        });
                    }
                } else if self.hover_pick.is_none() {
                    self.ctx
                        .request_repaint_after(std::time::Duration::from_millis(60));
                }
            }
            None => self.hover_pick = None,
        }
    }

    fn save_histogram(
        &mut self,
        s: &meta::stats::NumStats,
        subtitle: &str,
        xlabel: &str,
        tag: &str,
    ) {
        let Some(path) = self.details_for.clone() else {
            return;
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut sub = subtitle.to_string();
        if s.sampled {
            sub.push_str(" · histogram from a random sample");
        }
        let svg = crate::figure::histogram_svg(&name, &sub, xlabel, s);
        let stem = path
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tag: String = tag
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        self.save_dlg = Some(SaveDlg {
            kind: SaveKind::Figure { svg },
            dir,
            name: format!("{stem}_histogram_{tag}.png"),
            layer: 0,
            delim: 0,
            bom: false,
            xy: true,
            png: true,
            confirm: false,
            error: None,
        });
    }

    fn open_save_dlg(&mut self, kind: SaveKind, it: &Item, layer: usize) {
        let dir = it.path.parent().map(Path::to_path_buf).unwrap_or_default();
        let name = match &kind {
            SaveKind::Table(c) => c
                .get(layer)
                .map(|c| c.default_name.clone())
                .unwrap_or_default(),
            SaveKind::Figure { .. } | SaveKind::Find(_) | SaveKind::Mosaic(..) => String::new(),
        };
        self.save_dlg = Some(SaveDlg {
            kind,
            dir,
            name,
            layer,
            delim: 0,
            bom: cfg!(windows),
            xy: true,
            png: true,
            confirm: false,
            error: None,
        });
    }

    fn save_window(&mut self, ctx: &Context) {
        let Some(mut d) = self.save_dlg.take() else {
            return;
        };
        let mut open = true;
        let mut go = false;
        let mut cancel = false;
        let title = match &d.kind {
            SaveKind::Table(_) => "Export table as CSV",
            SaveKind::Figure { .. } => "Save histogram figure",
            SaveKind::Find(_) => "Export search results as CSV",
            SaveKind::Mosaic(..) => "Save mosaic",
        };
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                Grid::new("save_grid")
                    .num_columns(2)
                    .spacing([10.0, 8.0])
                    .show(ui, |ui| {
                        if let SaveKind::Table(ch) = &d.kind {
                            if ch.len() > 1 {
                                ui.label("Layer");
                                let before = d.layer;
                                egui::ComboBox::from_id_salt("save_layer")
                                    .selected_text(&ch[d.layer.min(ch.len() - 1)].label)
                                    .width(360.0)
                                    .show_ui(ui, |ui| {
                                        for (i, c) in ch.iter().enumerate() {
                                            ui.selectable_value(&mut d.layer, i, &c.label);
                                        }
                                    });
                                if d.layer != before {
                                    d.name = ch[d.layer].default_name.clone();
                                    d.confirm = false;
                                }
                                ui.end_row();
                            }
                        }
                        ui.label("Folder");
                        let mut dir = d.dir.to_string_lossy().into_owned();
                        if ui
                            .add(egui::TextEdit::singleline(&mut dir).desired_width(380.0))
                            .changed()
                        {
                            d.dir = PathBuf::from(dir.trim());
                            d.confirm = false;
                        }
                        ui.end_row();
                        ui.label("File name");
                        if ui
                            .add(egui::TextEdit::singleline(&mut d.name).desired_width(380.0))
                            .changed()
                        {
                            d.confirm = false;
                        }
                        ui.end_row();
                        match &d.kind {
                            SaveKind::Table(ch) => {
                                ui.label("Separator");
                                egui::ComboBox::from_id_salt("save_delim")
                                    .selected_text(DELIMS[d.delim].1)
                                    .width(380.0)
                                    .show_ui(ui, |ui| {
                                        for (i, (_, l)) in DELIMS.iter().enumerate() {
                                            ui.selectable_value(&mut d.delim, i, *l);
                                        }
                                    });
                                ui.end_row();
                                ui.label("");
                                ui.checkbox(
                                    &mut d.bom,
                                    "UTF-8 with BOM (accents shown correctly in Excel)",
                                );
                                ui.end_row();
                                if ch.get(d.layer).map(|c| c.xy_ok).unwrap_or(false) {
                                    ui.label("");
                                    ui.checkbox(
                                        &mut d.xy,
                                        "Add X and Y columns (point coordinates)",
                                    );
                                    ui.end_row();
                                }
                            }
                            SaveKind::Find(rows) => {
                                ui.label("Rows");
                                ui.label(fmt_int(rows.len() as u64));
                                ui.end_row();
                                ui.label("Separator");
                                egui::ComboBox::from_id_salt("save_delim_find")
                                    .selected_text(DELIMS[d.delim].1)
                                    .width(380.0)
                                    .show_ui(ui, |ui| {
                                        for (i, (_, l)) in DELIMS.iter().enumerate() {
                                            ui.selectable_value(&mut d.delim, i, *l);
                                        }
                                    });
                                ui.end_row();
                                ui.label("");
                                ui.checkbox(
                                    &mut d.bom,
                                    "UTF-8 with BOM (accents shown correctly in Excel)",
                                );
                                ui.end_row();
                            }
                            SaveKind::Mosaic(m, _) => {
                                ui.label("Format");
                                ui.vertical(|ui| {
                                    let before = d.png;
                                    ui.radio_value(
                                        &mut d.png,
                                        true,
                                        "GDAL VRT: a small text file that points to the rasters (no pixels copied)",
                                    );
                                    ui.radio_value(
                                        &mut d.png,
                                        false,
                                        format!(
                                            "GeoTIFF: one file, Float32, tiled, Deflate, with overviews (about {} uncompressed)",
                                            paths::human_size(m.width as u64 * m.height as u64 * 4)
                                        ),
                                    );
                                    if d.png != before {
                                        let stem = Path::new(&d.name)
                                            .file_stem()
                                            .map(|s| s.to_string_lossy().into_owned())
                                            .unwrap_or_default();
                                        d.name =
                                            format!("{stem}.{}", if d.png { "vrt" } else { "tif" });
                                        d.confirm = false;
                                    }
                                });
                                ui.end_row();
                                ui.label("");
                                ui.label(
                                    RichText::new(if d.png {
                                        "Paths of rasters in the same folder (or below) are written relative to the VRT. QGIS and GDAL open it like a single raster."
                                    } else {
                                        "The pixels are resampled on the mosaic grid now, as shown in the preview."
                                    })
                                    .weak()
                                    .small(),
                                );
                                ui.end_row();
                            }
                            SaveKind::Figure { .. } => {
                                ui.label("Format");
                                ui.horizontal(|ui| {
                                    let before = d.png;
                                    ui.selectable_value(&mut d.png, true, "PNG (1800 × 1120 px)");
                                    ui.selectable_value(&mut d.png, false, "SVG (vector)");
                                    if d.png != before {
                                        let stem = Path::new(&d.name)
                                            .file_stem()
                                            .map(|s| s.to_string_lossy().into_owned())
                                            .unwrap_or_default();
                                        d.name =
                                            format!("{stem}.{}", if d.png { "png" } else { "svg" });
                                        d.confirm = false;
                                    }
                                });
                                ui.end_row();
                            }
                        }
                    });
                if let Some(e) = &d.error {
                    ui.colored_label(ui.visuals().warn_fg_color, e);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let label = if d.confirm { "Overwrite" } else { "Save" };
                    if ui.button(RichText::new(label).strong()).clicked() {
                        go = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if !open || cancel {
            return;
        }
        if go {
            let out = d.dir.join(d.name.trim());
            if d.name.trim().is_empty() {
                d.error = Some("Enter a file name".into());
            } else if !d.dir.is_dir() {
                d.error = Some("The folder does not exist".into());
            } else if out.exists() && !d.confirm {
                d.confirm = true;
                d.error = Some("The file already exists: click Overwrite to replace it".into());
            } else {
                match &d.kind {
                    SaveKind::Mosaic(m, src) => {
                        if d.png {
                            match std::fs::write(&out, m.to_vrt(&out)) {
                                Ok(()) => {
                                    self.set_status(format!("Mosaic saved as VRT: {}", out.display()));
                                    self.after_write(&out);
                                    return;
                                }
                                Err(e) => d.error = Some(format!("Cannot save: {e}")),
                            }
                        } else {
                            if self.mosaic_job.is_some() {
                                d.error = Some("Another mosaic is being written".into());
                                self.save_dlg = Some(d);
                                return;
                            }
                            let rows = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                            let (tx, rx) = std::sync::mpsc::channel();
                            let (m2, o2, r2, c2, ctx2) =
                                (m.clone(), out.clone(), rows.clone(), cancel.clone(), self.ctx.clone());
                            std::thread::spawn(move || {
                                let r = geoformats::gtiff_write::write_mosaic(&m2, &o2, &r2, &c2);
                                let _ = tx.send(r);
                                ctx2.request_repaint();
                            });
                            self.mosaic_job = Some(MosaicJob {
                                src: src.clone(),
                                out,
                                rows,
                                total: m.height as u64,
                                cancel,
                                rx,
                            });
                            return;
                        }
                    }
                    SaveKind::Find(rows) => {
                        match crate::find::to_csv(rows, &out, DELIMS[d.delim].0, d.bom) {
                            Ok(()) => {
                                self.set_status(format!(
                                    "{} rows exported: {}",
                                    rows.len(),
                                    out.display()
                                ));
                                self.after_write(&out);
                                return;
                            }
                            Err(e) => d.error = Some(format!("Cannot save: {e}")),
                        }
                    }
                    SaveKind::Figure { svg } => match crate::figure::save(svg, &out) {
                        Ok(()) => {
                            self.set_status(format!("Figure saved: {}", out.display()));
                            self.after_write(&out);
                            return;
                        }
                        Err(e) => d.error = Some(format!("Cannot save: {e}")),
                    },
                    SaveKind::Table(ch) => {
                        if let Some(c) = ch.get(d.layer) {
                            let src = c.src.clone();
                            let opts = meta::export::Opts {
                                delim: DELIMS[d.delim].0,
                                bom: d.bom,
                                xy: d.xy && c.xy_ok,
                            };
                            let rows = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                            let (tx, rx) = std::sync::mpsc::channel();
                            let (r2, o2, ctx2) = (rows.clone(), out.clone(), self.ctx.clone());
                            std::thread::spawn(move || {
                                let r = meta::export::to_csv(&src, &o2, opts, &r2);
                                let _ = tx.send(r);
                                ctx2.request_repaint();
                            });
                            self.job = Some(ExportJob { out, rows, rx });
                            return;
                        }
                    }
                }
            }
        }
        self.save_dlg = Some(d);
    }

    /// Show a file just written into the current folder.
    fn after_write(&mut self, out: &Path) {
        if out.parent().is_some() && out.parent() == self.ps.cur_dir.as_deref() {
            self.refresh();
        }
    }

    /// Notice drives / external disks / network mounts appearing or disappearing.
    fn check_drives(&mut self) {
        let now = self.ctx.input(|i| i.time);
        if now - self.drives_checked < 3.0 {
            self.ctx
                .request_repaint_after(std::time::Duration::from_secs(3));
            return;
        }
        self.drives_checked = now;
        let d = paths::list_drives();
        let key = |v: &[paths::DriveInfo]| v.iter().map(|d| d.path.clone()).collect::<Vec<_>>();
        if key(&d) != key(&self.drives) {
            let added: Vec<String> = d
                .iter()
                .filter(|n| !self.drives.iter().any(|o| o.path == n.path))
                .map(|n| n.label.clone())
                .collect();
            if !added.is_empty() && self.drives_checked > 5.0 {
                self.set_status(format!("New drive: {}", added.join(", ")));
            }
            self.drives = d;
        }
        self.ctx
            .request_repaint_after(std::time::Duration::from_secs(3));
    }

    /// Virtual mosaics placed in the current folder join its listing.
    fn add_virtual_mosaics(&mut self) {
        let Some(dir) = self.ps.cur_dir.clone() else {
            return;
        };
        for p in meta::mosaic::in_dir(&dir) {
            if self.ps.raw.iter().any(|r| r.path == p) {
                continue;
            }
            self.ps.raw.push(scan::RawEntry {
                name: p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                path: p.clone(),
                is_dir: false,
                size: 0,
                modified: Some(std::time::SystemTime::now()),
                hidden: false,
            });
        }
    }

    fn make_mosaic(&mut self, dir: PathBuf, items: Vec<Item>) {
        if self.mosaic_build.is_some() {
            return;
        }
        let vpath = meta::mosaic::new_path(&dir);
        self.set_status(format!("Building a mosaic of {} rasters…", items.len()));
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let r = meta::mosaic::build(&items);
            let _ = tx.send((dir, vpath, r));
            ctx.request_repaint();
        });
        self.mosaic_build = Some(rx);
    }

    fn poll_mosaic(&mut self) {
        if let Some(rx) = &self.mosaic_build {
            match rx.try_recv() {
                Ok((dir, vpath, r)) => {
                    self.mosaic_build = None;
                    match r {
                        Ok(m) => {
                            let left = m.skipped.len();
                            let msg = format!(
                                "Virtual mosaic of {} rasters, {} × {} cells{}: save it (VRT or GeoTIFF) to keep it",
                                m.sources.len(),
                                fmt_int(m.width as u64),
                                fmt_int(m.height as u64),
                                if left > 0 {
                                    format!(" ({left} left out: see Info)")
                                } else {
                                    String::new()
                                }
                            );
                            meta::mosaic::register(&vpath, std::sync::Arc::new(m));
                            let name = vpath
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            for other in [false, true] {
                                let run = |app: &mut Self| {
                                    if app.ps.cur_dir.as_deref() == Some(dir.as_path()) && !app.ps.loading {
                                        app.add_virtual_mosaics();
                                        app.regroup();
                                        if !other {
                                            if let Some(ii) =
                                                app.ps.items.iter().position(|it| it.name == name)
                                            {
                                                app.select_only(ii);
                                            }
                                        }
                                    }
                                };
                                if other {
                                    if self.settings.split {
                                        self.in_other(run);
                                    }
                                } else {
                                    run(self);
                                }
                            }
                            self.set_status(msg);
                        }
                        Err(e) => self.set_status(format!("No mosaic: {e}")),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.ctx
                        .request_repaint_after(std::time::Duration::from_millis(200));
                }
                Err(_) => self.mosaic_build = None,
            }
        }
        if let Some(job) = &self.mosaic_job {
            match job.rx.try_recv() {
                Ok(r) => {
                    let out = job.out.clone();
                    self.mosaic_job = None;
                    match r {
                        Ok(()) => {
                            self.set_status(format!("Mosaic saved as GeoTIFF: {}", out.display()));
                            self.after_write(&out);
                        }
                        Err(e) => self.set_status(format!("Mosaic not saved: {e}")),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    let n = job.rows.load(std::sync::atomic::Ordering::Relaxed);
                    self.status = format!(
                        "Writing the mosaic… {:.0}%",
                        100.0 * n as f64 / job.total.max(1) as f64
                    );
                    self.status_time = self.ctx.input(|i| i.time);
                    self.ctx
                        .request_repaint_after(std::time::Duration::from_millis(200));
                }
                Err(_) => self.mosaic_job = None,
            }
        }
    }

    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        match job.rx.try_recv() {
            Ok(r) => {
                let out = job.out.clone();
                self.job = None;
                match r {
                    Ok(n) => {
                        self.set_status(format!(
                            "Exported {} rows to {}",
                            fmt_int(n),
                            out.display()
                        ));
                        self.after_write(&out);
                    }
                    Err(e) => self.set_status(format!("Export failed: {e}")),
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                let n = job.rows.load(std::sync::atomic::Ordering::Relaxed);
                self.status = format!("Exporting… {} rows", fmt_int(n));
                self.status_time = self.ctx.input(|i| i.time);
                self.ctx
                    .request_repaint_after(std::time::Duration::from_millis(200));
            }
            Err(_) => self.job = None,
        }
    }

    fn large_raster_card(&mut self, ui: &mut Ui, l: &meta::preview::LargeRaster) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Large raster without internal overviews").strong());
            ui.label(format!(
                "{} × {} px ({:.0} Mpx): the preview is not rendered automatically.",
                fmt_int(l.w as u64),
                fmt_int(l.h as u64),
                (l.w * l.h) as f64 / 1e6
            ));
            ui.add_space(4.0);
            if let Some(p) = self.full_job.clone() {
                use std::sync::atomic::Ordering;
                let (d, t) = (p.done.load(Ordering::Relaxed), p.total.load(Ordering::Relaxed));
                let frac = if t > 0 { d as f32 / t as f32 } else { 0.0 };
                ui.horizontal(|ui| {
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .desired_width(ui.available_width() - 80.0)
                            .text(format!("{}/{} blocks", d, t)),
                    );
                    if ui.button("Cancel").clicked() {
                        p.cancel.store(true, Ordering::Relaxed);
                    }
                });
                self.ctx.request_repaint_after(std::time::Duration::from_millis(150));
            } else {
                if ui
                    .button(
                        RichText::new(format!("Render preview  (≈ {})", fmt_secs(l.est_secs)))
                            .strong(),
                    )
                    .on_hover_text(format!(
                        "Reads {} data blocks at full resolution, taking one pixel every few",
                        fmt_int(l.chunks as u64)
                    ))
                    .clicked()
                {
                    // details are borrowed while drawing: start next frame
                    self.full_pending = true;
                    self.ctx.request_repaint();
                }
                ui.label(
                    RichText::new(
                        "Tip: internal overviews make previews instant                          (gdaladdo -r average file.tif, or Build Overviews in QGIS).",
                    )
                    .weak()
                    .small(),
                );
            }
        });
    }

    /// Identify what is under a click in the preview.
    /// What is under image coordinates `uv`: base rows, plus an attribute lookup to run.
    fn identify(
        uv: egui::Vec2,
        tol: f32,
        scene: Option<&meta::preview::VectorScene>,
        grid: Option<&meta::pick::GridPick>,
        alt: bool,
    ) -> Option<(Picked, Option<(meta::pick::AttrSource, u64)>)> {
        use meta::pick::{fmt, Hit};
        let mut p = Picked {
            title: String::new(),
            rows: Vec::new(),
            attr_key: None,
            uv,
            alt,
            feature: None,
        };
        let mut job = None;
        if let Some(sc) = scene {
            let v = sc.view;
            let (px, py) = (uv.x as f64 * sc.w as f64, uv.y as f64 * sc.h as f64);
            let (wx, wy) = (v.x0 + (px - v.ox) / v.sx, v.y1 - (py - v.oy) / v.sy);
            let wtol = tol as f64 * sc.w as f64 / v.sx;
            match sc.hit(wx, wy, wtol) {
                Some(Hit::Dot(i)) => {
                    let d = sc.dots[i];
                    let (mx, my) = v.px(d.x, d.y);
                    p.uv = egui::vec2((mx / sc.w as f64) as f32, (my / sc.h as f64) as f32);
                    p.title = "Point".into();
                    p.rows.push(("X".into(), fmt(d.x)));
                    p.rows.push(("Y".into(), fmt(d.y)));
                    match &sc.dot_source {
                        meta::pick::AttrSource::None => p.rows.push(("Z".into(), fmt(d.z))),
                        src => {
                            p.attr_key = Some(format!("{alt}:d:{}", d.id));
                            job = Some((src.clone(), d.id));
                        }
                    }
                }
                Some(Hit::Feature { layer, fid }) => {
                    p.feature = Some((layer, fid));
                    p.title = format!("Feature #{}", fid as u64 + 1);
                    if sc.layers.len() > 1 {
                        if let Some(meta::pick::AttrSource::Gpkg { layer: name, .. }) =
                            sc.sources.get(layer)
                        {
                            p.title = format!("{name} · #{}", fid as u64 + 1);
                        }
                    }
                    if let Some(src) = sc.sources.get(layer) {
                        if !matches!(src, meta::pick::AttrSource::None) {
                            p.attr_key = Some(format!("{alt}:f:{layer}:{fid}"));
                            job = Some((src.clone(), fid as u64));
                        }
                    }
                }
                None => return None,
            }
        } else if let Some(g) = grid {
            p.title = "Cell".into();
            p.rows = g.at(uv.x, uv.y)?;
        } else {
            return None;
        }
        Some((p, job))
    }

    /// Start reading the attributes of a picked feature (cached per feature).
    fn fetch_attrs(&mut self, key: &str, job: Option<(meta::pick::AttrSource, u64)>) {
        let Some((src, id)) = job else { return };
        if self.attr_cache.contains_key(key) || !self.attr_pending.insert(key.to_string()) {
            return;
        }
        let (tx, gen, ctx, k) = (
            self.det_tx.clone(),
            self.det_gen,
            self.ctx.clone(),
            key.to_string(),
        );
        std::thread::spawn(move || {
            let r = meta::pick::fetch(&src, id);
            let _ = tx.send(DetMsg::Attrs(gen, k, r));
            ctx.request_repaint();
        });
    }

    fn start_pick(
        &mut self,
        uv: egui::Vec2,
        tol: f32,
        scene: Option<std::sync::Arc<meta::preview::VectorScene>>,
        grid: Option<std::sync::Arc<meta::pick::GridPick>>,
        alt: bool,
    ) {
        match Self::identify(uv, tol, scene.as_deref(), grid.as_deref(), alt) {
            Some((p, job)) => {
                if let Some(k) = p.attr_key.clone() {
                    self.fetch_attrs(&k, job);
                }
                self.picked = Some(p);
            }
            None => self.picked = None,
        }
    }

    /// Rows to show for a pick: its own rows plus the cached attributes.
    fn pick_rows(&self, p: &Picked) -> (Vec<(String, String)>, bool, Option<String>) {
        let mut rows = p.rows.clone();
        let mut loading = false;
        let mut err = None;
        if let Some(k) = &p.attr_key {
            match self.attr_cache.get(k) {
                Some(Ok(a)) => rows.extend(a.iter().cloned()),
                Some(Err(e)) => err = Some(e.clone()),
                None => loading = true,
            }
        }
        (rows, loading, err)
    }

    fn picked_panel(&mut self, ui: &mut Ui) {
        if self
            .vis
            .as_ref()
            .map(|v| v.scene.is_some() || v.grid.is_some() || v.grid_alt.is_some())
            .unwrap_or(false)
        {
            ui.label(
                RichText::new("Hover the preview to read values · click to pin")
                    .weak()
                    .small(),
            );
        }
    }

    /// Re-render the preview (e.g. after changing the color scale), keeping zoom.
    fn rerender_visuals(&mut self, full: bool) {
        let Some(item) = self.det_item.clone() else {
            return;
        };
        let d = self.details.clone();
        self.keep_view = true;
        let (gen, tx, ctx) = (self.det_gen, self.det_tx.clone(), self.ctx.clone());
        let prog = full.then(|| {
            let p = std::sync::Arc::new(meta::preview::FullProgress::default());
            self.full_job = Some(p.clone());
            p
        });
        std::thread::spawn(move || {
            let v = meta::preview::visuals_ex(&item, &d, prog.as_deref());
            let _ = tx.send(DetMsg::Visuals(gen, v));
            ctx.request_repaint();
        });
    }

    fn tab_location(&self, ui: &mut Ui) {
        let Some(vs) = &self.vis else { return };
        if vs.loading {
            ui.spinner();
            return;
        }
        if let (Some(w), Some(r)) = (&vs.world, &vs.region) {
            let aw = ui.available_width();
            show_texture(ui, w, aw, 400.0);
            show_texture(ui, r, aw, 400.0);
        }
        if let Some(ll) = vs.ll_bbox {
            let lon = |v: f64| format!("{:.4}°{}", v.abs(), if v < 0.0 { "W" } else { "E" });
            let lat = |v: f64| format!("{:.4}°{}", v.abs(), if v < 0.0 { "S" } else { "N" });
            Grid::new("ll").num_columns(2).show(ui, |ui| {
                kv(ui, "Longitude", format!("{} – {}", lon(ll[0]), lon(ll[2])));
                kv(ui, "Latitude", format!("{} – {}", lat(ll[1]), lat(ll[3])));
                kv(
                    ui,
                    "Center",
                    format!(
                        "{}, {}",
                        lat((ll[1] + ll[3]) / 2.0),
                        lon((ll[0] + ll[2]) / 2.0)
                    ),
                );
            });
            ui.label(
                RichText::new("Approximate (datum shifts ignored)")
                    .weak()
                    .small(),
            );
        }
        if let Some(n) = &vs.location_note {
            ui.label(RichText::new(n).weak());
        }
    }

    fn tab_info(&mut self, ui: &mut Ui, details: &Details, actions: &mut Vec<Action>) {
        let it_sub = self.det_item.as_ref().and_then(|i| i.sub.clone());
        let _ = actions;
        match details {
            Details::Folder(f) => {
                Grid::new("folder")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        if let Some(t) = f.gdb_tables {
                            kv(ui, "Geodatabase tables", fmt_int(t));
                            kv(ui, "Note", "Content of File Geodatabases is not read");
                        }
                        if f.esri_grid {
                            kv(ui, "Format", "ESRI Grid (hdr.adf)");
                        }
                        kv(
                            ui,
                            "Files",
                            format!("{}{}", fmt_int(f.files), if f.capped { "+" } else { "" }),
                        );
                        kv(ui, "Folders", fmt_int(f.dirs));
                        if f.in_archive {
                            kv(ui, "Size (uncompressed)", paths::human_size(f.bytes));
                            kv(ui, "Note", "All levels inside the archive");
                        } else {
                            kv(ui, "Size (this level)", paths::human_size(f.bytes));
                        }
                    });
            }
            Details::Shapefile(s) => {
                Grid::new("shp")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        kv(ui, "Geometry", s.geom_type.clone());
                        if let Some(n) = s.n_features {
                            kv(ui, "Features", fmt_int(n));
                        }
                        if let Some(b) = s.bbox {
                            extent_rows(ui, b);
                        }
                        if let Some(z) = s.zrange {
                            kv(
                                ui,
                                "Z range",
                                format!("{} … {}", fmt_coord(z[0]), fmt_coord(z[1])),
                            );
                        }
                        if let Some(d) = &s.dbf {
                            kv(ui, "Encoding", d.encoding.clone());
                        }
                    });
                for w in &s.warnings {
                    ui.colored_label(Color32::from_rgb(200, 140, 40), format!("⚠ {w}"));
                }
            }
            Details::Dbf(d) => {
                Grid::new("dbf")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        kv(ui, "Records", fmt_int(d.n_records as u64));
                        kv(ui, "Fields", d.fields.len().to_string());
                        kv(ui, "Encoding", d.encoding.clone());
                    });
            }
            Details::Raster(r) => {
                Grid::new("raster")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        kv(ui, "Format", r.format.clone());
                        if let Some(m) = &r.mosaic {
                            mosaic_info_rows(ui, m);
                        }
                        if let Some(h) = &r.hfa {
                            kv(ui, "Size", format!("{} × {} px", fmt_int(h.width() as u64), fmt_int(h.height() as u64)));
                            kv(ui, "Bands", h.bands.len().to_string());
                            for b in &h.bands {
                                let mut d = format!(
                                    "{} · blocks {} × {} · {}",
                                    b.pixel_type.name(),
                                    b.block_w,
                                    b.block_h,
                                    if b.compressed { "RLE compressed" } else { "uncompressed" }
                                );
                                if let Some(nd) = b.nodata {
                                    d.push_str(&format!(" · NoData {}", fmt_num(nd)));
                                }
                                if b.external {
                                    d.push_str(" · pixels in external .ige");
                                }
                                if !b.layer_type.is_empty() {
                                    d.push_str(&format!(" · {}", b.layer_type));
                                }
                                kv(ui, &b.name, d);
                            }
                            if let Some(m) = &h.map {
                                kv(ui, "Map projection", m.projection.clone());
                                kv(
                                    ui,
                                    "Upper-left pixel centre",
                                    format!("{}, {}", fmt_coord(m.upper_left_center[0]), fmt_coord(m.upper_left_center[1])),
                                );
                                kv(
                                    ui,
                                    "Pixel size",
                                    format!("{} × {} {}", fmt_coord(m.pixel_size[0]), fmt_coord(m.pixel_size[1]), m.units),
                                );
                            }
                            if let Some(p) = &h.projection {
                                let mut d = p.name.clone();
                                if p.number == 1 {
                                    d.push_str(&format!(" zone {}", p.zone));
                                }
                                if let Some(s) = &p.spheroid {
                                    d.push_str(&format!(" · {s}"));
                                }
                                if let Some(s) = &p.datum {
                                    d.push_str(&format!(" · datum {s}"));
                                }
                                kv(ui, "Projection parameters", d);
                            }
                        }
                        if let Some(t) = &r.tiff {
                            kv(
                                ui,
                                "Size",
                                format!("{} × {} px", fmt_int(t.width), fmt_int(t.height)),
                            );
                            kv(ui, "Bands", t.bands.to_string());
                            let bits = t.bits.first().copied().unwrap_or(8);
                            kv(
                                ui,
                                "Data type",
                                meta::tiff::data_type_name(bits, t.sample_format),
                            );
                            kv(
                                ui,
                                "Compression",
                                meta::tiff::compression_name(t.compression).to_string(),
                            );
                            kv(
                                ui,
                                "Layout",
                                format!(
                                    "{}{}",
                                    if t.tiled { "Tiled" } else { "Strips" },
                                    if t.planar == 2 { ", planar" } else { "" }
                                ),
                            );
                            if t.n_ifds > 1 {
                                kv(ui, "Internal overviews / masks", (t.n_ifds - 1).to_string());
                            }
                            if let Some(e) = t.epsg {
                                kv(ui, "EPSG (GeoKeys)", e.to_string());
                            }
                            if let Some(c) = &t.citation {
                                kv(ui, "CRS citation", c.clone());
                            }
                            if let Some(nd) = &t.nodata {
                                kv(ui, "NoData", nd.clone());
                            }
                            if let (Some(ps), Some(tp)) = (t.pixel_scale, t.tiepoint) {
                                kv(
                                    ui,
                                    "Pixel size",
                                    format!("{} × {}", fmt_coord(ps[0]), fmt_coord(ps[1])),
                                );
                                let x0 = tp[3] - tp[0] * ps[0];
                                let y0 = tp[4] + tp[1] * ps[1];
                                extent_rows(
                                    ui,
                                    [
                                        x0,
                                        y0 - t.height as f64 * ps[1],
                                        x0 + t.width as f64 * ps[0],
                                        y0,
                                    ],
                                );
                            }
                        }
                        for (k, v) in &r.ascii_header {
                            kv(ui, k, v.clone());
                        }
                        if let Some(w) = r.world_file {
                            kv(
                                ui,
                                "World file pixel size",
                                format!("{} × {}", fmt_coord(w[0]), fmt_coord(w[3])),
                            );
                            kv(
                                ui,
                                "World file origin",
                                format!("{}, {}", fmt_coord(w[4]), fmt_coord(w[5])),
                            );
                        }
                    });
            }
            Details::Segy(s) => {
                Grid::new("segy")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        if let Some(n) = s.n_traces {
                            kv(ui, "Traces (estimated)", fmt_int(n));
                        }
                        kv(ui, "Samples / trace", s.samples_per_trace.to_string());
                        kv(
                            ui,
                            "Sample interval",
                            format!("{} µs", s.sample_interval_us),
                        );
                        let len_ms =
                            s.samples_per_trace as f64 * s.sample_interval_us as f64 / 1000.0;
                        kv(ui, "Trace length", format!("{len_ms} ms (or m)"));
                        kv(
                            ui,
                            "Sample format",
                            format!(
                                "{} – {}",
                                s.format_code,
                                meta::segy::format_name(s.format_code)
                            ),
                        );
                        kv(ui, "Revision", s.revision.clone());
                        kv(
                            ui,
                            "Byte order",
                            if s.little_endian {
                                "Little endian"
                            } else {
                                "Big endian"
                            }
                            .to_string(),
                        );
                        kv(
                            ui,
                            "Text header",
                            if s.ebcdic { "EBCDIC" } else { "ASCII" }.to_string(),
                        );
                        if s.ext_headers > 0 {
                            kv(ui, "Extended text headers", s.ext_headers.to_string());
                        }
                        if let (Some(a), Some(b)) = (&s.first, &s.last) {
                            kv(
                                ui,
                                "Inline (first – last)",
                                format!("{} – {}", a.inline, b.inline),
                            );
                            kv(
                                ui,
                                "Crossline (first – last)",
                                format!("{} – {}", a.xline, b.xline),
                            );
                            kv(
                                ui,
                                "CDP X,Y first",
                                format!("{}, {}", fmt_coord(a.cdp_x), fmt_coord(a.cdp_y)),
                            );
                            kv(
                                ui,
                                "CDP X,Y last",
                                format!("{}, {}", fmt_coord(b.cdp_x), fmt_coord(b.cdp_y)),
                            );
                        }
                    });
            }
            Details::Parquet(pq) => {
                Grid::new("pq_info")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        kv(
                            ui,
                            "Format",
                            if pq.geo.is_empty() {
                                "Parquet"
                            } else {
                                "GeoParquet"
                            }
                            .to_string(),
                        );
                        if let Some(v) = &pq.geo_version {
                            kv(ui, "GeoParquet version", v.clone());
                        }
                        kv(ui, "Rows", fmt_int(pq.n_rows.max(0) as u64));
                        kv(ui, "Row groups", pq.n_row_groups.to_string());
                        kv(ui, "Columns", pq.columns.len().to_string());
                        if let Some(c) = &pq.created_by {
                            kv(ui, "Created by", c.clone());
                        }
                        for g in &pq.geo {
                            kv(
                                ui,
                                "Geometry column",
                                format!("{} ({})", g.name, g.encoding),
                            );
                            if !g.geom_types.is_empty() {
                                kv(ui, "Geometry types", g.geom_types.join(", "));
                            }
                            if let Some(b) = g.bbox {
                                extent_rows(ui, b);
                            }
                        }
                    });
            }
            Details::Xyz(x) => {
                Grid::new("xyz_info")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        kv(ui, "Points read", fmt_int(x.n));
                        if x.skipped > 0 {
                            kv(
                                ui,
                                "Lines skipped",
                                format!("{} (header / comments / non-numeric)", fmt_int(x.skipped)),
                            );
                        }
                        if let Some(hd) = &x.header {
                            kv(ui, "Header", hd.clone());
                        }
                        if x.truncated {
                            kv(ui, "Note", "Large file: only the first part was read");
                        }
                        match &x.grid {
                            Some(g) => {
                                kv(ui, "Structure", format!("Regular grid {} × {}", g.nx, g.ny));
                                kv(
                                    ui,
                                    "Grid step",
                                    format!("{} × {}", fmt_coord(g.dx), fmt_coord(g.dy)),
                                );
                            }
                            None => kv(ui, "Structure", "Scattered points"),
                        }
                        extent_rows(ui, x.bbox);
                        kv(
                            ui,
                            "Z range",
                            format!("{} … {}", fmt_coord(x.zr[0]), fmt_coord(x.zr[1])),
                        );
                        kv(ui, "Encoding", x.text.encoding.clone());
                    });
            }
            Details::Project(p) if it_sub.is_some() => {
                if let Some(l) = p.layers.iter().find(|l| Some(&l.name) == it_sub.as_ref()) {
                    Grid::new("proj_layer")
                        .num_columns(2)
                        .striped(true)
                        .show(ui, |ui| {
                            kv(ui, "Layer", l.name.clone());
                            kv(ui, "Type", l.kind.clone());
                            if !l.provider.is_empty() {
                                kv(ui, "Provider", l.provider.clone());
                            }
                            if let Some(g) = &l.group {
                                kv(ui, "Group", g.clone());
                            }
                            if let Some(c) = &l.crs {
                                kv(ui, "CRS", c.clone());
                            }
                            if let Some(f) = &l.file {
                                kv(
                                    ui,
                                    "File",
                                    format!(
                                        "{}{}",
                                        paths::display(f),
                                        if l.exists { "" } else { "  (not found)" }
                                    ),
                                );
                            }
                        });
                    ui.add_space(6.0);
                    ui.label(RichText::new("Data source").strong());
                    if ui.small_button("Copy").clicked() {
                        actions.push(Action::CopyText(l.source.clone(), "data source".into()));
                    }
                    mono_block(ui, "proj_src", &l.source, 200.0);
                }
            }
            Details::Project(p) => {
                Grid::new("proj_info")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        kv(ui, "Format", p.format.clone());
                        if let Some(t) = &p.title {
                            kv(ui, "Title", t.clone());
                        }
                        if let Some(v) = &p.version {
                            kv(ui, "Saved with", v.clone());
                        }
                        if let Some(c) = &p.crs {
                            kv(ui, "Project CRS", c.clone());
                        }
                        kv(ui, "Layers", p.layers.len().to_string());
                    });
                ui.label(
                    RichText::new("Expand the project row (▸) to browse its layers")
                        .weak()
                        .small(),
                );
            }
            Details::GeoJson(g) => {
                Grid::new("gj_info")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        kv(
                            ui,
                            "Format",
                            if g.newline_delimited {
                                "GeoJSON (newline-delimited)".to_string()
                            } else {
                                "GeoJSON".to_string()
                            },
                        );
                        kv(ui, "Features", fmt_int(g.n_features as u64));
                        kv(ui, "Geometry types", g.geom_types.join(", "));
                        kv(ui, "Vertices", fmt_int(g.geoms.n_vertices as u64));
                        kv(
                            ui,
                            "CRS member",
                            g.crs_name
                                .clone()
                                .unwrap_or_else(|| "none (WGS 84 by RFC 7946)".into()),
                        );
                        if let Some(b) = g.bbox {
                            extent_rows(ui, b);
                        }
                    });
            }
            Details::Pdf(p) => {
                Grid::new("pdf_info")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        kv(ui, "Pages", fmt_int(p.pages as u64));
                        kv(ui, "Page size", p.page_size_label());
                        kv(ui, "PDF version", p.version.clone());
                        for (k, v) in [
                            ("Title", &p.title),
                            ("Author", &p.author),
                            ("Creator", &p.creator),
                            ("Producer", &p.producer),
                        ] {
                            if let Some(v) = v {
                                kv(ui, k, v.clone());
                            }
                        }
                    });
            }
            Details::Lidar(l) => {
                Grid::new("las")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        kv(ui, "Version", l.version.clone());
                        kv(ui, "Point format", l.point_format.to_string());
                        kv(ui, "Points", fmt_int(l.n_points));
                        extent_rows(ui, [l.bbox[0], l.bbox[1], l.bbox[3], l.bbox[4]]);
                        kv(
                            ui,
                            "Z range",
                            format!("{} … {}", fmt_coord(l.bbox[2]), fmt_coord(l.bbox[5])),
                        );
                    });
            }
            _ => {}
        }
    }

    fn tab_layers(&mut self, ui: &mut Ui, g: &meta::gpkg::GpkgInfo) {
        ui.label(
            RichText::new("Click a layer to see its rows and statistics")
                .weak()
                .small(),
        );
        Grid::new("gpkg")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                for h in ["Layer", "Type", "Rows", "CRS"] {
                    ui.label(RichText::new(h).strong());
                }
                ui.end_row();
                for l in &g.layers {
                    let active = self.gpkg_sel.as_deref() == Some(l.name.as_str());
                    if ui.selectable_label(active, &l.name).clicked() {
                        self.start_gpkg_load(l.name.clone(), l.geom_col.clone());
                    }
                    ui.label(l.geom_type.clone().unwrap_or_else(|| l.data_type.clone()));
                    ui.label(l.n_rows.map(|n| fmt_int(n as u64)).unwrap_or_default());
                    let full = l.srs.clone().unwrap_or_default();
                    let short = full.split(" – ").next().unwrap_or("").to_string();
                    ui.label(RichText::new(short).small()).on_hover_text(full);
                    ui.end_row();
                }
            });
        if let Some(name) = &self.gpkg_sel {
            if let Some(l) = g.layers.iter().find(|l| &l.name == name) {
                if let Some(b) = l.bbox {
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("Extent of {name}")).strong());
                    Grid::new("gpkg_ext")
                        .num_columns(2)
                        .show(ui, |ui| extent_rows(ui, b));
                }
            }
        }
    }

    fn gpkg_rows(&self, ui: &mut Ui) {
        let Some(name) = &self.gpkg_sel else {
            ui.label(RichText::new("Select a layer in the Layers tab").weak());
            return;
        };
        ui.label(
            RichText::new(format!("{name}: first {} rows", meta::PREVIEW_ROWS))
                .weak()
                .small(),
        );
        match &self.gpkg_preview {
            Some((n, Ok(t))) if n == name => {
                grid_table(ui, "gpkg_prev", &t.columns, &t.rows, 2000.0)
            }
            Some((n, Err(e))) if n == name => {
                ui.colored_label(Color32::from_rgb(200, 80, 60), e);
            }
            _ => {
                ui.spinner();
            }
        }
    }

    fn tab_stats(&mut self, ui: &mut Ui, details: &Details) {
        let (st, loading) = match details {
            Details::GeoPackage(_) => {
                let Some(name) = self.gpkg_sel.clone() else {
                    ui.label(RichText::new("Select a layer in the Layers tab").weak());
                    return;
                };
                ui.label(RichText::new(format!("Layer: {name}")).strong());
                (self.gpkg_stats.clone(), self.gpkg_stats.is_none())
            }
            _ => (self.stats.clone(), self.stats_loading),
        };
        if loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Computing statistics…").weak());
            });
            return;
        }
        match st {
            None => {
                ui.label(RichText::new("No statistics for this item").weak());
            }
            Some(Err(e)) => {
                ui.colored_label(
                    Color32::from_rgb(200, 80, 60),
                    format!("Statistics not available: {e}"),
                );
            }
            Some(Ok(meta::stats::Stats::Raster(r))) => {
                ui.label(RichText::new(&r.source).weak().small());
                if r.bands.len() > 1 {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Band");
                        for i in 0..r.bands.len() {
                            if ui
                                .selectable_label(self.stats_band == i, (i + 1).to_string())
                                .clicked()
                            {
                                self.stats_band = i;
                            }
                        }
                    });
                }
                let s = &r.bands[self.stats_band.min(r.bands.len() - 1)];
                Grid::new("rstats")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        let pct = |n: u64| {
                            if s.total > 0 {
                                100.0 * n as f64 / s.total as f64
                            } else {
                                0.0
                            }
                        };
                        kv(ui, "Cells read", fmt_int(s.total));
                        kv(
                            ui,
                            "Valid",
                            format!("{}  ({:.2}%)", fmt_int(s.valid), pct(s.valid)),
                        );
                        kv(
                            ui,
                            "NoData / NaN",
                            format!("{}  ({:.2}%)", fmt_int(s.nodata), pct(s.nodata)),
                        );
                        num_rows(ui, s);
                    });
                if histogram(ui, s) {
                    let band = if r.bands.len() > 1 {
                        format!("Band {}", self.stats_band.min(r.bands.len() - 1) + 1)
                    } else {
                        "Values".into()
                    };
                    self.save_histogram(s, &format!("{band} · {}", r.source), "Value", &band);
                }
            }
            Some(Ok(meta::stats::Stats::Amplitude { source, stats })) => {
                ui.label(RichText::new(&source).weak().small());
                Grid::new("astats")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        kv(ui, "Samples", fmt_int(stats.valid));
                        num_rows(ui, &stats);
                        kv(
                            ui,
                            "RMS",
                            fmt_num((stats.mean * stats.mean + stats.std * stats.std).sqrt()),
                        );
                    });
                if histogram(ui, &stats) {
                    self.save_histogram(&stats, &source, "Amplitude", "amplitude");
                }
            }
            Some(Ok(meta::stats::Stats::Fields { source, fields })) => {
                if fields.is_empty() {
                    ui.label(RichText::new("No attribute fields").weak());
                    return;
                }
                ui.label(RichText::new(&source).weak().small());
                let i = self.stats_field.min(fields.len() - 1);
                egui::ComboBox::from_id_salt("field_pick")
                    .selected_text(RichText::new(&fields[i].name).strong())
                    .width(ui.available_width().min(260.0))
                    .show_ui(ui, |ui| {
                        for (k, f) in fields.iter().enumerate() {
                            ui.selectable_value(&mut self.stats_field, k, &f.name);
                        }
                    });
                let f = &fields[i];
                Grid::new("fstats")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        kv(ui, "Type", format!("{:?}", f.kind));
                        kv(ui, "Values", fmt_int(f.count));
                        kv(ui, "Null / empty", fmt_int(f.nulls));
                        kv(
                            ui,
                            "Distinct",
                            format!(
                                "{}{}",
                                fmt_int(f.distinct as u64),
                                if f.distinct_capped { "+" } else { "" }
                            ),
                        );
                        if let Some(n) = &f.num {
                            if n.valid > 0 {
                                num_rows(ui, n);
                            }
                        }
                    });
                if let Some(n) = &f.num {
                    if n.valid > 0 && histogram(ui, n) {
                        let sub = format!("Field {} · {source}", f.name);
                        self.save_histogram(n, &sub, &f.name, &f.name);
                    }
                }
                if !f.top.is_empty() && (f.num.is_none() || f.distinct <= 30) {
                    ui.add_space(6.0);
                    ui.label(RichText::new("Most frequent values").strong());
                    let maxc = f.top.first().map(|t| t.1).unwrap_or(1).max(1);
                    Grid::new("top").num_columns(3).show(ui, |ui| {
                        for (v, c) in &f.top {
                            ui.label(v.chars().take(32).collect::<String>());
                            let (r, _) =
                                ui.allocate_exact_size(egui::vec2(120.0, 10.0), Sense::hover());
                            let mut rr = r;
                            rr.set_width(120.0 * *c as f32 / maxc as f32);
                            ui.painter()
                                .rect_filled(rr, 2.0, Color32::from_rgb(70, 140, 235));
                            ui.label(RichText::new(fmt_int(*c)).weak());
                            ui.end_row();
                        }
                    });
                }
            }
        }
    }

    fn start_gpkg_load(&mut self, layer: String, geom: Option<String>) {
        let Some(p) = self.details_for.clone() else {
            return;
        };
        self.gpkg_sel = Some(layer.clone());
        self.gpkg_preview = None;
        self.gpkg_stats = None;
        let (gen, tx, ctx) = (self.det_gen, self.det_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let prev = meta::gpkg::preview(&p, &layer, geom.as_deref(), meta::PREVIEW_ROWS);
            let _ = tx.send(DetMsg::GpkgRows(gen, layer.clone(), prev));
            ctx.request_repaint();
            let st = meta::stats::gpkg_stats(&p, &layer, geom.as_deref(), 300_000);
            let _ = tx.send(DetMsg::GpkgStats(gen, layer, st));
            ctx.request_repaint();
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Preview,
    Location,
    Info,
    Fields,
    Attributes,
    Layers,
    Statistics,
    Header,
    Crs,
    Files,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::Preview => "Preview",
            Tab::Location => "Location",
            Tab::Info => "Info",
            Tab::Fields => "Fields",
            Tab::Attributes => "Attributes",
            Tab::Layers => "Layers",
            Tab::Statistics => "Statistics",
            Tab::Header => "Text",
            Tab::Crs => "CRS",
            Tab::Files => "Files",
        }
    }
}

/// A table that can be exported (one per GeoPackage layer).
struct ExportChoice {
    label: String,
    src: meta::export::Source,
    xy_ok: bool,
    default_name: String,
}

enum SaveKind {
    Table(Vec<ExportChoice>),
    Figure { svg: String },
    /// Results of a dataset search
    Find(std::sync::Arc<Vec<crate::find::Row>>),
    /// A mosaic, as VRT (`png` = true) or GeoTIFF
    Mosaic(std::sync::Arc<geoformats::mosaic::Mosaic>, PathBuf),
}

struct SaveDlg {
    kind: SaveKind,
    dir: PathBuf,
    name: String,
    layer: usize,
    delim: usize,
    bom: bool,
    xy: bool,
    png: bool,
    confirm: bool,
    error: Option<String>,
}

/// GeoTIFF of a mosaic being written.
struct MosaicJob {
    src: PathBuf,
    out: PathBuf,
    rows: std::sync::Arc<std::sync::atomic::AtomicU64>,
    total: u64,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    rx: std::sync::mpsc::Receiver<Result<(), String>>,
}

struct ExportJob {
    out: PathBuf,
    rows: std::sync::Arc<std::sync::atomic::AtomicU64>,
    rx: std::sync::mpsc::Receiver<Result<u64, String>>,
}

const DELIMS: [(char, &str); 3] = [
    (',', "Comma  ,"),
    (';', "Semicolon  ;  (Excel, Italian locale)"),
    ('\t', "Tab"),
];

/// Result of clicking on the preview (identify).
#[derive(Clone)]
struct Picked {
    title: String,
    rows: Vec<(String, String)>,
    /// key of the attributes in the cache (features / CSV rows)
    attr_key: Option<String>,
    /// position of the marker in image uv coordinates
    uv: egui::Vec2,
    alt: bool,
    /// picked vector feature (layer, ordinal), highlighted in the preview
    feature: Option<(usize, u32)>,
}

struct VisPreviewNotes {
    alt_note: Option<String>,
    legend: Vec<(String, [u8; 4])>,
    preview_note: Option<String>,
}

struct Fact {
    label: &'static str,
    value: String,
    sub: Option<String>,
    style: u8, // 0 normal, 1 accent, 2 warning
}

impl Fact {
    fn new(label: &'static str, value: impl Into<String>, sub: Option<String>) -> Self {
        Self {
            label,
            value: value.into(),
            sub,
            style: 0,
        }
    }
    fn accent(label: &'static str, value: impl Into<String>, sub: Option<String>) -> Self {
        Self {
            label,
            value: value.into(),
            sub,
            style: 1,
        }
    }
    fn warn(label: &'static str, value: impl Into<String>, sub: Option<String>) -> Self {
        Self {
            label,
            value: value.into(),
            sub,
            style: 2,
        }
    }
}

fn hover_preview_kind(k: Kind) -> bool {
    matches!(
        k,
        Kind::Shapefile
            | Kind::GeoPackage
            | Kind::Raster
            | Kind::Seismic
            | Kind::PointCloud
            | Kind::WellLog
            | Kind::Text
            | Kind::Table
            | Kind::Vector
    )
}

fn hover_tooltip(ui: &mut Ui, it: &Item, hp: Option<&HoverPrev>) {
    ui.set_max_width(340.0);
    ui.horizontal(|ui| {
        crate::icons::icon(ui, it.kind, 16.0);
        ui.label(RichText::new(&it.name).strong());
    });
    let Some(hp) = hp else {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Loading preview…").weak().small());
        });
        return;
    };
    if !hp.facts.is_empty() {
        ui.label(RichText::new(hp.facts.join("  ·  ")).small());
    }
    if let Some(t) = &hp.tex {
        egui::Frame::canvas(ui.style())
            .inner_margin(3.0)
            .show(ui, |ui| show_texture(ui, t, 320.0, 240.0));
    }
    if let Some(txt) = &hp.text {
        ui.set_min_width(320.0);
        egui::Frame::canvas(ui.style())
            .inner_margin(4.0)
            .show(ui, |ui| {
                ui.set_min_width(312.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                for line in txt.lines() {
                    ui.add(Label::new(RichText::new(line).monospace().size(11.0)).truncate());
                }
            });
    }
}

fn hover_summary(d: &Details) -> Vec<String> {
    let crs = |code: Option<u32>, name: Option<&str>| -> Option<String> {
        match (code, name) {
            (Some(c), _) => Some(format!("EPSG:{c}")),
            (None, Some(n)) => Some(n.to_string()),
            _ => None,
        }
    };
    let mut f = Vec::new();
    match d {
        Details::Shapefile(s) => {
            f.push(s.geom_type.clone());
            if let Some(n) = s.n_features {
                f.push(format!("{} features", fmt_int(n)));
            }
            f.extend(crs(
                s.crs.as_ref().and_then(|c| c.epsg),
                s.crs.as_ref().map(|c| c.name.as_str()),
            ));
        }
        Details::Dbf(t) => {
            f.push(format!("{} records", fmt_int(t.n_records as u64)));
            f.push(format!("{} fields", t.fields.len()));
        }
        Details::GeoPackage(g) => {
            f.push(format!("{} layers", g.layers.len()));
            let n: i64 = g
                .layers
                .iter()
                .filter(|l| l.geom_col.is_some())
                .filter_map(|l| l.n_rows)
                .sum();
            f.push(format!("{} features", fmt_int(n as u64)));
            if let Some(l) = g.layers.iter().find(|l| l.geom_col.is_some()) {
                f.extend(crs(l.srs_code, None));
            }
        }
        Details::Raster(r) => {
            if let Some(t) = &r.tiff {
                f.push(format!("{} × {} px", fmt_int(t.width), fmt_int(t.height)));
                f.push(format!(
                    "{} band(s) {}",
                    t.bands,
                    meta::tiff::data_type_name(
                        t.bits.first().copied().unwrap_or(8),
                        t.sample_format
                    )
                ));
                f.extend(crs(t.epsg, None).or_else(|| {
                    crs(
                        r.crs.as_ref().and_then(|c| c.epsg),
                        r.crs.as_ref().map(|c| c.name.as_str()),
                    )
                }));
            } else if let Some(m) = &r.mosaic {
                f.push(format!("{} × {} cells", fmt_int(m.width as u64), fmt_int(m.height as u64)));
                f.push(format!("mosaic of {} rasters", m.sources.len()));
                f.extend(crs(
                    r.crs.as_ref().and_then(|c| c.epsg),
                    r.crs.as_ref().map(|c| c.name.as_str()),
                ));
            } else if let Some(h) = &r.hfa {
                f.push(format!("{} × {} px", fmt_int(h.width() as u64), fmt_int(h.height() as u64)));
                f.push(format!("{} band(s) {}", h.bands.len(), h.bands[0].pixel_type.name()));
                f.extend(crs(
                    r.crs.as_ref().and_then(|c| c.epsg),
                    r.crs.as_ref().map(|c| c.name.as_str()),
                ));
            } else {
                f.push(r.format.clone());
            }
        }
        Details::Segy(s) => {
            f.push(format!(
                "{} traces",
                s.n_traces.map(fmt_int).unwrap_or("?".into())
            ));
            f.push(format!(
                "{} samples × {} µs",
                s.samples_per_trace, s.sample_interval_us
            ));
        }
        Details::Project(p) => {
            f.push(p.format.clone());
            f.push(format!("{} layers", p.layers.len()));
        }
        Details::GeoJson(g) => {
            f.push(format!("{} features", fmt_int(g.n_features as u64)));
            if !g.geom_types.is_empty() {
                f.push(g.geom_types.join("/"));
            }
        }
        Details::Pdf(p) => {
            f.push(format!(
                "{} page{}",
                fmt_int(p.pages as u64),
                if p.pages == 1 { "" } else { "s" }
            ));
            f.push(p.page_size_label());
        }
        Details::Lidar(l) => {
            f.push(format!("LAS {}", l.version));
            f.push(format!("{} points", fmt_int(l.n_points)));
        }
        Details::Text(t) => {
            f.push(t.encoding.clone());
            if let Some(dl) = t.delim {
                f.push(dl.label());
            }
            if let Some(c) = &t.coords {
                f.push(format!(
                    "points: {} / {}",
                    c.names.0.trim(),
                    c.names.1.trim()
                ));
            }
        }
        Details::Parquet(pq) => {
            f.push(format!("{} rows", fmt_int(pq.n_rows.max(0) as u64)));
            f.push(format!("{} columns", pq.columns.len()));
            if let Some(g) = pq.primary_geo() {
                if !g.geom_types.is_empty() {
                    f.push(g.geom_types.join("/"));
                }
                f.extend(crs(g.epsg, g.crs_name.as_deref()));
            }
        }
        Details::Xyz(x) => {
            f.push(format!("{} points", fmt_int(x.n)));
            f.push(match &x.grid {
                Some(g) => format!("grid {} × {}", g.nx, g.ny),
                None => "scattered".into(),
            });
            f.push(format!("Z {} … {}", fmt_coord(x.zr[0]), fmt_coord(x.zr[1])));
        }
        Details::Error(e) => f.push(e.clone()),
        _ => {}
    }
    f
}

fn tab_button(ui: &mut Ui, label: &str, selected: bool) -> bool {
    let size = ui
        .style()
        .text_styles
        .get(&TextStyle::Body)
        .map(|f| f.size)
        .unwrap_or(14.0);
    let font = egui::FontId::new(size, egui::FontFamily::Name(crate::theme::SEMIBOLD.into()));
    let color = if selected {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, color);
    let size = galley.size() + egui::vec2(16.0, 12.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    if resp.hovered() && !selected {
        p.rect_filled(
            rect.shrink2(egui::vec2(1.0, 2.0)),
            6.0,
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    p.galley(
        rect.center() - galley.size() / 2.0 - egui::vec2(0.0, 1.0),
        galley,
        color,
    );
    if selected {
        let accent = ui.visuals().hyperlink_color;
        let y = rect.bottom() - 1.5;
        p.line_segment(
            [
                egui::pos2(rect.left() + 6.0, y),
                egui::pos2(rect.right() - 6.0, y),
            ],
            egui::Stroke::new(2.5f32, accent),
        );
    }
    resp.clicked()
}

fn fact_width(ui: &Ui, f: &Fact) -> f32 {
    let p = ui.painter();
    let c = Color32::WHITE;
    let small = egui::TextStyle::Small.resolve(ui.style());
    let w1 = p
        .layout_no_wrap(f.label.to_string(), small.clone(), c)
        .size()
        .x;
    let w2 = p
        .layout_no_wrap(f.value.clone(), egui::FontId::proportional(16.0), c)
        .size()
        .x;
    let w3 = f
        .sub
        .as_ref()
        .map(|s| p.layout_no_wrap(s.clone(), small, c).size().x)
        .unwrap_or(0.0);
    w1.max(w2).max(w3) + 18.0
}

fn fact_card(ui: &mut Ui, f: &Fact) {
    let v = ui.visuals();
    let (fill, stroke) = match f.style {
        1 => (
            v.hyperlink_color.gamma_multiply(0.16),
            egui::Stroke::new(1.0f32, v.hyperlink_color.gamma_multiply(0.8)),
        ),
        2 => (
            Color32::from_rgba_unmultiplied(220, 140, 40, 30),
            egui::Stroke::new(1.0f32, Color32::from_rgb(220, 140, 40)),
        ),
        _ => (
            v.faint_bg_color,
            egui::Stroke::new(1.0f32, v.widgets.noninteractive.bg_stroke.color),
        ),
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add(Label::new(RichText::new(f.label).small().weak()).extend());
                ui.add(Label::new(RichText::new(&f.value).strong().size(16.0)).extend());
                if let Some(s) = &f.sub {
                    if !s.is_empty() {
                        ui.add(Label::new(RichText::new(s).small().weak()).extend());
                    }
                }
            });
        });
}

fn show_texture(ui: &mut Ui, t: &egui::TextureHandle, max_w: f32, max_h: f32) {
    let sz = t.size_vec2();
    let mut w = max_w;
    let mut h = w * sz.y / sz.x;
    if h > max_h {
        h = max_h;
        w = h * sz.x / sz.y;
    }
    ui.add(
        egui::Image::from_texture(egui::load::SizedTexture::from_handle(t))
            .fit_to_exact_size(egui::vec2(w, h)),
    );
}

fn dbf_of(d: &Details) -> Option<&meta::shp::DbfInfo> {
    match d {
        Details::Shapefile(s) => s.dbf.as_ref(),
        Details::Dbf(d) => Some(d),
        _ => None,
    }
}

fn fields_table(ui: &mut Ui, d: &meta::shp::DbfInfo) {
    Grid::new("fields")
        .num_columns(4)
        .striped(true)
        .show(ui, |ui| {
            for h in ["#", "Field", "Type", "Width"] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for (i, f) in d.fields.iter().enumerate() {
                ui.label(RichText::new((i + 1).to_string()).weak());
                ui.label(RichText::new(&f.name).monospace());
                ui.label(meta::shp::field_type_name(f.ftype));
                ui.label(
                    RichText::new(if f.dec > 0 {
                        format!("{}.{}", f.len, f.dec)
                    } else {
                        f.len.to_string()
                    })
                    .weak(),
                );
                ui.end_row();
            }
        });
}

fn num_rows(ui: &mut Ui, s: &meta::stats::NumStats) {
    kv(ui, "Minimum", fmt_num(s.min));
    kv(ui, "Maximum", fmt_num(s.max));
    kv(ui, "Mean", fmt_num(s.mean));
    kv(ui, "Std. deviation", fmt_num(s.std));
    kv(
        ui,
        if s.sampled { "Median (≈)" } else { "Median" },
        fmt_num(s.median),
    );
}

fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "–".into();
    }
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{v:.0}");
    }
    let a = v.abs();
    if a >= 1e6 || a < 1e-3 {
        format!("{v:.4e}")
    } else if a >= 1000.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.4}")
    }
}

/// Attribute tables of a dataset that can be exported to CSV.
fn export_choices(it: &Item, d: &Details) -> Vec<ExportChoice> {
    use meta::export::Source;
    let stem = it
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let side: Vec<PathBuf> = it.sidecars.iter().map(|s| s.path.clone()).collect();
    let cpg =
        || meta::shp::sibling(&it.path, "cpg", &side).and_then(|c| std::fs::read_to_string(c).ok());
    let point = |t: &str| {
        let t = t.to_uppercase();
        t.contains("POINT") && !t.contains("MULTI")
    };
    match d {
        Details::Shapefile(s) => match meta::shp::sibling(&it.path, "dbf", &side) {
            Some(dbf) => vec![ExportChoice {
                label: it.name.clone(),
                src: Source::Dbf {
                    dbf,
                    cpg: cpg(),
                    shp: Some(it.path.clone()),
                },
                xy_ok: point(&s.geom_type),
                default_name: format!("{stem}.csv"),
            }],
            None => vec![],
        },
        Details::Dbf(_) => vec![ExportChoice {
            label: it.name.clone(),
            src: Source::Dbf {
                dbf: it.path.clone(),
                cpg: cpg(),
                shp: None,
            },
            xy_ok: false,
            default_name: format!("{stem}.csv"),
        }],
        Details::GeoPackage(g) => g
            .layers
            .iter()
            .filter(|l| {
                l.data_type == "features" || l.data_type == "attributes" || l.geom_col.is_none()
            })
            .map(|l| ExportChoice {
                label: l.name.clone(),
                src: Source::Gpkg {
                    path: it.path.clone(),
                    layer: l.name.clone(),
                    geom_col: l.geom_col.clone(),
                },
                xy_ok: l.geom_col.is_some() && l.geom_type.as_deref().map(point).unwrap_or(false),
                default_name: format!(
                    "{stem}_{}.csv",
                    l.name
                        .chars()
                        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '_'
                        })
                        .collect::<String>()
                ),
            })
            .collect(),
        Details::GeoJson(g) if !g.fields.is_empty() || g.geom_types.iter().any(|t| point(t)) => {
            vec![ExportChoice {
                label: it.name.clone(),
                src: Source::Rows {
                    names: std::sync::Arc::new(g.field_names()),
                    rows: g.rows.clone(),
                    geoms: g.geoms.clone(),
                },
                xy_ok: !g.geom_types.is_empty() && g.geom_types.iter().all(|t| point(t)),
                default_name: format!("{stem}.csv"),
            }]
        }
        Details::Parquet(pq) => vec![ExportChoice {
            label: it.name.clone(),
            src: Source::Parquet {
                path: it.path.clone(),
                geo: pq
                    .geo
                    .iter()
                    .map(|g| (g.name.clone(), g.encoding.clone()))
                    .collect(),
            },
            xy_ok: pq
                .primary_geo()
                .map(|g| !g.geom_types.is_empty() && g.geom_types.iter().all(|t| point(t)))
                .unwrap_or(false),
            default_name: format!("{stem}.csv"),
        }],
        _ => vec![],
    }
}

fn fmt_secs(s: f64) -> String {
    if s < 1.5 {
        "1 s".into()
    } else if s < 90.0 {
        format!("{:.0} s", s)
    } else if s < 5400.0 {
        format!("{:.0} min", s / 60.0)
    } else {
        format!("{:.1} h", s / 3600.0)
    }
}

/// Code of the rows listing layers inside a dataset (above sidecar indices).
const SUB_BASE: usize = 1_000_000;

#[derive(Clone)]
enum SubTarget {
    GpkgLayer(String),
    Source { file: PathBuf, sub: Option<String> },
    Unavailable,
}

#[derive(Clone)]
struct SubRow {
    /// layer name in the file / project
    name: String,
    label: String,
    detail: String,
    kind: Kind,
    source: String,
    target: SubTarget,
}

enum SubState {
    Loading,
    Ready(Vec<SubRow>),
    Failed(String),
}

/// Rows that can be expanded into their layers / tables.
fn has_subs(it: &Item) -> bool {
    it.sub.is_none()
        && (it.kind == Kind::GeoPackage
            || (it.kind == Kind::Project && meta::project::supported(&scan::ext_of(&it.path))))
}

fn list_subs(p: &Path, kind: Kind) -> Result<Vec<SubRow>, String> {
    if kind == Kind::GeoPackage {
        let g = meta::gpkg::read(p, false)?;
        return Ok(g
            .layers
            .into_iter()
            .map(|l| {
                let (detail, kind) = match l.data_type.as_str() {
                    "features" => (
                        l.geom_type
                            .clone()
                            .unwrap_or_else(|| "features".into())
                            .to_lowercase(),
                        Kind::Vector,
                    ),
                    "tiles" | "2d-gridded-coverage" => ("raster tiles".to_string(), Kind::Raster),
                    _ => ("table".to_string(), Kind::Table),
                };
                SubRow {
                    name: l.name.clone(),
                    label: l.name.clone(),
                    detail,
                    kind,
                    source: String::new(),
                    target: SubTarget::GpkgLayer(l.name),
                }
            })
            .collect());
    }
    let info = meta::project::read(p)?;
    Ok(info
        .layers
        .into_iter()
        .map(|l| {
            let kind = match &l.file {
                Some(f) if f.is_dir() && scan::ext_of(f) == "gdb" => Kind::FileGdb,
                Some(f) => scan::classify(&scan::ext_of(f), false).0,
                None if l.kind.eq_ignore_ascii_case("raster") => Kind::Raster,
                None => Kind::Other,
            };
            let state = match (&l.file, l.exists) {
                (Some(_), true) => String::new(),
                (Some(_), false) => " · missing".into(),
                (None, _) if l.provider.is_empty() => String::new(),
                (None, _) => format!(" · {}", l.provider),
            };
            let label = match &l.group {
                Some(g) => format!("{g} › {}", l.name),
                None => l.name.clone(),
            };
            SubRow {
                name: l.name.clone(),
                label,
                detail: format!("{}{state}", l.kind.to_lowercase()),
                kind,
                source: l.source.clone(),
                target: match (&l.file, l.exists) {
                    (Some(f), true) => SubTarget::Source {
                        file: f.clone(),
                        sub: l.sublayer.clone(),
                    },
                    _ => SubTarget::Unavailable,
                },
            }
        })
        .collect())
}

/// Two-column grid of identify results (at most `max` rows).
fn pick_grid(ui: &mut Ui, id: &str, rows: &[(String, String)], max: usize) {
    Grid::new(id)
        .num_columns(2)
        .spacing([10.0, 2.0])
        .show(ui, |ui| {
            for (k, v) in rows.iter().take(max) {
                ui.label(RichText::new(k).weak().small());
                let v: String = v.chars().take(80).collect();
                ui.label(RichText::new(v).monospace().small());
                ui.end_row();
            }
        });
    if rows.len() > max {
        ui.label(
            RichText::new(format!("… {} more (click to pin)", rows.len() - max))
                .weak()
                .small(),
        );
    }
}

/// Color-scale picker with a gradient swatch for each scale.
fn ramp_combo(ui: &mut Ui, ramp: &mut usize) {
    let swatch = |ui: &mut Ui, i: usize| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(56.0, 10.0), Sense::hover());
        let n = 28;
        for k in 0..n {
            let t = (k as f32 + 0.5) / n as f32;
            let c = if i == 0 {
                crate::render::ramp_by(1, t)
            } else {
                crate::render::ramp_by(i, t)
            };
            let x0 = r.left() + r.width() * k as f32 / n as f32;
            let x1 = r.left() + r.width() * (k + 1) as f32 / n as f32 + 0.5;
            ui.painter().rect_filled(
                egui::Rect::from_min_max(egui::pos2(x0, r.top()), egui::pos2(x1, r.bottom())),
                0.0,
                Color32::from_rgb(c[0], c[1], c[2]),
            );
        }
    };
    egui::ComboBox::from_id_salt("ramp_combo")
        .selected_text(crate::render::RAMPS[(*ramp).min(crate::render::RAMPS.len() - 1)])
        .width(130.0)
        .show_ui(ui, |ui| {
            for (i, name) in crate::render::RAMPS.iter().enumerate() {
                ui.horizontal(|ui| {
                    swatch(ui, i);
                    ui.selectable_value(ramp, i, *name);
                });
            }
        })
        .response
        .on_hover_text("Color scale (Auto: terrain for elevations, red-white-blue for seismic)");
    ui.label(RichText::new("Colors").weak().small());
}

/// Draw a histogram; returns true when "Save figure…" was clicked.
fn histogram(ui: &mut Ui, s: &meta::stats::NumStats) -> bool {
    if s.hist.is_empty() || s.valid == 0 {
        return false;
    }
    ui.add_space(6.0);
    let mut save = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if s.sampled {
                "Histogram (from a random sample)"
            } else {
                "Histogram"
            })
            .strong(),
        );
        save = ui
            .small_button("Save figure…")
            .on_hover_text("Save as PNG or SVG")
            .clicked();
    });
    let w = ui.available_width().min(520.0);
    let h = 130.0;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h + 18.0), Sense::hover());
    let p = ui.painter_at(rect);
    let plot = egui::Rect::from_min_size(rect.min, egui::vec2(w, h));
    let v = ui.visuals();
    p.rect_filled(plot, 3.0, v.extreme_bg_color);
    let maxc = *s.hist.iter().max().unwrap_or(&1) as f32;
    let n = s.hist.len();
    let bw = plot.width() / n as f32;
    let bar = Color32::from_rgb(70, 140, 235);
    for (i, &c) in s.hist.iter().enumerate() {
        let bh = (c as f32 / maxc.max(1.0)) * (h - 6.0);
        let r = egui::Rect::from_min_max(
            egui::pos2(plot.left() + i as f32 * bw + 0.5, plot.bottom() - bh),
            egui::pos2(plot.left() + (i + 1) as f32 * bw - 0.5, plot.bottom()),
        );
        p.rect_filled(r, 0.0, bar);
    }
    let span = (s.max - s.min).max(1e-12);
    let xm = plot.left() + ((s.mean - s.min) / span) as f32 * plot.width();
    p.line_segment(
        [egui::pos2(xm, plot.top()), egui::pos2(xm, plot.bottom())],
        egui::Stroke::new(1.5f32, Color32::from_rgb(220, 60, 60)),
    );
    let font = egui::FontId::proportional(11.0);
    let col = v.weak_text_color();
    p.text(
        egui::pos2(plot.left(), plot.bottom() + 2.0),
        egui::Align2::LEFT_TOP,
        fmt_num(s.min),
        font.clone(),
        col,
    );
    p.text(
        egui::pos2(plot.right(), plot.bottom() + 2.0),
        egui::Align2::RIGHT_TOP,
        fmt_num(s.max),
        font.clone(),
        col,
    );
    p.text(
        egui::pos2(xm, plot.bottom() + 2.0),
        egui::Align2::CENTER_TOP,
        "mean",
        font,
        Color32::from_rgb(220, 60, 60),
    );
    if let Some(pos) = resp.hover_pos() {
        if plot.contains(pos) {
            let i = (((pos.x - plot.left()) / bw) as usize).min(n - 1);
            let a = s.min + span * i as f64 / n as f64;
            let b = s.min + span * (i + 1) as f64 / n as f64;
            resp.on_hover_text(format!(
                "{} – {}: {}",
                fmt_num(a),
                fmt_num(b),
                fmt_int(s.hist[i])
            ));
        }
    }
    save
}

fn pretty_wkt(w: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut inq = false;
    for c in w.chars() {
        match c {
            '"' => {
                inq = !inq;
                out.push(c);
            }
            '[' if !inq => {
                depth += 1;
                out.push(c);
            }
            ']' if !inq => {
                depth = depth.saturating_sub(1);
                out.push(c);
            }
            ',' if !inq => {
                out.push(',');
                // break before nested keywords only
                out.push('\u{0}');
            }
            _ => out.push(c),
        }
    }
    // turn ",KEYWORD[" into newlines with indentation
    let mut res = String::new();
    let mut depth = 0usize;
    let parts: Vec<&str> = out.split('\u{0}').collect();
    for (i, part) in parts.iter().enumerate() {
        let starts_kw = part
            .chars()
            .next()
            .map(|c| c.is_ascii_alphabetic())
            .unwrap_or(false)
            && part.contains('[');
        if i > 0 && starts_kw {
            res.push('\n');
            res.push_str(&"  ".repeat(depth));
        }
        for c in part.chars() {
            match c {
                '[' => depth += 1,
                ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        res.push_str(part);
    }
    let _ = depth;
    res
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.poll_background();
        self.detect_qgis();
        self.detect_apps();
        while let Ok(s) = self.status_rx.try_recv() {
            self.set_status(s);
        }
        while let Ok((p, r)) = self.subs_rx.try_recv() {
            self.subs.insert(
                p,
                match r {
                    Ok(v) => SubState::Ready(v),
                    Err(e) => SubState::Failed(e),
                },
            );
        }
        self.poll_hover();
        self.poll_scan();
        if !self.address_editing {
            // Address bar shows the selected dataset (main file) or the folder.
            let sel: Vec<usize> = self
                .ps
                .view
                .iter()
                .copied()
                .filter(|i| self.ps.selected.contains(i))
                .collect();
            let shown = if let Some((i, si)) = self.ps.sel_sidecar {
                self.ps
                    .items
                    .get(i)
                    .and_then(|it| it.sidecars.get(si))
                    .map(|s| s.path.clone())
            } else if sel.len() == 1 {
                self.ps.items.get(sel[0]).map(|it| it.path.clone())
            } else {
                None
            }
            .or_else(|| self.ps.cur_dir.clone());
            if let Some(p) = shown {
                let s = paths::display(&p);
                if s != self.ps.address {
                    self.ps.address = s;
                }
            }
        }
        self.tree.poll();
        if let Some(d) = self.ps.cur_dir.clone() {
            if !self.ps.loading || self.ps.load_error.is_none() {
                let d = crate::vfs::split(&d).map(|(z, _)| z.parent().map(|p| p.to_path_buf()).unwrap_or(z)).unwrap_or(d);
                self.tree.reveal(&d, ctx, self.settings.show_hidden);
            }
        }
        self.paint_background(ctx);
        let mut actions = Vec::new();
        let style = ctx.style();
        let bar = egui::Frame::side_top_panel(&style).inner_margin(egui::Margin::symmetric(10, 7));
        let side =
            egui::Frame::side_top_panel(&style).inner_margin(egui::Margin::symmetric(10, 10));
        let central = egui::Frame::central_panel(&style)
            .fill(if self.bg_tex.is_some() {
                let op = self.settings.appearance.panel_opacity;
                style
                    .visuals
                    .extreme_bg_color
                    .gamma_multiply((op - 0.08).max(0.3) / (op + 0.1).min(1.0))
            } else {
                style.visuals.extreme_bg_color
            })
            .inner_margin(egui::Margin::symmetric(8, 6));
        self.handle_input(ctx, &mut actions);

        egui::TopBottomPanel::top("toolbar")
            .frame(bar)
            .show(ctx, |ui| {
                self.toolbar(ui, &mut actions);
            });

        egui::TopBottomPanel::bottom("status")
            .frame(bar.inner_margin(egui::Margin::symmetric(12, 4)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let n_ds = self
                        .ps
                        .view
                        .iter()
                        .filter(|&&i| self.ps.items[i].kind.is_gis())
                        .count();
                    ui.label(
                        RichText::new(format!("{} items", fmt_int(self.ps.view.len() as u64)))
                            .small(),
                    );
                    if n_ds > 0 {
                        ui.label(RichText::new(format!("• {n_ds} GIS datasets")).weak());
                    }
                    if !self.ps.selected.is_empty() {
                        ui.label(
                            RichText::new(format!("• {} selected", self.ps.selected.len())).weak(),
                        );
                    }
                    if self.ps.loading {
                        ui.spinner();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let age = ctx.input(|i| i.time) - self.status_time;
                        if !self.status.is_empty() && age < 6.0 {
                            ui.add(
                                Label::new(
                                    RichText::new(&self.status)
                                        .small()
                                        .color(ui.visuals().hyperlink_color),
                                )
                                .truncate(),
                            );
                            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                                6.0 - age,
                            ));
                        }
                    });
                });
            });

        egui::SidePanel::left("sidebar")
            .frame(side)
            .resizable(true)
            .default_width(230.0)
            .min_width(150.0)
            .show(ctx, |ui| self.sidebar(ui, &mut actions));

        egui::SidePanel::right("details")
            .frame(side)
            .resizable(true)
            .default_width(400.0)
            .min_width(260.0)
            .max_width((ctx.content_rect().width() * 0.5).max(300.0))
            .show(ctx, |ui| self.details_panel(ui, &mut actions));

        let mut pane_actions: Vec<(usize, Action)> = Vec::new();
        egui::CentralPanel::default()
            .frame(central)
            .show(ctx, |ui| {
                if self.settings.split {
                    ui.columns(2, |cols| {
                        for (i, col) in cols.iter_mut().enumerate() {
                            self.pane_ui(col, i, &mut pane_actions);
                        }
                    });
                } else {
                    let mut acts = Vec::new();
                    self.file_list(ui, &mut acts);
                    pane_actions.extend(acts.into_iter().map(|a| (self.active, a)));
                }
            });
        self.appearance_window(ctx, &mut actions);
        self.find_window(ctx, &mut actions);
        self.preview_window(ctx);
        self.save_window(ctx);
        self.poll_job();
        self.poll_mosaic();

        for a in actions {
            self.apply(a);
        }
        for (i, a) in pane_actions {
            if i != self.active {
                self.switch_active();
            }
            self.apply(a);
        }
        self.update_details_request();
        self.start_pending_details();
        self.check_drives();
        if std::mem::take(&mut self.rerender_pending) {
            let full = self.vis.as_ref().map(|v| v.full).unwrap_or(false);
            self.rerender_visuals(full);
        }
        if std::mem::take(&mut self.full_pending) {
            self.rerender_visuals(true);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.settings.last_dir = self.ps.cur_dir.as_ref().map(|d| paths::display(d));
        self.settings.other_dir = self.other.cur_dir.as_ref().map(|d| paths::display(d));
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }
}

// ---------------------------------------------------------------- helpers

fn default_dir() -> String {
    if cfg!(windows) {
        std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into())
    } else {
        std::env::var("HOME").unwrap_or_else(|_| "/".into())
    }
}

fn row_menu(
    ui: &mut Ui,
    it: &Item,
    ii: usize,
    qgis_ok: bool,
    avail: &[(crate::apps::ExtApp, bool)],
    actions: &mut Vec<Action>,
) {
    if qgis_ok
        && crate::launch::qgis_can_open(it)
        && ui
            .button("🗺  Open in QGIS")
            .on_hover_text("All selected datasets in one QGIS window")
            .clicked()
    {
        actions.push(Action::OpenSelInQgis);
        ui.close();
    }
    let others: Vec<(crate::apps::ExtApp, bool)> = avail
        .iter()
        .copied()
        .filter(|(a, _)| a.can_open(it))
        .collect();
    if !others.is_empty() {
        ui.menu_button("↗  Open with", |ui| {
            for (a, ok) in others {
                let b = ui.add_enabled(ok, Button::new(a.name()));
                let b = if ok {
                    b
                } else {
                    b.on_disabled_hover_text("Not found: set its path in ☰ › Other GIS")
                };
                if b.clicked() {
                    actions.push(Action::OpenSelWith(a));
                    ui.close();
                }
            }
        });
    }
    if !it.is_dir
        && qgis_ok
        && crate::launch::qgis_default(it)
        && ui.button("↗  Open with default app").clicked()
    {
        actions.push(Action::OpenPath(it.path.clone()));
        ui.close();
    }
    let ext = scan::ext_of(&it.path);
    if matches!(
        ext.as_str(),
        "tif" | "tiff" | "png" | "jpg" | "jpeg" | "bmp" | "gif"
    ) && ui.button("🖼  Set as background").clicked()
    {
        actions.push(Action::SetBackground(it.path.clone()));
        ui.close();
    }
    let opens_in_qgis = !it.is_dir && qgis_ok && crate::launch::qgis_default(it);
    if !opens_in_qgis
        && ui
            .button(if it.is_dir { "📂 Open" } else { "↗ Open" })
            .clicked()
    {
        actions.push(Action::Open(ii));
        ui.close();
    }
    if ui.button("Show in Explorer").clicked() {
        actions.push(Action::ShowInExplorer(it.path.clone()));
        ui.close();
    }
    ui.separator();
    for f in [
        CopyFormat::Native,
        CopyFormat::ForwardSlash,
        CopyFormat::PythonRaw,
        CopyFormat::Quoted,
        CopyFormat::NameOnly,
    ] {
        if ui.button(f.label()).clicked() {
            actions.push(Action::CopySel(f));
            ui.close();
        }
    }
    if !it.sidecars.is_empty()
        && ui
            .button(format!(
                "Copy paths of all {} dataset files",
                it.sidecars.len() + 1
            ))
            .clicked()
    {
        actions.push(Action::CopyDatasetFiles(ii));
        ui.close();
    }
    if it.is_dir {
        ui.separator();
        if ui.button("⭐ Add to favorites").clicked() {
            actions.push(Action::AddFavorite(it.path.clone()));
            ui.close();
        }
    }
}

fn copy_buttons(ui: &mut Ui, actions: &mut Vec<Action>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Copy:").weak());
        for (f, txt, tip) in [
            (CopyFormat::Native, "Path", "Copy path (Ctrl+C)"),
            (
                CopyFormat::ForwardSlash,
                "Path with /",
                "Copy with forward slashes (Ctrl+Shift+C)",
            ),
            (CopyFormat::PythonRaw, "r\"…\"", "Copy as Python raw string"),
            (CopyFormat::Quoted, "\"…\"", "Copy in quotes"),
            (CopyFormat::NameOnly, "Name", "Copy name only"),
        ] {
            if ui.small_button(txt).on_hover_text(tip).clicked() {
                actions.push(Action::CopySel(f));
            }
        }
    });
}

fn show_in_explorer(p: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", p.display()))
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let target = if p.is_dir() {
            p.to_path_buf()
        } else {
            p.parent().map(|x| x.to_path_buf()).unwrap_or_default()
        };
        let _ = crate::launch::open_path(&target);
    }
}

fn path_line(ui: &mut Ui, p: &Path) {
    ui.add(Label::new(RichText::new(paths::display(p)).monospace().size(12.0)).wrap());
}

fn kv(ui: &mut Ui, k: &str, v: impl Into<String>) {
    ui.label(RichText::new(k).weak());
    ui.add(Label::new(v.into()).wrap());
    ui.end_row();
}

fn crs_rows(ui: &mut Ui, c: Option<&meta::crs::CrsInfo>) {
    if let Some(c) = c {
        kv(ui, "CRS", c.name.clone());
        if let Some(e) = c.epsg {
            let t = if c.epsg_inferred {
                format!("{e}  (inferred from name)")
            } else {
                e.to_string()
            };
            kv(ui, "EPSG", t);
        }
    }
}

fn extent_rows(ui: &mut Ui, b: [f64; 4]) {
    kv(
        ui,
        "X min … max",
        format!("{} … {}", fmt_coord(b[0]), fmt_coord(b[2])),
    );
    kv(
        ui,
        "Y min … max",
        format!("{} … {}", fmt_coord(b[1]), fmt_coord(b[3])),
    );
}

fn grid_table(ui: &mut Ui, id: &str, headers: &[String], rows: &[Vec<String>], max_h: f32) {
    ScrollArea::both()
        .id_salt(id)
        .max_height(max_h)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            Grid::new(id)
                .striped(true)
                .min_col_width(30.0)
                .show(ui, |ui| {
                    for h in headers {
                        ui.label(RichText::new(h).strong());
                    }
                    ui.end_row();
                    for r in rows {
                        for c in r {
                            let s: String = if c.chars().count() > 60 {
                                c.chars().take(57).chain("…".chars()).collect()
                            } else {
                                c.clone()
                            };
                            ui.add(Label::new(s).wrap_mode(TextWrapMode::Extend));
                        }
                        ui.end_row();
                    }
                });
        });
}

fn mono_block(ui: &mut Ui, id: &str, text: &str, h: f32) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ScrollArea::both()
            .id_salt(id)
            .max_height(h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.add(
                    Label::new(RichText::new(text).monospace().size(12.0))
                        .wrap_mode(TextWrapMode::Extend),
                );
            });
    });
}

fn fmt_int(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn fmt_coord(v: f64) -> String {
    if !v.is_finite() {
        return "–".into();
    }
    if v.abs() >= 1000.0 {
        format!("{v:.2}")
    } else if v.abs() >= 1.0 {
        format!("{v:.4}")
    } else {
        format!("{v:.6}")
    }
}

/// Archive members above this size are not extracted just for a hover tooltip.
const HOVER_ZIP_MAX: u64 = 64 << 20;

/// Read the details of an item, extracting it first when it is inside a zip archive.
/// Returns the item as read (the extracted copy, if any) with its details.
fn load_prepared(item: &Item, max_zip: u64) -> (Item, Details) {
    use crate::vfs::Prepared;
    if item.size > max_zip && crate::vfs::inside(&item.path) {
        return (item.clone(), Details::None);
    }
    match crate::vfs::prepare(item) {
        Prepared::Plain => (item.clone(), meta::load(item)),
        Prepared::Real(r) => {
            let d = meta::load(&r);
            (r, d)
        }
        Prepared::Folder(f) => (item.clone(), Details::Folder(f)),
        Prepared::Err(e) => (item.clone(), Details::Error(e)),
    }
}

/// Info rows of a mosaic: grid, NoData, how the sources are placed, the sources.
fn mosaic_info_rows(ui: &mut Ui, m: &geoformats::mosaic::Mosaic) {
    kv(ui, "Size", format!("{} × {} cells", fmt_int(m.width as u64), fmt_int(m.height as u64)));
    kv(ui, "Data type", m.data_type.clone());
    kv(ui, "NoData", format!("{}", m.nodata));
    kv(ui, "Pixel size", format!("{} × {}", fmt_coord(m.res_x), fmt_coord(m.res_y)));
    kv(ui, "Upper-left corner", format!("{}, {}", fmt_coord(m.x0), fmt_coord(m.y1)));
    kv(
        ui,
        "Grid",
        if m.aligned {
            "sources already on one grid: pixels are used as they are".to_string()
        } else {
            "sources on different grids: placed on a grid aligned to multiples of the pixel size and resampled (bilinear)".to_string()
        },
    );
    kv(ui, "Overlaps", "the later source (name order) wins; NoData never hides data");
    kv(ui, "Sources", fmt_int(m.sources.len() as u64));
    for s in m.sources.iter().take(60) {
        kv(
            ui,
            "",
            format!(
                "{} · {} × {}",
                s.path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
                s.width,
                s.height
            ),
        );
    }
    if m.sources.len() > 60 {
        kv(ui, "", format!("… and {} more", m.sources.len() - 60));
    }
    if !m.skipped.is_empty() {
        kv(ui, "Left out", fmt_int(m.skipped.len() as u64));
        for (p, why) in m.skipped.iter().take(30) {
            kv(
                ui,
                "",
                format!(
                    "{}: {why}",
                    p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                ),
            );
        }
    }
}

fn mosaic_button(
    ui: &mut Ui,
    dir: &Path,
    items: Vec<Item>,
    busy: bool,
    which: &str,
    actions: &mut Vec<Action>,
) {
    let n = items.len();
    let b = ui
        .add_enabled(
            !busy,
            Button::new(format!("⊞ Mosaic the {n} GeoTIFFs {which}")),
        )
        .on_hover_text(
            "A virtual mosaic: one raster made of these, without writing any file. \
             It appears in the list; preview, statistics and QGIS work on it. \
             Save it as VRT or GeoTIFF only if you want to keep it.",
        );
    if b.clicked() {
        actions.push(Action::MakeMosaic(dir.to_path_buf(), items));
    }
}
