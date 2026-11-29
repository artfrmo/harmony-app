//! Storage module: WizTree-style disk usage analysis — fast parallel scan, treemap,
//! biggest folders/files and a file-type breakdown.

mod scan;
mod treemap;

use super::{Cx, Module};
use crate::kit::notify::Kind;
use crate::kit::theme::{icon, sb, *};
use crate::kit::widgets::*;
use crate::kit::win::{pick_folder, show_in_explorer};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use scan::{Dir, Progress, ScanResult};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const SRC: &str = "Storage";

#[derive(Serialize, Deserialize, Clone)]
struct Summary {
    path: String,
    size: u64,
    files: u64,
    secs: f32,
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
struct Settings {
    last: Option<Summary>,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Folders,
    Files,
    Types,
}

enum Action {
    Enter(Vec<usize>),
    Up,
    Menu(String),
}

struct Running {
    progress: Arc<Progress>,
    rx: Receiver<ScanResult>,
    started: Instant,
    path: String,
}

#[derive(Clone)]
struct Hit {
    rect: Rect,
    name: String,
    size: u64,
    path: String,
    nav: Option<Vec<usize>>,
}

pub struct Storage {
    s: Settings,
    drives: Vec<scan::Drive>,
    drives_at: Option<Instant>,
    running: Option<Running>,
    result: Option<ScanResult>,
    nav: Vec<usize>,
    tab: Tab,
    menu_path: Option<String>,
    pending_scan: Option<String>,
}

// ------------------------------------------------------------------ file categories

const CATEGORIES: &[(&str, Color32, &[&str])] = &[
    ("Video", Color32::from_rgb(139, 92, 246), &["mp4", "mkv", "avi", "mov", "wmv", "webm", "m4v", "ts", "flv", "mpg", "mpeg"]),
    ("Audio", Color32::from_rgb(236, 72, 153), &["mp3", "flac", "wav", "aac", "ogg", "m4a", "wma", "opus", "aiff"]),
    ("Images", Color32::from_rgb(34, 211, 238), &["jpg", "jpeg", "png", "gif", "bmp", "webp", "tif", "tiff", "psd", "raw", "heic", "svg", "ico", "dng", "cr2", "nef", "arw"]),
    ("Archives", Color32::from_rgb(245, 158, 11), &["zip", "rar", "7z", "tar", "gz", "xz", "bz2", "iso", "cab", "zst", "img", "vhd", "vhdx"]),
    ("Programs", Color32::from_rgb(59, 110, 246), &["exe", "dll", "sys", "msi", "msp", "drv", "ocx", "cpl", "mui"]),
    ("Code & dev", Color32::from_rgb(52, 211, 153), &["rs", "js", "ts", "tsx", "jsx", "py", "c", "cpp", "h", "hpp", "cs", "java", "go", "json", "xml", "html", "css", "lock", "pdb", "obj", "lib", "o", "rlib", "rmeta", "pch", "ipch", "class", "jar", "node", "wasm"]),
    ("Documents", Color32::from_rgb(248, 113, 113), &["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md", "rtf", "odt", "csv", "epub"]),
    ("Game data", Color32::from_rgb(163, 230, 53), &["pak", "vpk", "bundle", "assets", "upk", "uasset", "ubulk", "forge", "big", "wad", "bsa", "ba2", "arc", "rpf", "cas", "sb", "toc"]),
];
const OTHER: Color32 = Color32::from_rgb(100, 116, 139);

fn ext_of(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => name[i + 1..].to_lowercase(),
        _ => String::new(),
    }
}

fn category_color(ext: &str) -> Color32 {
    CATEGORIES.iter().find(|(_, _, exts)| exts.contains(&ext)).map(|(_, c, _)| *c).unwrap_or(OTHER)
}

fn join(base: &str, name: &str) -> String {
    if base.ends_with('\\') { format!("{base}{name}") } else { format!("{base}\\{name}") }
}

fn dir_at<'a>(root: &'a Dir, nav: &[usize]) -> &'a Dir {
    let mut d = root;
    for &i in nav {
        match d.dirs.get(i) {
            Some(c) => d = c,
            None => break,
        }
    }
    d
}

