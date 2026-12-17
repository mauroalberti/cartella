//! Folder tree for the sidebar (Explorer style): lazy, background-loaded, follows the
//! current folder and keeps UNC paths as they are.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

use egui::{Color32, RichText, Sense, Ui};

use crate::scan::Kind;

/// Normalized key: no trailing separator, case-insensitive on Windows.
pub fn key(p: &Path) -> String {
    let s = p.to_string_lossy();
    let t = s.trim_end_matches(['\\', '/']);
    let t = if t.is_empty() || (t.len() == 2 && t.ends_with(':')) {
        s.as_ref()
    } else {
        t
    };
    if cfg!(windows) {
        t.to_lowercase()
    } else {
        t.to_string()
    }
}

#[derive(Default)]
struct Node {
    children: Option<Vec<(String, PathBuf, bool)>>, // name, path, is .gdb
    loading: bool,
    error: Option<String>,
}

pub struct Tree {
    nodes: HashMap<String, Node>,
    expanded: HashSet<String>,
    tx: Sender<(String, Result<Vec<(String, PathBuf, bool)>, String>)>,
    rx: Receiver<(String, Result<Vec<(String, PathBuf, bool)>, String>)>,
    revealed: Option<String>,
    scroll_to: Option<String>,
    /// Navigation started from the tree itself: don't scroll it under the mouse.
    no_scroll: bool,
}

pub enum TreeAction {
    Navigate(PathBuf),
    AddFavorite(PathBuf),
    CopyPath(PathBuf),
}