fn path_at(res: &ScanResult, nav: &[usize]) -> String {
    let mut p = res.root_path.clone();
    let mut d = &res.root;
    for &i in nav {
        if let Some(c) = d.dirs.get(i) {
            p = join(&p, &c.name);
            d = c;
        }
    }
    p
}

// ------------------------------------------------------------------ treemap drawing

enum Item {
    Dir(usize),
    File(usize),
    Rest(u64),
}

/// Children of `dir`, largest first, with the long tail folded into one "Rest" item.
fn items(dir: &Dir, max: usize) -> Vec<(Item, u64)> {
    let mut v: Vec<(Item, u64)> = Vec::with_capacity(max + 1);
    let (mut a, mut b) = (0usize, 0usize);
    let min = (dir.size as f64 * 0.0004) as u64;
    while v.len() < max {
        let ds = dir.dirs.get(a).map(|d| d.size);
        let fs = dir.files.get(b).map(|f| f.size);
        let (item, size) = match (ds, fs) {
            (Some(d), Some(f)) if d >= f => (Item::Dir(a), d),
            (Some(_), Some(f)) => (Item::File(b), f),
            (Some(d), None) => (Item::Dir(a), d),
            (None, Some(f)) => (Item::File(b), f),
            (None, None) => break,
        };
        if size == 0 || size < min {
            break;
        }
        match item {
            Item::Dir(_) => a += 1,
            _ => b += 1,
        }
        v.push((item, size));
    }
    let shown: u64 = v.iter().map(|(_, s)| *s).sum();
    if dir.size > shown {
        v.push((Item::Rest(dir.size - shown), dir.size - shown));
    }
    v
}

#[allow(clippy::too_many_arguments)]
fn draw_level(p: &egui::Painter, rect: Rect, dir: &Dir, nav: &[usize], path: &str, depth: u32, hits: &mut Vec<Hit>) {
    let list = items(dir, match depth { 0 => 400, 1 => 160, _ => 60 });
    let sizes: Vec<f64> = list.iter().map(|(_, s)| *s as f64).collect();
    let rects = treemap::squarify(&sizes, rect);
    for ((item, size), r) in list.iter().zip(rects) {
        let r = r.shrink(if depth == 0 { 1.5 } else { 1.0 });
        if r.width() < 2.0 || r.height() < 2.0 {
            continue;
        }
        match item {
            Item::Dir(i) => {
                let d = &dir.dirs[*i];
                let mut child_nav = nav.to_vec();
                child_nav.push(*i);
                let child_path = join(path, &d.name);
                let base = [Color32::from_rgb(20, 31, 60), Color32::from_rgb(27, 40, 77), Color32::from_rgb(34, 50, 94), Color32::from_rgb(41, 60, 110), Color32::from_rgb(48, 70, 124)][(depth as usize).min(4)];
                p.rect_filled(r, CornerRadius::same(if depth == 0 { 6 } else { 3 }), base);
                hits.push(Hit { rect: r, name: d.name.to_string(), size: *size, path: child_path.clone(), nav: Some(child_nav.clone()) });
                let header = 18.0;
                if r.width() > 50.0 && r.height() > 18.0 {
                    let clip = p.with_clip_rect(r.shrink(2.0));
                    clip.text(
                        pos2(r.left() + 6.0, r.top() + 3.0),
                        Align2::LEFT_TOP,
                        format!("{}  {}", d.name, fmt_bytes(*size)),
                        FontId::new(11.5, semibold()),
                        if depth == 0 { TEXT_STRONG } else { TEXT },
                    );
                }
                if depth < 4 && r.width() > 36.0 && r.height() > header + 16.0 {
                    let inner = Rect::from_min_max(pos2(r.left() + 3.0, r.top() + header + 2.0), pos2(r.right() - 3.0, r.bottom() - 3.0));
                    draw_level(p, inner, d, &child_nav, &child_path, depth + 1, hits);
                }
            }
            Item::File(i) => {
                let f = &dir.files[*i];
                let col = category_color(&ext_of(&f.name));
                let col = col.gamma_multiply(if depth == 0 { 0.9 } else { 0.8 });
                p.rect_filled(r, CornerRadius::same(3), col);
                // soft highlight on top edge for depth
                p.rect_filled(Rect::from_min_max(r.min, pos2(r.right(), r.top() + (r.height() * 0.35).min(10.0))), CornerRadius::same(3), Color32::from_white_alpha(14));
                if r.width() > 54.0 && r.height() > 16.0 {
                    p.with_clip_rect(r.shrink(2.0)).text(
                        pos2(r.left() + 5.0, r.top() + 3.0),
                        Align2::LEFT_TOP,
                        f.name.to_string(),
                        FontId::proportional(11.0),
                        Color32::from_rgb(10, 14, 28),
                    );
                }
                hits.push(Hit { rect: r, name: f.name.to_string(), size: *size, path: join(path, &f.name), nav: None });
            }
            Item::Rest(n) => {
                p.rect_filled(r, CornerRadius::same(3), SURFACE_2);
                if r.width() > 70.0 && r.height() > 16.0 {
                    p.with_clip_rect(r.shrink(2.0)).text(pos2(r.left() + 5.0, r.top() + 3.0), Align2::LEFT_TOP, "Small items", FontId::proportional(11.0), MUTED);
                }
                hits.push(Hit { rect: r, name: "Small items".into(), size: *n, path: path.to_string(), nav: None });
            }
        }
    }
}

// ------------------------------------------------------------------ list rows

fn row(ui: &mut Ui, ic: &str, ic_color: Color32, name: &str, sub: Option<&str>, size: u64, frac: f32, bar_color: Color32) -> egui::Response {
    let h = if sub.is_some() { 42.0 } else { 34.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    let p = ui.painter_at(r);
    if resp.hovered() {
        p.rect_filled(r, CornerRadius::same(8), SURFACE_2);
    }
    p.text(pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, ic, FontId::proportional(14.0), ic_color);
    let size_txt = fmt_bytes(size);
    p.text(pos2(r.right() - 10.0, r.top() + if sub.is_some() { 13.0 } else { r.height() / 2.0 - 3.0 }), Align2::RIGHT_CENTER, &size_txt, FontId::new(13.0, semibold()), TEXT_STRONG);
    let name_clip = p.with_clip_rect(Rect::from_min_max(r.min, pos2(r.right() - 90.0, r.bottom())));
    name_clip.text(pos2(r.left() + 34.0, r.top() + 13.0), Align2::LEFT_CENTER, name, FontId::proportional(13.5), TEXT);
    if let Some(s) = sub {
        name_clip.text(pos2(r.left() + 34.0, r.top() + 30.0), Align2::LEFT_CENTER, s, FontId::proportional(11.5), MUTED);
    }
    // share bar
    let bar = Rect::from_min_size(pos2(r.right() - 80.0, r.bottom() - if sub.is_some() { 14.0 } else { 9.0 }), vec2(70.0, 4.0));
    p.rect_filled(bar, CornerRadius::same(2), SURFACE_3);
    let mut fill = bar;
    fill.set_width((bar.width() * frac.clamp(0.0, 1.0)).max(2.0));
    p.rect_filled(fill, CornerRadius::same(2), bar_color);
    resp
}

impl Storage {
    pub fn new() -> Self {
        Self {
            s: Settings::default(),
            drives: Vec::new(),
            drives_at: None,
            running: None,
            result: None,
            nav: Vec::new(),
            tab: Tab::Folders,
            menu_path: None,
            pending_scan: None,
        }
    }

    fn start_scan(&mut self, path: String, cx: &mut Cx) {
        if self.running.is_some() {
            return;
        }
        self.result = None;
        self.nav.clear();
        let progress = Arc::new(Progress::default());
        let (tx, rx) = mpsc::channel();
        let p2 = progress.clone();
        let ctx = cx.ctx.clone();
        let root = path.clone();
        std::thread::Builder::new()
            .name("storage-scan".into())
            .spawn(move || {
                let res = scan::scan(&root, &p2);
                let _ = tx.send(res);
                ctx.request_repaint();
            })
            .expect("spawn scan");
        cx.notes.log(SRC, Kind::Info, format!("Analyzing {path}…"));
        self.running = Some(Running { progress, rx, started: Instant::now(), path });
    }

    fn drives_view(&mut self, ui: &mut Ui, cx: &mut Cx) {
        if self.drives_at.is_none_or(|t| t.elapsed() > Duration::from_secs(15)) {
            self.drives = scan::drives();
            self.drives_at = Some(Instant::now());
        }
        section(ui, "Drives");
        let mut start = None;
        for d in &self.drives {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    avatar(ui, 44.0, icon::DRIVE, SURFACE_2, PRIMARY_LIGHT);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.label(sb(format!("{} ({})", d.label, d.root.trim_end_matches('\\')), 15.5).color(TEXT_STRONG));
                        let used = d.total - d.free;
                        let frac = used as f32 / d.total as f32;
                        bar(ui, 280.0, frac, if frac > 0.9 { RED } else if frac > 0.75 { AMBER } else { PRIMARY });
                        ui.label(RichText::new(format!("{} free of {}", fmt_bytes(d.free), fmt_bytes(d.total))).size(12.5).color(MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button(ui, &format!("{}   Analyze", icon::CHART)).clicked() {
                            start = Some(d.root.clone());
                        }
                    });
                });
            });
            ui.add_space(2.0);
        }
        if let Some(p) = start {
            self.start_scan(p, cx);
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(format!(
                "{}  Scans use every CPU core. Some system folders need administrator rights — run Harmony as administrator for complete numbers.",
                icon::INFO
            ))
            .size(12.5)
            .color(MUTED),
        );
    }

    fn progress_view(&mut self, ui: &mut Ui) {
        let Some(r) = &self.running else { return };
        let p = &r.progress;
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(26.0).color(PRIMARY_LIGHT));
                ui.vertical(|ui| {
                    ui.label(sb(format!("Analyzing {}", r.path), 18.0).color(TEXT_STRONG));
                    let cur = p.current.lock().map(|c| c.clone()).unwrap_or_default();
                    ui.add(egui::Label::new(RichText::new(cur).size(12.0).color(MUTED)).truncate());
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ghost_button(ui, &format!("{}   Stop", icon::STOP)).clicked() {
                        p.cancel.store(true, Relaxed);
                    }
                });
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                stat(ui, "Size found", &fmt_bytes(p.bytes.load(Relaxed)), TEXT_STRONG);
                ui.add_space(24.0);
                stat(ui, "Files", &fmt_count(p.files.load(Relaxed)), TEXT_STRONG);
                ui.add_space(24.0);
                stat(ui, "Folders", &fmt_count(p.dirs.load(Relaxed)), TEXT_STRONG);
                ui.add_space(24.0);
                stat(ui, "Time", &format!("{:.1}s", r.started.elapsed().as_secs_f32()), PRIMARY_LIGHT);
            });
        });
    }

    fn results_view(&mut self, ui: &mut Ui, cx: &mut Cx) {
        let Some(res) = &self.result else { return };
        let mut action: Option<Action> = None;
        let cur = dir_at(&res.root, &self.nav);
        let cur_path = path_at(res, &self.nav);

        // ---- breadcrumb + summary
        ui.horizontal(|ui| {
            if ui.add_enabled_ui(!self.nav.is_empty(), |ui| small_icon_button(ui, icon::UP, "Up one level")).inner.clicked() {
                action = Some(Action::Up);
            }
            let mut crumbs: Vec<(String, Vec<usize>)> = vec![(res.root_path.trim_end_matches('\\').to_string(), vec![])];
            let mut d = &res.root;
            for (k, &i) in self.nav.iter().enumerate() {
                if let Some(c) = d.dirs.get(i) {
                    crumbs.push((c.name.to_string(), self.nav[..=k].to_vec()));
                    d = c;
                }
            }
            let n = crumbs.len();
            // keep the breadcrumb short
            let skip = n.saturating_sub(5);
            if skip > 0 {
                ui.label(RichText::new("…  ›").color(MUTED));
            }
            for (k, (name, nav)) in crumbs.into_iter().enumerate().skip(skip) {
                let last = k == n - 1;
                let txt = if last { sb(&name, 14.0).color(TEXT_STRONG) } else { RichText::new(&name).color(PRIMARY_LIGHT) };
                if ui.add(egui::Button::new(txt).frame(false)).clicked() && !last {
                    action = Some(Action::Enter(nav));
                }
                if !last {
                    ui.label(RichText::new("›").color(MUTED));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if res.denied > 0 {
                    ui.label(RichText::new(icon::WARNING).color(AMBER)).on_hover_text(format!(
                        "{} folders couldn't be read (access denied). Run Harmony as administrator for complete results.",
                        fmt_count(res.denied)
                    ));
                }
                ui.label(
                    RichText::new(format!(
                        "{} · {} files · scanned in {:.1}s{}",
                        fmt_bytes(cur.size),
                        fmt_count(cur.file_count),
                        res.elapsed.as_secs_f32(),
                        if res.cancelled { " (stopped early)" } else { "" }
                    ))
                    .color(MUTED),
                );
            });
        });
        ui.add_space(6.0);

        // ---- split: list | treemap
        let area = ui.available_rect_before_wrap();
        let list_w = (area.width() * 0.38).clamp(300.0, 460.0);
        let left = Rect::from_min_max(area.min, pos2(area.left() + list_w, area.bottom()));
        let right = Rect::from_min_max(pos2(area.left() + list_w + 12.0, area.top()), area.max);
        ui.allocate_rect(area, Sense::hover());

        // left: tabs + list
        ui.scope_builder(UiBuilder::new().max_rect(left), |ui| {
            card_frame().inner_margin(Margin::same(8)).show(ui, |ui| {
                ui.set_min_size(vec2(left.width() - 18.0, left.height() - 18.0));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (t, ic, label) in [(Tab::Folders, icon::FOLDER, "Folders"), (Tab::Files, icon::FILE, "Largest files"), (Tab::Types, icon::TAG, "File types")] {
                        let sel = self.tab == t;
                        let b = egui::Button::new(RichText::new(format!("{ic}  {label}")).size(13.0).color(if sel { TEXT_STRONG } else { MUTED }))
                            .fill(if sel { PRIMARY } else { Color32::TRANSPARENT })
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(8));
                        if ui.add(b).clicked() {
                            self.tab = t;
                        }
                    }
                });
                ui.add_space(4.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.tab {
                    Tab::Folders => {
                        let total = cur.size.max(1) as f32;
                        for (i, d) in cur.dirs.iter().enumerate().take(500) {
                            let resp = row(ui, icon::FOLDER, AMBER, &d.name, None, d.size, d.size as f32 / total, PRIMARY);
                            if resp.clicked() {
                                let mut n = self.nav.clone();
                                n.push(i);
                                action = Some(Action::Enter(n));
                            }
                            if resp.secondary_clicked() {
                                action = Some(Action::Menu(join(&cur_path, &d.name)));
                            }
                        }
                        for f in cur.files.iter().take(500) {
                            let c = category_color(&ext_of(&f.name));
                            let resp = row(ui, icon::FILE, c, &f.name, None, f.size, f.size as f32 / total, c);
                            if resp.secondary_clicked() || resp.double_clicked() {
                                action = Some(Action::Menu(join(&cur_path, &f.name)));
                            }
                        }
                        if cur.dirs.is_empty() && cur.files.is_empty() {
                            ui.label(RichText::new("This folder is empty (or couldn't be read).").color(MUTED));
                        }
                    }
                    Tab::Files => {
                        let top = res.largest.first().map(|(_, s)| *s).unwrap_or(1).max(1) as f32;
                        for (path, size) in res.largest.iter().take(300) {
                            let (dir, name) = path.rsplit_once('\\').unwrap_or(("", path));
                            let c = category_color(&ext_of(name));
                            let resp = row(ui, icon::FILE, c, name, Some(dir), *size, *size as f32 / top, c);
                            if resp.clicked() || resp.secondary_clicked() {
                                action = Some(Action::Menu(path.clone()));
                            }
                        }
                    }
                    Tab::Types => {
                        let total = res.root.size.max(1) as f32;
                        for t in res.types.iter().take(300) {
                            let c = category_color(&t.ext);
                            let label = if t.ext.is_empty() { "(no extension)".to_string() } else { format!(".{}", t.ext) };
                            let sub = format!("{} files", fmt_count(t.count));
                            row(ui, "■", c, &label, Some(&sub), t.bytes, t.bytes as f32 / total, c);
                        }
                    }
                });
            });
        });

        // right: treemap + legend
        let legend_h = 26.0;
        let map_rect = Rect::from_min_max(right.min, pos2(right.right(), right.bottom() - legend_h - 6.0));
        let painter = ui.painter_at(map_rect);
        painter.rect_filled(map_rect, CornerRadius::same(10), Color32::from_rgb(11, 17, 34));
        painter.rect_stroke(map_rect, CornerRadius::same(10), Stroke::new(1.0, BORDER), StrokeKind::Inside);
        let mut hits = Vec::new();
        draw_level(&painter, map_rect.shrink(4.0), cur, &self.nav, &cur_path, 0, &mut hits);

        let resp = ui.interact(map_rect, ui.scope_id().with("treemap"), Sense::click());
        if let Some(pos) = resp.hover_pos() {
            if let Some(h) = hits.iter().rev().find(|h| h.rect.contains(pos)).cloned() {
                ui.painter().rect_stroke(h.rect, CornerRadius::same(3), Stroke::new(2.0, Color32::WHITE), StrokeKind::Outside);
                let share = h.size as f64 / cur.size.max(1) as f64 * 100.0;
                resp.clone().on_hover_ui_at_pointer(|ui| {
                    ui.label(sb(&h.name, 14.0).color(TEXT_STRONG));
                    ui.label(RichText::new(format!("{}  ·  {share:.1}% of this folder", fmt_bytes(h.size))).color(TEXT));
                    ui.label(RichText::new(&h.path).size(11.5).color(MUTED));
                    if h.nav.is_some() {
                        ui.label(RichText::new("Click to open · right-click for options").size(11.5).color(PRIMARY_LIGHT));
                    }
                });
                if resp.clicked() {
                    if let Some(nav) = &h.nav {
                        action = Some(Action::Enter(nav.clone()));
                    }
                }
                if resp.secondary_clicked() {
                    action = Some(Action::Menu(h.path.clone()));
                }
            }
        }

        // legend
        let legend = Rect::from_min_max(pos2(right.left(), right.bottom() - legend_h), right.max);
        ui.scope_builder(UiBuilder::new().max_rect(legend), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 9.0;
                for (name, c, _) in CATEGORIES.iter().chain([("Other", OTHER, &[][..])].iter()) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                        ui.painter().rect_filled(r, CornerRadius::same(2), *c);
                        ui.label(RichText::new(*name).size(11.5).color(MUTED));
                    });
                }
            });
        });

        // ---- apply actions
        match action {
            Some(Action::Enter(nav)) => self.nav = nav,
            Some(Action::Up) => {
                self.nav.pop();
            }
            Some(Action::Menu(p)) => self.menu_path = Some(p),
            None => {}
        }
        let _ = cx;
    }

    fn context_menu(&mut self, ctx: &egui::Context) {
        let Some(path) = self.menu_path.clone() else { return };
        let mut close = false;
        egui::Modal::new(egui::Id::unique("storage-item-menu"))
            .frame(Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER)).corner_radius(CornerRadius::same(14)).inner_margin(Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.label(sb(path.rsplit('\\').next().unwrap_or(&path), 16.0).color(TEXT_STRONG));
                ui.add(egui::Label::new(RichText::new(&path).size(12.0).color(MUTED)).wrap());
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if primary_button(ui, &format!("{}   Show in Explorer", icon::OPEN)).clicked() {
                        show_in_explorer(&path);
                        close = true;
                    }
                    if ghost_button(ui, "Copy path").clicked() {
                        ui.ctx().copy_text(path.clone());
                        close = true;
                    }
                    if ghost_button(ui, "Close").clicked() {
                        close = true;
                    }
                });
            });
        if close || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.menu_path = None;
        }
    }
}