impl Tree {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            nodes: HashMap::new(),
            expanded: HashSet::new(),
            tx,
            rx,
            revealed: None,
            scroll_to: None,
            no_scroll: false,
        }
    }

    fn request(&mut self, p: &Path, ctx: &egui::Context, show_hidden: bool) {
        let k = key(p);
        let n = self.nodes.entry(k.clone()).or_default();
        if n.loading || n.children.is_some() {
            return;
        }
        n.loading = true;
        let (tx, ctx, p) = (self.tx.clone(), ctx.clone(), p.to_path_buf());
        std::thread::spawn(move || {
            let r = std::fs::read_dir(&p).map_err(|e| e.to_string()).map(|rd| {
                let mut v: Vec<(String, PathBuf, bool)> = rd
                    .flatten()
                    .take(20_000)
                    .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                    .filter_map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        let md = e.metadata().ok();
                        if !show_hidden && crate::scan::is_hidden(&name, md.as_ref()) {
                            return None;
                        }
                        let gdb = name.to_lowercase().ends_with(".gdb");
                        Some((name, e.path(), gdb))
                    })
                    .collect();
                v.sort_by(|a, b| crate::paths::natural_cmp(&a.0, &b.0));
                v
            });
            let _ = tx.send((k, r));
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self) {
        while let Ok((k, r)) = self.rx.try_recv() {
            let n = self.nodes.entry(k).or_default();
            n.loading = false;
            match r {
                Ok(c) => n.children = Some(c),
                Err(e) => {
                    n.children = Some(vec![]);
                    n.error = Some(e);
                }
            }
        }
    }

    /// Forget the children of a folder (F5).
    pub fn invalidate(&mut self, p: &Path) {
        if let Some(n) = self.nodes.get_mut(&key(p)) {
            if !n.loading {
                n.children = None;
                n.error = None;
            }
        }
    }

    pub fn clear(&mut self) {
        self.nodes.retain(|_, n| n.loading);
    }

    /// Expand all ancestors of `cur` and load what is needed to show it.
    pub fn reveal(&mut self, cur: &Path, ctx: &egui::Context, show_hidden: bool) {
        let k = key(cur);
        if self.revealed.as_deref() == Some(k.as_str()) {
            return;
        }
        self.revealed = Some(k.clone());
        let anc: Vec<PathBuf> = cur.ancestors().skip(1).map(|a| a.to_path_buf()).collect();
        for a in anc {
            if a.as_os_str().is_empty() {
                continue;
            }
            self.expanded.insert(key(&a));
            self.request(&a, ctx, show_hidden);
        }
        if std::mem::take(&mut self.no_scroll) {
            self.scroll_to = None;
        } else {
            self.scroll_to = Some(k);
        }
    }

    /// Draw the tree. `roots`: (label, path).
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        roots: &[(String, PathBuf)],
        cur: Option<&Path>,
        show_hidden: bool,
        out: &mut Vec<TreeAction>,
    ) {
        let cur_key = cur.map(key);
        let ctx = ui.ctx().clone();
        for (label, p) in roots {
            self.node_ui(
                ui,
                label,
                p,
                false,
                0,
                cur_key.as_deref(),
                &ctx,
                show_hidden,
                out,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn node_ui(
        &mut self,
        ui: &mut Ui,
        label: &str,
        p: &Path,
        gdb: bool,
        depth: usize,
        cur: Option<&str>,
        ctx: &egui::Context,
        show_hidden: bool,
        out: &mut Vec<TreeAction>,
    ) {
        let k = key(p);
        let open = self.expanded.contains(&k);
        let (has_children, loading, error) = match self.nodes.get(&k) {
            Some(n) => (
                n.children.as_ref().map(|c| !c.is_empty()).unwrap_or(true),
                n.loading,
                n.error.clone(),
            ),
            None => (true, false, None),
        };
        let is_cur = cur == Some(k.as_str());
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, row_h), Sense::click());
        let vis = ui.visuals().clone();
        let painter = ui.painter_at(rect);
        if is_cur {
            painter.rect_filled(rect, 5.0, vis.selection.bg_fill);
        } else if resp.hovered() {
            painter.rect_filled(rect, 5.0, vis.widgets.hovered.weak_bg_fill);
        }
        let x0 = rect.left() + 4.0 + depth as f32 * 14.0;
        // expander
        let tri = egui::Rect::from_min_size(egui::pos2(x0, rect.top()), egui::vec2(14.0, row_h));
        let tri_resp = ui.interact(tri, ui.id().with(("tree_tri", &k)), Sense::click());
        if has_children && !gdb {
            let m = tri.center();
            let c = if tri_resp.hovered() {
                vis.strong_text_color()
            } else {
                vis.weak_text_color()
            };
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
            painter.add(egui::Shape::convex_polygon(pts, c, egui::Stroke::NONE));
        }
        let icon_r = egui::Rect::from_min_size(
            egui::pos2(x0 + 16.0, rect.center().y - 7.5),
            egui::vec2(15.0, 15.0),
        );
        crate::icons::paint(ui, icon_r, if gdb { Kind::FileGdb } else { Kind::Folder });
        let text_color = if is_cur {
            vis.strong_text_color()
        } else {
            vis.text_color()
        };
        let font = egui::TextStyle::Body.resolve(ui.style());
        let galley = painter.layout_no_wrap(label.to_string(), font, text_color);
        let ty = rect.center().y - galley.size().y / 2.0;
        painter.galley(egui::pos2(x0 + 38.0, ty), galley, text_color);
        if loading && open {
            painter.text(
                egui::pos2(rect.right() - 4.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                "…",
                egui::FontId::proportional(12.0),
                vis.weak_text_color(),
            );
        }

        if self.scroll_to.as_deref() == Some(k.as_str()) {
            resp.scroll_to_me(Some(egui::Align::Center));
            self.scroll_to = None;
        }
        let resp = match &error {
            Some(e) => resp.on_hover_text(RichText::new(e).color(Color32::from_rgb(220, 120, 60))),
            None => resp.on_hover_text(p.to_string_lossy()),
        };
        if tri_resp.clicked() && has_children && !gdb {
            if open {
                self.expanded.remove(&k);
            } else {
                self.expanded.insert(k.clone());
                self.request(p, ctx, show_hidden);
            }
        } else if resp.clicked() {
            // Click: open the folder in the list and show its subfolders in the tree.
            // A second click on the current, already expanded folder collapses it.
            out.push(TreeAction::Navigate(p.to_path_buf()));
            self.no_scroll = true;
            if !gdb {
                if open && is_cur {
                    self.expanded.remove(&k);
                } else {
                    self.expanded.insert(k.clone());
                    self.request(p, ctx, show_hidden);
                }
            }
        }
        let pp = p.to_path_buf();
        resp.context_menu(|ui| {
            if ui.button("Open").clicked() {
                out.push(TreeAction::Navigate(pp.clone()));
                ui.close();
            }
            if ui.button("Copy path").clicked() {
                out.push(TreeAction::CopyPath(pp.clone()));
                ui.close();
            }
            if ui.button("⭐ Add to favorites").clicked() {
                out.push(TreeAction::AddFavorite(pp.clone()));
                ui.close();
            }
        });

        if open && !gdb {
            if self
                .nodes
                .get(&k)
                .map(|n| n.children.is_none() && !n.loading)
                .unwrap_or(true)
            {
                self.request(p, ctx, show_hidden);
            }
            let children = self
                .nodes
                .get(&k)
                .and_then(|n| n.children.clone())
                .unwrap_or_default();
            for (name, cp, g) in children {
                self.node_ui(ui, &name, &cp, g, depth + 1, cur, ctx, show_hidden, out);
            }
        }
    }
}

/// Root of a path: drive (`C:\`), UNC share (`\\server\share`) or `/`.
pub fn root_of(p: &Path) -> PathBuf {
    p.ancestors()
        .last()
        .map(|a| a.to_path_buf())
        .unwrap_or_else(|| p.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys() {
        assert_eq!(key(Path::new("/data/x/")), "/data/x");
        assert_eq!(key(Path::new("/")), "/");
        assert_eq!(root_of(Path::new("/data/x")), PathBuf::from("/"));
    }
}