impl Module for Storage {
    fn id(&self) -> &'static str {
        "storage"
    }
    fn title(&self) -> &'static str {
        "Storage"
    }
    fn subtitle(&self) -> &'static str {
        "See what's using your disk space — fast parallel scan with a treemap."
    }
    fn icon(&self) -> &'static str {
        icon::DRIVE
    }
    fn scrolls(&self) -> bool {
        self.result.is_none()
    }

    fn load(&mut self, saved: serde_json::Value) {
        self.s = serde_json::from_value(saved).unwrap_or_default();
    }
    fn save(&self) -> serde_json::Value {
        serde_json::to_value(&self.s).unwrap_or_default()
    }

    fn tick(&mut self, cx: &mut Cx) -> Option<Duration> {
        if let Some(path) = self.pending_scan.take() {
            self.start_scan(path, cx);
        }
        if let Some(r) = &self.running {
            if let Ok(res) = r.rx.try_recv() {
                self.running = None;
                cx.notes.notify(
                    SRC,
                    if res.cancelled { Kind::Warn } else { Kind::Success },
                    format!(
                        "{} {} — {} in {} files ({:.1}s)",
                        if res.cancelled { "Stopped analyzing" } else { "Analyzed" },
                        res.root_path,
                        fmt_bytes(res.root.size),
                        fmt_count(res.root.file_count),
                        res.elapsed.as_secs_f32()
                    ),
                );
                self.s.last = Some(Summary {
                    path: res.root_path.clone(),
                    size: res.root.size,
                    files: res.root.file_count,
                    secs: res.elapsed.as_secs_f32(),
                });
                cx.save = true;
                self.result = Some(res);
                self.nav.clear();
            } else {
                return Some(Duration::from_millis(100));
            }
        }
        None
    }

    fn status(&self) -> Option<(String, Color32)> {
        self.running.as_ref().map(|_| ("Scanning".into(), PRIMARY_LIGHT))
    }

    fn page(&mut self, ui: &mut Ui, cx: &mut Cx) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| page_header(ui, self.title(), self.subtitle()));
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if self.running.is_none() {
                    if primary_button(ui, &format!("{}   Analyze folder…", icon::FOLDER)).clicked() {
                        if let Some(p) = pick_folder() {
                            self.start_scan(p, cx);
                        }
                    }
                    if let Some(res) = &self.result {
                        let root = res.root_path.clone();
                        if ghost_button(ui, &format!("{}   Rescan", icon::REFRESH)).clicked() {
                            self.start_scan(root, cx);
                        }
                        if ghost_button(ui, &format!("{}   All drives", icon::DRIVE)).clicked() {
                            self.result = None;
                            self.nav.clear();
                        }
                    }
                }
            });
        });
        if self.running.is_some() {
            self.progress_view(ui);
        } else if self.result.is_some() {
            self.results_view(ui, cx);
        } else {
            self.drives_view(ui, cx);
        }
    }

    fn home_card(&mut self, ui: &mut Ui, cx: &mut Cx) {
        if self.drives_at.is_none_or(|t| t.elapsed() > Duration::from_secs(30)) {
            self.drives = scan::drives();
            self.drives_at = Some(Instant::now());
        }
        if let Some(r) = &self.running {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(RichText::new(format!("Analyzing {} — {} so far", r.path, fmt_bytes(r.progress.bytes.load(Relaxed)))).color(TEXT));
            });
        }
        let mut go = None;
        for d in self.drives.iter().take(4) {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon::DRIVE).color(PRIMARY_LIGHT));
                ui.label(RichText::new(d.root.trim_end_matches('\\')).color(TEXT_STRONG));
                let frac = (d.total - d.free) as f32 / d.total as f32;
                bar(ui, 120.0, frac, if frac > 0.9 { RED } else if frac > 0.75 { AMBER } else { PRIMARY });
                ui.label(RichText::new(format!("{} free", fmt_bytes(d.free))).size(12.5).color(MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.running.is_none() && small_icon_button(ui, icon::CHART, "Analyze this drive").clicked() {
                        go = Some(d.root.clone());
                    }
                });
            });
        }
        if let Some(l) = &self.s.last {
            ui.label(RichText::new(format!("Last scan: {} — {} in {} files", l.path, fmt_bytes(l.size), fmt_count(l.files))).size(12.0).color(MUTED));
        }
        if let Some(root) = go {
            self.pending_scan = Some(root);
            cx.goto = Some("storage");
        }
    }

    fn overlay(&mut self, ctx: &egui::Context, _cx: &mut Cx) {
        self.context_menu(ctx);
    }

    fn handle_arg(&mut self, flag: &str, value: &str, cx: &mut Cx) -> bool {
        if flag == "--analyze" {
            self.start_scan(value.to_string(), cx);
            return true;
        }
        false
    }

    fn on_exit(&mut self) {
        if let Some(r) = &self.running {
            r.progress.cancel.store(true, Relaxed);
        }
    }
}
