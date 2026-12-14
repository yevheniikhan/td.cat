//! Graphical interface (egui/eframe, wgpu): command bar, pages and blocks on the left,
//! page preview with block highlight in the centre, CAT segment grid and editor at the
//! bottom, inspector / TM matches / terms on the right.

use crate::i18n::{t, Lang};
use eframe::egui::{self, Color32, CornerRadius, RichText, Sense, Stroke, StrokeKind, Vec2};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use tdcat_core::{self as core, pdf::PdfEngine, qa, store::Store, Project, Settings, TranslateOptions};
use tdcat_ir::*;
use tdcat_providers::ProviderConfig;
use tdcat_segment as seg;

mod extra;
mod rebuild;
use rebuild::{translate_job, Shown, Workspace};

// Palette: paper and ink; gold (from the logo) for warnings, oxblood for errors. No rounding anywhere.
const PAPER: Color32 = Color32::from_rgb(245, 243, 238);
const SHEET: Color32 = Color32::from_rgb(255, 255, 255);
const FAINT: Color32 = Color32::from_rgb(250, 249, 246);
const INK: Color32 = Color32::from_rgb(20, 20, 20);
const INK2: Color32 = Color32::from_rgb(70, 70, 68);
const MUTED: Color32 = Color32::from_rgb(138, 135, 128);
const RULE: Color32 = Color32::from_rgb(218, 214, 204);
const RULE_LIGHT: Color32 = Color32::from_rgb(236, 233, 225);
const RULE_STRONG: Color32 = Color32::from_rgb(184, 179, 167);
const SELECT: Color32 = Color32::from_rgb(232, 228, 216);
// Greys carry all states; colour only where attention is needed.
const ACCENT: Color32 = Color32::from_rgb(120, 117, 110);
const OK: Color32 = Color32::from_rgb(70, 70, 68);
const WARN: Color32 = Color32::from_rgb(158, 112, 24);
const BAD: Color32 = Color32::from_rgb(140, 36, 36);
const R0: CornerRadius = CornerRadius::ZERO;

pub fn run() {
    let icon = image::load_from_memory(include_bytes!("../../assets/icon.png")).ok().map(|i| {
        let i = i.to_rgba8();
        let (w, h) = i.dimensions();
        egui::IconData { rgba: i.into_raw(), width: w, height: h }
    });
    let mut viewport =
        egui::ViewportBuilder::default().with_title("td.cat").with_inner_size([1440.0, 900.0]).with_min_inner_size([980.0, 620.0]).with_drag_and_drop(true);
    if let Some(i) = icon {
        viewport = viewport.with_icon(Arc::new(i));
    }
    let opts = eframe::NativeOptions { viewport, ..Default::default() };
    if let Err(e) = eframe::run_native("td.cat", opts, Box::new(|cc| Ok(Box::new(TdApp::new(cc))))) {
        eprintln!("GUI error: {e}");
        #[cfg(windows)]
        {
            let _ = rfd::MessageDialog::new().set_title("td.cat").set_description(format!("GUI error: {e}")).show();
        }
    }
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
    ];
    if let Some(bytes) = candidates.iter().find_map(|p| std::fs::read(p).ok()) {
        fonts.font_data.insert("ui".into(), Arc::new(egui::FontData::from_owned(bytes)));
        fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "ui".into());
    }
    if let Some(bytes) = ["C:\\Windows\\Fonts\\consola.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"].iter().find_map(|p| std::fs::read(p).ok()) {
        fonts.font_data.insert("mono".into(), Arc::new(egui::FontData::from_owned(bytes)));
        fonts.families.entry(egui::FontFamily::Monospace).or_default().insert(0, "mono".into());
    }
    ctx.set_fonts(fonts);

    let mut v = egui::Visuals::light();
    let w = &mut v.widgets;
    for wv in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        wv.corner_radius = R0;
        wv.expansion = 0.0;
        wv.fg_stroke = Stroke::new(1.0, INK);
    }
    w.noninteractive.bg_fill = PAPER;
    w.noninteractive.weak_bg_fill = PAPER;
    w.noninteractive.bg_stroke = Stroke::new(1.0, RULE);
    w.noninteractive.fg_stroke = Stroke::new(1.0, INK2);
    w.inactive.bg_fill = SHEET;
    w.inactive.weak_bg_fill = SHEET;
    w.inactive.bg_stroke = Stroke::new(1.0, RULE_STRONG);
    w.hovered.bg_fill = SHEET;
    w.hovered.weak_bg_fill = FAINT;
    w.hovered.bg_stroke = Stroke::new(1.0, INK);
    w.active.bg_fill = SELECT;
    w.active.weak_bg_fill = SELECT;
    w.active.bg_stroke = Stroke::new(1.0, INK);
    w.open.bg_fill = SELECT;
    w.open.weak_bg_fill = SELECT;
    w.open.bg_stroke = Stroke::new(1.0, INK);
    v.selection.bg_fill = SELECT;
    v.selection.stroke = Stroke::new(1.0, INK);
    v.hyperlink_color = INK;
    v.panel_fill = PAPER;
    v.window_fill = SHEET;
    v.extreme_bg_color = SHEET;
    v.faint_bg_color = FAINT;
    v.warn_fg_color = WARN;
    v.error_fg_color = BAD;
    v.window_corner_radius = R0;
    v.menu_corner_radius = R0;
    v.window_shadow = egui::epaint::Shadow::NONE;
    v.popup_shadow = egui::epaint::Shadow::NONE;
    v.window_stroke = Stroke::new(1.0, RULE_STRONG);
    v.override_text_color = Some(INK);
    v.slider_trailing_fill = true;
    ctx.set_theme(egui::ThemePreference::Light);
    ctx.set_visuals_of(egui::Theme::Light, v);
    ctx.style_mut_of(egui::Theme::Light, |s| {
        use egui::{FontFamily::*, FontId, TextStyle};
        s.text_styles = [
            (TextStyle::Heading, FontId::new(17.0, Proportional)),
            (TextStyle::Body, FontId::new(13.5, Proportional)),
            (TextStyle::Button, FontId::new(13.5, Proportional)),
            (TextStyle::Small, FontId::new(11.0, Proportional)),
            (TextStyle::Monospace, FontId::new(12.5, Monospace)),
        ]
        .into();
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.button_padding = Vec2::new(10.0, 4.0);
        s.spacing.interact_size.y = 24.0;
        s.spacing.window_margin = egui::Margin::same(14);
        s.spacing.menu_margin = egui::Margin::same(4);
    });
}

/// Small uppercase section caption.
fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text.to_uppercase()).size(10.5).strong().color(MUTED));
}

/// The one filled button style: ink on paper.
fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(SHEET).strong()).fill(INK).stroke(Stroke::new(1.0, INK))
}

/// Square status marker: filled for a state reached, outline for an empty one.
fn marker(painter: &egui::Painter, center: egui::Pos2, (col, filled): (Color32, bool)) {
    let r = egui::Rect::from_center_size(center, Vec2::splat(8.0));
    if filled {
        painter.rect_filled(r, R0, col);
    } else {
        painter.rect_stroke(r, R0, Stroke::new(1.0, col), StrokeKind::Inside);
    }
}

fn seg_marker(s: &Segment, locked: bool) -> (Color32, bool) {
    if locked {
        return (RULE_STRONG, false);
    }
    if s.note.is_some() {
        return (WARN, true);
    }
    match s.status {
        SegStatus::NotTranslated => (MUTED, false),
        SegStatus::Translated => (ACCENT, true),
        SegStatus::Reviewed => (OK, true),
        SegStatus::Approved => (INK, true),
        SegStatus::Rejected => (BAD, true),
    }
}

/// Flat list row: optional marker, left text (clipped), right-aligned figure.
fn list_row(ui: &mut egui::Ui, selected: bool, mark: Option<(Color32, bool)>, left: &str, right: &str, color: Color32) -> egui::Response {
    let h = 22.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::click());
    let p = ui.painter_at(rect);
    if selected {
        p.rect_filled(rect, R0, SELECT);
        p.rect_filled(egui::Rect::from_min_size(rect.min, Vec2::new(3.0, h)), R0, INK);
    } else if resp.hovered() {
        p.rect_filled(rect, R0, FAINT);
    }
    let cy = rect.center().y;
    let mut x = rect.left() + 10.0;
    if let Some(m) = mark {
        marker(&p, egui::pos2(x + 4.0, cy), m);
        x += 16.0;
    }
    let right_w = if right.is_empty() { 0.0 } else { p.layout_no_wrap(right.to_string(), egui::FontId::monospace(11.5), MUTED).size().x + 14.0 };
    let clip = egui::Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(rect.right() - right_w, rect.bottom()));
    ui.painter_at(clip).text(egui::pos2(x, cy), egui::Align2::LEFT_CENTER, left, egui::FontId::proportional(13.0), color);
    if !right.is_empty() {
        p.text(egui::pos2(rect.right() - 8.0, cy), egui::Align2::RIGHT_CENTER, right, egui::FontId::monospace(11.5), MUTED);
    }
    resp
}

/// Text tab with a 2 px ink underline when selected.
fn tab(ui: &mut egui::Ui, selected: bool, text: &str) -> bool {
    let galley = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(13.0), if selected { INK } else { MUTED });
    let (rect, resp) = ui.allocate_exact_size(galley.size() + Vec2::new(14.0, 12.0), Sense::click());
    ui.painter().galley(rect.min + Vec2::new(7.0, 5.0), galley, INK);
    if selected {
        ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 2.0), rect.max), R0, INK);
    } else if resp.hovered() {
        ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 1.0), rect.max), R0, RULE_STRONG);
    }
    resp.clicked()
}

/// Thin full-width rule.
fn rule(ui: &mut egui::Ui, col: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, R0, col);
}

/// Messages from background jobs.
enum Msg {
    Progress(usize, usize),
    Log(String),
    Opened(Box<Project>, String),
    Translated(Box<Project>, String),
    Built(Box<Project>, PathBuf, Vec<qa::LayoutInfo>, Option<Vec<u8>>),
    Exported(Box<Project>, Vec<PathBuf>, Option<Vec<u8>>),
    Checked(Box<Project>, Box<core::Checked>, bool),
    Models(Vec<String>),
    Failed(Option<Box<Project>>, String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RightTab {
    Inspector,
    Tm,
    Terms,
    History,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewMode {
    Original,
    Translated,
}

/// Flattened reference to a segment: (part, block, segment).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    p: usize,
    b: usize,
    s: usize,
}

struct GlossaryUi {
    selected: Option<i64>,
    new_name: String,
    new_cat: String,
    new_kind: String,
    term_src: String,
    term_tgt: String,
    term_url: String,
    term_verified: bool,
}

pub struct TdApp {
    lang: Lang,
    settings: Settings,
    store: Option<Store>,
    engine: Option<Arc<PdfEngine>>,
    project: Option<Project>,
    rows: Vec<Row>,
    selected: Option<usize>,
    editor: String,
    editor_for: Option<String>,
    tm_matches: Vec<core::store::TmMatch>,
    term_hits: Vec<(String, String)>,
    glossary_cache: Vec<(String, String)>,
    // filters
    filter_text: String,
    only_untranslated: bool,
    show_locked: bool,
    part_filter: Option<usize>,
    // preview
    page: usize,
    preview_mode: PreviewMode,
    preview_tex: Option<((usize, PreviewMode, u64), egui::TextureHandle, [usize; 2])>,
    translated_pdf: Option<Vec<u8>>,
    translated_version: u64,
    // jobs
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    busy: Option<String>,
    progress: (usize, usize),
    status: String,
    log: Vec<String>,
    // windows
    show_settings: bool,
    show_glossaries: bool,
    show_qa: bool,
    show_history: bool,
    show_about: bool,
    right_tab: RightTab,
    qa_report: Option<qa::Report>,
    last_output: Option<PathBuf>,
    models: Vec<String>,
    gui_glossary: GlossaryUi,
    scroll_to_selected: bool,
    mark: Option<egui::TextureHandle>,
    // block editing, review, versions, prepress
    zoom: f32,
    undo: Vec<Document>,
    redo: Vec<Document>,
    show_blocks: bool,
    show_versions: bool,
    show_preflight: bool,
    blocks_ask_only: bool,
    preflight: Option<(PathBuf, Result<core::pdf::prepress::Preflight, String>)>,
    concordance_q: String,
    concordance: Vec<(String, String, String)>,
    translated_pages: usize,
    paddle_status: Option<String>,
    // main screen
    workspace: Workspace,
    shown: Option<Shown>,
    shown_version: u64,
    rb_page: usize,
    rb_left: Option<((usize, u64, bool), egui::TextureHandle, [usize; 2])>,
    rb_right: Option<((usize, u64, bool), egui::TextureHandle, [usize; 2])>,
}

impl TdApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_style(&cc.egui_ctx);
        let settings = Settings::load();
        let (tx, rx) = channel();
        let store = Store::open(&Store::default_path()).ok();
        let engine = PdfEngine::load(if settings.pdfium_dir.is_empty() { None } else { Some(Path::new(&settings.pdfium_dir)) }).ok().map(Arc::new);
        let lang = Lang::from_code(&settings.ui_lang);
        let mut app = TdApp {
            lang,
            settings,
            store,
            engine,
            project: None,
            rows: vec![],
            selected: None,
            editor: String::new(),
            editor_for: None,
            tm_matches: vec![],
            term_hits: vec![],
            glossary_cache: vec![],
            filter_text: String::new(),
            only_untranslated: false,
            show_locked: false,
            part_filter: None,
            page: 0,
            preview_mode: PreviewMode::Original,
            preview_tex: None,
            translated_pdf: None,
            translated_version: 0,
            tx,
            rx,
            busy: None,
            progress: (0, 0),
            status: String::new(),
            log: vec![],
            show_settings: false,
            show_glossaries: false,
            show_qa: false,
            show_history: false,
            show_about: false,
            right_tab: RightTab::Inspector,
            qa_report: None,
            last_output: None,
            models: vec![],
            gui_glossary: GlossaryUi {
                selected: None,
                new_name: String::new(),
                new_cat: String::new(),
                new_kind: "base".into(),
                term_src: String::new(),
                term_tgt: String::new(),
                term_url: String::new(),
                term_verified: true,
            },
            scroll_to_selected: false,
            zoom: 1.0,
            undo: vec![],
            redo: vec![],
            show_blocks: false,
            show_versions: false,
            show_preflight: false,
            blocks_ask_only: false,
            preflight: None,
            concordance_q: String::new(),
            concordance: vec![],
            translated_pages: 0,
            paddle_status: None,
            workspace: Workspace::Rebuild,
            shown: None,
            shown_version: 0,
            rb_page: 0,
            rb_left: None,
            rb_right: None,
            mark: image::load_from_memory(include_bytes!("../../assets/mark.png")).ok().map(|i| {
                let i = i.to_rgba8();
                let size = [i.width() as usize, i.height() as usize];
                cc.egui_ctx.load_texture("mark", egui::ColorImage::from_rgba_unmultiplied(size, i.as_raw()), egui::TextureOptions::LINEAR)
            }),
        };
        if app.engine.is_none() {
            app.status = t(lang, "pdfium_missing").into();
        }
        app.reload_glossary_cache();
        // File passed on the command line ("Open with td.cat").
        if let Some(arg) = std::env::args().skip(1).find(|a| !a.starts_with('-') && Path::new(a).exists()) {
            app.open_path(PathBuf::from(arg));
        }
        app
    }

    fn tr(&self, k: &str) -> &'static str {
        t(self.lang, k)
    }

    fn logln(&mut self, s: impl Into<String>) {
        let s = s.into();
        self.status = s.clone();
        self.log.push(s);
        if self.log.len() > 500 {
            self.log.remove(0);
        }
    }

    fn reload_glossary_cache(&mut self) {
        if let Some(st) = &self.store {
            if let Ok((terms, _)) = core::glossary_terms(st, &self.settings) {
                self.glossary_cache = terms;
            }
        }
    }

    // ------------------------------------------------------------------ jobs

    fn open_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("PDF, DOCX, PPTX, td.cat", &["pdf", "docx", "pptx", "json"]).pick_file() {
            self.open_path(p);
        }
    }

    fn open_path(&mut self, path: PathBuf) {
        if self.busy.is_some() {
            return;
        }
        let tx = self.tx.clone();
        let settings = self.settings.clone();
        let engine = self.engine.clone();
        self.busy = Some(format!("{} {}", self.tr("open"), path.display()));
        std::thread::spawn(move || {
            let res = (|| -> anyhow::Result<(Project, String)> {
                let store = Store::open(&Store::default_path())?;
                let mut p = Project::open(&path, engine.as_deref(), &settings)?;
                let reused = core::incremental_reuse(&mut p, &store)?;
                let (tm, fuzzy) = core::apply_tm(&mut p, &store, &settings)?;
                p.commit(&store, "open (gui)")?;
                let st = p.doc.stats();
                Ok((p, format!("{}: {} segm., {} words · reused {reused} · TM {tm} · fuzzy {fuzzy}", path.display(), st.translatable, st.words)))
            })();
            let _ = match res {
                Ok((p, m)) => tx.send(Msg::Opened(Box::new(p), m)),
                Err(e) => tx.send(Msg::Failed(None, format!("{e:#}"))),
            };
        });
    }

    fn start_translate(&mut self, only_ids: Vec<String>) {
        let Some(p) = self.project.take() else { return };
        self.commit_editor_into(None);
        let tx = self.tx.clone();
        let settings = self.settings.clone();
        let terms = self.glossary_cache.clone();
        self.busy = Some(format!("{} · {}", self.tr("translate"), settings.provider.kind));
        std::thread::spawn(move || {
            let mut p = p;
            let res = translate_job(&mut p, &settings, terms, only_ids, &tx);
            let _ = match res {
                Ok(m) => tx.send(Msg::Translated(Box::new(p), m)),
                Err(e) => tx.send(Msg::Failed(Some(Box::new(p)), format!("{e:#}"))),
            };
        });
    }

    fn start_build(&mut self) {
        let Some(p) = self.project.take() else { return };
        let tx = self.tx.clone();
        let settings = self.settings.clone();
        let engine = self.engine.clone();
        self.busy = Some(self.tr("build").into());
        std::thread::spawn(move || {
            let mut p = p;
            let res = (|| -> anyhow::Result<(PathBuf, Vec<qa::LayoutInfo>, Option<Vec<u8>>)> {
                let store = Store::open(&Store::default_path())?;
                let a = core::assemble(&p, None, engine.as_deref(), &settings)?;
                p.commit(&store, "build")?;
                store.log_event("user:gui", "document", &p.doc.sha256, "build", &serde_json::json!({"output": a.path}))?;
                let bytes = if p.doc.kind == DocKind::Pdf { std::fs::read(&a.path).ok() } else { None };
                Ok((a.path, a.layout, bytes))
            })();
            let _ = match res {
                Ok((path, layout, bytes)) => tx.send(Msg::Built(Box::new(p), path, layout, bytes)),
                Err(e) => tx.send(Msg::Failed(Some(Box::new(p)), format!("{e:#}"))),
            };
        });
    }

    fn refresh_models(&mut self) {
        let tx = self.tx.clone();
        let cfg = self.settings.provider.clone();
        std::thread::spawn(move || {
            let _ = match tdcat_providers::list_models(&cfg) {
                Ok(m) => tx.send(Msg::Models(m)),
                Err(e) => tx.send(Msg::Log(format!("models: {e:#}"))),
            };
        });
    }

    fn poll_jobs(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Progress(d, n) => self.progress = (d, n),
                Msg::Log(s) => self.logln(s),
                Msg::Models(v) => {
                    self.logln(format!("{} models", v.len()));
                    self.models = v;
                }
                Msg::Opened(p, msg) => {
                    self.busy = None;
                    self.preview_tex = None;
                    self.translated_pdf = None;
                    self.page = 0;
                    self.part_filter = None;
                    self.qa_report = None;
                    self.undo.clear();
                    self.redo.clear();
                    self.preflight = None;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("td.cat — {}", p.doc.src)));
                    self.project = Some(*p);
                    self.rebuild_rows();
                    self.select(0);
                    self.logln(msg);
                    self.shown = None;
                    self.rb_left = None;
                    self.rb_right = None;
                    self.rb_page = 0;
                    // main workflow: rebuild and verify straight away
                    if self.workspace == Workspace::Rebuild && self.engine.is_some() {
                        self.start_rebuild(false);
                    }
                }
                Msg::Checked(p, c, translated) => {
                    self.busy = None;
                    self.project = Some(*p);
                    self.rebuild_rows();
                    self.shown_version += 1;
                    let st = &c.check;
                    self.logln(format!(
                        "{} {}: {:.2} % · {} → {} · {}",
                        t(self.lang, if translated { "rebuilt_tr" } else { "rebuilt_src" }),
                        st.status,
                        st.coverage * 100.0,
                        st.pages_source,
                        st.pages_output,
                        &st.sha256[..12]
                    ));
                    self.shown = Some(Shown { checked: *c, translated, version: self.shown_version });
                    self.rb_right = None;
                }
                Msg::Translated(p, msg) => {
                    self.busy = None;
                    self.project = Some(*p);
                    self.rebuild_rows();
                    self.editor_for = None;
                    self.sync_editor();
                    self.logln(msg);
                }
                Msg::Exported(p, files, bytes) => {
                    self.busy = None;
                    self.project = Some(*p);
                    if let (Some(b), Some(e)) = (bytes, &self.engine) {
                        self.translated_pages = e.page_count(&b).unwrap_or(0);
                        self.translated_pdf = Some(b);
                        self.translated_version += 1;
                        self.preview_mode = PreviewMode::Translated;
                    }
                    if let Some(f) = files.first() {
                        self.last_output = Some(f.clone());
                    }
                    let m = files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(", ");
                    self.logln(format!("{}: {m}", self.tr("built")));
                }
                Msg::Built(p, path, layout, bytes) => {
                    self.busy = None;
                    self.project = Some(*p);
                    if let Some(b) = bytes {
                        self.translated_pages = self.engine.as_ref().and_then(|e| e.page_count(&b).ok()).unwrap_or(0);
                        self.translated_pdf = Some(b);
                        self.translated_version += 1;
                        self.preview_mode = PreviewMode::Translated;
                    }
                    self.run_qa(&layout);
                    self.logln(format!("{}: {}", self.tr("built"), path.display()));
                    self.last_output = Some(path);
                }
                Msg::Failed(p, e) => {
                    self.busy = None;
                    if let Some(p) = p {
                        self.project = Some(*p);
                    }
                    self.logln(format!("{}: {e}", t(self.lang, "error")));
                }
            }
        }
        if self.busy.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }

    fn run_qa(&mut self, layout: &[qa::LayoutInfo]) {
        if let Some(p) = &self.project {
            let r = core::run_qa(p, layout, &self.glossary_cache, &self.settings);
            self.logln(format!("QA {} · {} errors · {} warnings", r.status, r.errors(), r.warnings()));
            self.qa_report = Some(r);
            self.show_qa = true;
        }
    }

    // ------------------------------------------------------------------ rows & selection

    fn rebuild_rows(&mut self) {
        let sel_id = self.selected_seg_id();
        self.rows.clear();
        let Some(p) = &self.project else { return };
        let f = self.filter_text.to_lowercase();
        for (pi, part) in p.doc.parts.iter().enumerate() {
            if self.part_filter.map_or(false, |x| x != pi) {
                continue;
            }
            for (bi, b) in part.blocks.iter().enumerate() {
                for (si, s) in b.segments.iter().enumerate() {
                    let locked = b.translate != Translate::Yes || s.locked;
                    if locked && !self.show_locked {
                        continue;
                    }
                    if self.only_untranslated && (s.target.is_some() || locked) {
                        continue;
                    }
                    if !f.is_empty() {
                        let hay = format!("{} {}", seg::plain_text(&s.source), s.target.as_deref().map(seg::plain_text).unwrap_or_default()).to_lowercase();
                        if !hay.contains(&f) {
                            continue;
                        }
                    }
                    self.rows.push(Row { p: pi, b: bi, s: si });
                }
            }
        }
        self.selected = sel_id.and_then(|id| self.rows.iter().position(|r| self.seg_at(*r).map_or(false, |s| s.id == id)));
    }

    fn seg_at(&self, r: Row) -> Option<&Segment> {
        self.project.as_ref()?.doc.parts.get(r.p)?.blocks.get(r.b)?.segments.get(r.s)
    }

    fn block_at(&self, r: Row) -> Option<&Block> {
        self.project.as_ref()?.doc.parts.get(r.p)?.blocks.get(r.b)
    }

    fn selected_row(&self) -> Option<Row> {
        self.selected.and_then(|i| self.rows.get(i).copied())
    }

    fn selected_seg_id(&self) -> Option<String> {
        self.selected_row().and_then(|r| self.seg_at(r)).map(|s| s.id.clone())
    }

    fn select(&mut self, i: usize) {
        if self.rows.is_empty() {
            self.selected = None;
            return;
        }
        self.commit_editor_into(None);
        self.selected = Some(i.min(self.rows.len() - 1));
        self.scroll_to_selected = true;
        if let Some(r) = self.selected_row() {
            if let Some(p) = &self.project {
                if p.doc.kind == DocKind::Pdf {
                    self.page = r.p;
                }
            }
        }
        self.sync_editor();
    }

    /// Load the selected segment into the editor and refresh TM/terms panels.
    fn sync_editor(&mut self) {
        let Some(r) = self.selected_row() else { return };
        let Some(s) = self.seg_at(r).cloned() else { return };
        if self.editor_for.as_deref() != Some(s.id.as_str()) {
            self.editor = s.target.as_deref().map(seg::to_display).unwrap_or_default();
            self.editor_for = Some(s.id.clone());
        }
        self.tm_matches.clear();
        if let (Some(st), Some(p)) = (&self.store, &self.project) {
            let (prev, next) = p.doc.context_of(&s.id);
            self.tm_matches =
                st.tm_lookup(&s.source, &p.doc.src_lang, &p.doc.tgt_lang, prev.as_deref(), next.as_deref(), self.settings.tm_threshold, 5).unwrap_or_default();
        }
        let src = seg::plain_text(&s.source).to_lowercase();
        self.term_hits = self.glossary_cache.iter().filter(|(a, _)| src.contains(&a.to_lowercase())).cloned().collect();
    }

    /// Write the editor text back to the IR if it changed. `status` optionally sets a status.
    fn commit_editor_into(&mut self, status: Option<SegStatus>) {
        let Some(id) = self.editor_for.clone() else { return };
        let Some(p) = self.project.as_mut() else { return };
        let Some(b) = p.doc.block_of_segment(&id) else { return };
        let empties: Vec<String> = b.tags.iter().filter(|t| t.kind == TagKind::X).map(|t| t.id.clone()).collect();
        let Some(s) = p.doc.segment_mut(&id) else { return };
        let new = seg::from_display(&self.editor, &empties);
        let changed = s.target.as_deref().unwrap_or("") != new;
        if (changed && !self.editor.trim().is_empty()) || (status.is_some() && !self.editor.trim().is_empty()) {
            if let Some(st) = &self.store {
                if changed {
                    let _ = core::edit_target(p, st, &id, &new, "user:gui");
                }
                if let Some(ns) = status {
                    if let Err(e) = core::set_status(p, st, &id, ns, "user:gui") {
                        self.status = format!("{}: {e}", t(self.lang, "error"));
                    }
                }
            } else if changed {
                s.target = Some(new);
                s.status = status.unwrap_or(SegStatus::Translated);
            }
        }
    }

    fn confirm_and_next(&mut self, status: SegStatus) {
        self.commit_editor_into(Some(status));
        self.editor_for = None;
        // next untranslated (or simply next)
        let start = self.selected.map(|i| i + 1).unwrap_or(0);
        let next = (start..self.rows.len()).find(|&i| self.seg_at(self.rows[i]).map_or(false, |s| s.target.is_none())).unwrap_or(start);
        if next < self.rows.len() {
            self.select(next);
        } else {
            self.sync_editor();
        }
    }

    // ------------------------------------------------------------------ UI pieces

    fn command_bar(&mut self, ui: &mut egui::Ui) {
        let busy = self.busy.is_some();
        let has = self.project.is_some();
        ui.horizontal(|ui| {
            if let Some(m) = &self.mark {
                let h = 22.0;
                ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(m.id(), Vec2::new(h * 0.75, h))));
            }
            ui.label(RichText::new("td.cat").strong().size(16.0).color(INK));
            ui.add_space(4.0);
            ui.separator();
            if has {
                self.workspace_tabs(ui);
                ui.separator();
            }
            if self.workspace == Workspace::Rebuild {
                self.rebuild_bar(ui);
                ui.separator();
                self.more_menu(ui);
                return;
            }
            if ui.add_enabled(!busy, egui::Button::new(self.tr("open"))).clicked() {
                self.open_dialog();
            }
            if ui.add_enabled(has && !busy, egui::Button::new(self.tr("save"))).clicked() {
                self.save_project_dialog();
            }
            ui.separator();
            let mut kind = self.settings.provider.kind.clone();
            egui::ComboBox::from_id_salt("prov").selected_text(provider_label(&kind)).width(170.0).show_ui(ui, |ui| {
                for k in ProviderConfig::kinds() {
                    ui.selectable_value(&mut kind, k.to_string(), provider_label(k));
                }
            });
            if kind != self.settings.provider.kind {
                self.settings.provider.kind = kind;
                self.settings.provider.model.clear();
                self.models.clear();
                let _ = self.settings.save();
            }
            if ui.add_enabled(has && !busy, primary(self.tr("translate"))).clicked() {
                self.start_translate(vec![]);
            }
            if ui.add_enabled(has && !busy, egui::Button::new(self.tr("pretranslate"))).clicked() {
                self.pretranslate();
            }
            ui.separator();
            if ui.add_enabled(has && !busy, egui::Button::new(self.tr("qa"))).clicked() {
                self.commit_editor_into(None);
                self.run_qa(&[]);
            }
            if ui.add_enabled(has && !busy, egui::Button::new(self.tr("build"))).clicked() {
                self.commit_editor_into(None);
                self.start_build();
            }
            self.mode_toggle(ui);
            ui.add_enabled_ui(has && !busy, |ui| self.output_menu(ui));
            ui.add_enabled_ui(has && !busy, |ui| {
                ui.menu_button(format!("{} ▾", self.tr("exchange")), |ui| {
                    for (fmt, label, ext) in [
                        ("xliff2", "XLIFF 2.0 · memoQ, Phrase, OmegaT", "xlf"),
                        ("sdlxliff", "SDLXLIFF · Trados Studio", "sdlxliff"),
                        ("xliff12", "XLIFF 1.2 · memoQ (MQXLIFF), Wordfast", "xlf"),
                        ("bilingual-docx", "Bilingual DOCX", "docx"),
                        ("ir-xml", "IR XML", "xml"),
                        ("ir-json", "IR JSON", "json"),
                    ] {
                        if ui.button(format!("{} {label}", self.tr("export"))).clicked() {
                            self.export(fmt, ext);
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui.button(self.tr("import")).clicked() {
                        self.import_cat();
                        ui.close();
                    }
                });
            });
            ui.separator();
            if ui.button(self.tr("glossaries")).clicked() {
                self.show_glossaries = true;
            }
            self.more_menu(ui);
        });
    }

    fn more_menu(&mut self, ui: &mut egui::Ui) {
        let has = self.project.is_some();
        ui.menu_button("⋯", |ui| {
            if ui.button(self.tr("glossaries")).clicked() {
                self.show_glossaries = true;
                ui.close();
            }
            if ui.button(self.tr("settings")).clicked() {
                self.show_settings = true;
                ui.close();
            }
            ui.separator();
            if ui.add_enabled(has, egui::Button::new(self.tr("blocks"))).clicked() {
                self.show_blocks = true;
                ui.close();
            }
            if ui.add_enabled(has, egui::Button::new(self.tr("versions"))).clicked() {
                self.show_versions = true;
                ui.close();
            }
            if ui.add_enabled(has, egui::Button::new(self.tr("preflight"))).clicked() {
                self.show_preflight = true;
                ui.close();
            }
            ui.separator();
            if ui.button(self.tr("history")).clicked() {
                self.show_history = true;
                ui.close();
            }
            if ui.button(self.tr("about")).clicked() {
                self.show_about = true;
                ui.close();
            }
            ui.separator();
            let other = if self.lang == Lang::Uk { "English interface" } else { "Українська мова інтерфейсу" };
            if ui.button(other).clicked() {
                self.lang = if self.lang == Lang::Uk { Lang::En } else { Lang::Uk };
                self.settings.ui_lang = self.lang.code().into();
                let _ = self.settings.save();
                ui.close();
            }
        });
    }

    fn pretranslate(&mut self) {
        self.commit_editor_into(None);
        let (Some(p), Some(st)) = (self.project.as_mut(), &self.store) else { return };
        match core::apply_tm(p, st, &self.settings) {
            Ok((i, f)) => {
                let m = format!("TM: {i} inserted · {f} fuzzy");
                self.rebuild_rows();
                self.editor_for = None;
                self.sync_editor();
                self.logln(m);
            }
            Err(e) => self.logln(format!("{}: {e:#}", t(self.lang, "error"))),
        }
    }

    fn save_project_dialog(&mut self) {
        self.commit_editor_into(None);
        let Some(p) = self.project.as_mut() else { return };
        let def = p.path.with_extension("tdcat.json");
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(def.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default())
            .add_filter("td.cat project", &["json"])
            .save_file()
        {
            if let Some(st) = &self.store {
                let _ = p.commit(st, "save (gui)");
            }
            let r = p.save_project(&path);
            self.logln(match r {
                Ok(_) => format!("saved {}", path.display()),
                Err(e) => format!("{}: {e:#}", t(self.lang, "error")),
            });
        }
    }

    fn export(&mut self, fmt: &str, ext: &str) {
        self.commit_editor_into(None);
        let Some(p) = &self.project else { return };
        let def = format!("{}.{}.{}", p.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(), p.doc.tgt_lang, ext);
        if let Some(path) = rfd::FileDialog::new().set_file_name(def).save_file() {
            let r = core::export_cat(p, fmt, &path);
            self.logln(match r {
                Ok(_) => format!("{} → {}", fmt, path.display()),
                Err(e) => format!("{}: {e:#}", t(self.lang, "error")),
            });
        }
    }

    fn import_cat(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("XLIFF / SDLXLIFF", &["xlf", "xliff", "sdlxliff", "mqxliff"]).pick_file() else { return };
        let Some(p) = self.project.as_mut() else { return };
        let r = core::import_cat(p, &path);
        match r {
            Ok(r) => {
                let m = format!("import: {} updated · {} unknown · {} tag errors", r.updated, r.unknown_ids.len(), r.tag_errors.len());
                self.rebuild_rows();
                self.editor_for = None;
                self.sync_editor();
                self.logln(m);
            }
            Err(e) => self.logln(format!("{}: {e:#}", t(self.lang, "error"))),
        }
    }

    fn left_panel(&mut self, ui: &mut egui::Ui) {
        let Some(p) = &self.project else {
            section(ui, self.tr("parts"));
            return;
        };
        let st = p.doc.stats();
        ui.add_space(6.0);
        ui.label(RichText::new(&p.doc.src).strong().size(14.0));
        ui.label(RichText::new(format!("{} · {} → {}", p.doc.kind.as_str().to_uppercase(), p.doc.src_lang, p.doc.tgt_lang)).small().color(MUTED));
        let frac = if st.translatable > 0 { st.translated as f32 / st.translatable as f32 } else { 0.0 };
        ui.add(egui::ProgressBar::new(frac).desired_height(4.0).fill(INK).corner_radius(R0));
        ui.label(
            RichText::new(format!("{} / {} {} · {} {}", st.translated, st.translatable, self.tr("segments"), st.words, self.tr("words"))).small().color(MUTED),
        );
        section(ui, self.tr("parts"));
        rule(ui, RULE);
        let mut new_filter = self.part_filter;
        let mut goto_page: Option<usize> = None;
        egui::ScrollArea::vertical().id_salt("parts").max_height(ui.available_height() * 0.4).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if list_row(ui, new_filter.is_none(), None, self.tr("all"), &format!("{}/{}", st.translated, st.translatable), INK).clicked() {
                new_filter = None;
            }
            for (i, part) in p.doc.parts.iter().enumerate() {
                let total: usize = part.blocks.iter().filter(|b| b.translate == Translate::Yes).map(|b| b.segments.len()).sum();
                let done: usize =
                    part.blocks.iter().filter(|b| b.translate == Translate::Yes).flat_map(|b| b.segments.iter()).filter(|s| s.target.is_some()).count();
                let label = match part.kind {
                    PartKind::Page => format!("{} {}", self.tr("page"), i + 1),
                    _ => short_part(&part.name),
                };
                let m = if total == 0 {
                    (RULE_STRONG, false)
                } else if done == total {
                    (INK, true)
                } else if done > 0 {
                    (ACCENT, true)
                } else {
                    (MUTED, false)
                };
                if list_row(ui, new_filter == Some(i), Some(m), &label, &format!("{done}/{total}"), INK).clicked() {
                    new_filter = Some(i);
                    goto_page = Some(i);
                }
            }
        });
        if new_filter != self.part_filter {
            self.part_filter = new_filter;
            if let Some(g) = goto_page {
                self.page = g;
            }
            self.rebuild_rows();
        }
        section(ui, self.tr("blocks"));
        rule(ui, RULE);
        let Some(p) = &self.project else { return };
        let mut pick: Option<(usize, usize)> = None;
        let mut toggle: Option<(usize, usize, Translate)> = None;
        let sel = self.selected_row();
        egui::ScrollArea::vertical().id_salt("blocks").show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (pi, part) in p.doc.parts.iter().enumerate() {
                if self.part_filter.map_or(false, |x| x != pi) {
                    continue;
                }
                for (bi, b) in part.blocks.iter().enumerate() {
                    let (m, col) = match b.translate {
                        Translate::Yes => ((INK, b.is_translated()), INK),
                        Translate::No => ((RULE_STRONG, false), MUTED),
                        Translate::Ask => ((WARN, false), INK2),
                    };
                    let text: String = seg::plain_text(&b.source()).chars().take(60).collect();
                    let selected = sel.map_or(false, |r| r.p == pi && r.b == bi);
                    let resp = list_row(ui, selected, Some(m), &text, kind_short(b.kind), col);
                    let resp = if let Some(w) = &b.why { resp.on_hover_text(w) } else { resp };
                    if resp.clicked() {
                        pick = Some((pi, bi));
                    }
                    resp.context_menu(|ui| {
                        for (tv, k) in [(Translate::Yes, "yes"), (Translate::No, "no"), (Translate::Ask, "ask")] {
                            if ui.button(format!("{}: {}", t(self.lang, "translate_block"), t(self.lang, k))).clicked() {
                                toggle = Some((pi, bi, tv));
                                ui.close();
                            }
                        }
                    });
                }
            }
        });
        if let Some((pi, bi, tv)) = toggle {
            self.set_block_translate(pi, bi, tv);
        }
        if let Some((pi, bi)) = pick {
            self.select_block(pi, bi);
        }
    }

    fn set_block_translate(&mut self, pi: usize, bi: usize, tv: Translate) {
        self.push_undo();
        if let Some(p) = self.project.as_mut() {
            let b = &mut p.doc.parts[pi].blocks[bi];
            b.translate = tv;
            b.why = Some("set by user".into());
            if let Some(st) = &self.store {
                let _ = st.log_event("user:gui", "block", &b.id, "translate", &serde_json::json!({"value": format!("{tv:?}")}));
            }
        }
        if tv != Translate::Yes {
            self.show_locked = true;
        }
        self.rebuild_rows();
    }

    fn select_block(&mut self, pi: usize, bi: usize) {
        if let Some(i) = self.rows.iter().position(|r| r.p == pi && r.b == bi) {
            self.select(i);
        } else {
            self.show_locked = true;
            self.part_filter = None;
            self.rebuild_rows();
            if let Some(i) = self.rows.iter().position(|r| r.p == pi && r.b == bi) {
                self.select(i);
            }
        }
        if self.project.as_ref().map_or(false, |p| p.doc.kind == DocKind::Pdf) {
            self.page = pi;
        }
    }

    fn right_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (tb, k) in [(RightTab::Inspector, "inspector"), (RightTab::Tm, "tm"), (RightTab::Terms, "terms"), (RightTab::History, "seg_history")] {
                let label = match tb {
                    RightTab::Tm => format!("{} {}", t(self.lang, k), self.tm_matches.len()),
                    RightTab::Terms => format!("{} {}", t(self.lang, k), self.term_hits.len()),
                    _ => t(self.lang, k).to_string(),
                };
                if tab(ui, self.right_tab == tb, &label) {
                    self.right_tab = tb;
                }
            }
        });
        rule(ui, RULE);
        ui.add_space(6.0);
        let Some(r) = self.selected_row() else { return };
        let (Some(b), Some(s)) = (self.block_at(r).cloned(), self.seg_at(r).cloned()) else { return };
        match self.right_tab {
            RightTab::Inspector => {
                egui::Grid::new("insp").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                    ui.label("ID");
                    ui.monospace(&s.id);
                    ui.end_row();
                    ui.label(self.tr("block"));
                    ui.monospace(format!("{} · {:?}", b.id, b.kind));
                    ui.end_row();
                    ui.label(self.tr("status"));
                    ui.label(status_rich(self.lang, s.status));
                    ui.end_row();
                    ui.label(self.tr("origin"));
                    ui.label(format!("{:?}{}", s.origin, s.provider.as_ref().map(|p| format!(" · {p}")).unwrap_or_default()));
                    ui.end_row();
                    if let Some(m) = s.match_score {
                        ui.label(self.tr("match"));
                        ui.label(format!("{m}%"));
                        ui.end_row();
                    }
                    if let Some(sid) = &b.style {
                        if let Some(stl) = self.project.as_ref().and_then(|p| p.doc.style(sid)) {
                            ui.label(self.tr("style"));
                            ui.label(format!(
                                "{} {}{}{}{}",
                                stl.font_family.as_deref().unwrap_or("—"),
                                stl.size_pt.map(|v| format!("{v:.1} pt")).unwrap_or_default(),
                                if stl.bold { " B" } else { "" },
                                if stl.italic { " I" } else { "" },
                                stl.color.as_ref().map(|c| format!(" {}", c.to_css())).unwrap_or_default()
                            ));
                            ui.end_row();
                        }
                    }
                    if let Some(bb) = b.bbox {
                        ui.label("bbox");
                        ui.monospace(format!("{:.1}, {:.1}, {:.1}, {:.1}", bb[0], bb[1], bb[2], bb[3]));
                        ui.end_row();
                    }
                    ui.label(self.tr("quotes"));
                    ui.label(self.project.as_ref().map(|p| p.doc.quote_policy.name.clone()).unwrap_or_default());
                    ui.end_row();
                });
                if !b.tags.is_empty() {
                    ui.separator();
                    ui.label(RichText::new(self.tr("tags")).strong());
                    ui.horizontal_wrapped(|ui| {
                        for tg in b.tags.iter().filter(|tg| s.source.contains(&format!("id=\"{}\"", tg.id))) {
                            let txt = if tg.kind == TagKind::G {
                                format!("{{{}}}…{{/{}}} {}", tg.id, tg.id, tg.label)
                            } else {
                                format!("{{{}/}} {}", tg.id, tg.label)
                            };
                            ui.label(RichText::new(txt).monospace().background_color(SELECT));
                        }
                    });
                }
                if let Some(n) = &s.note {
                    ui.colored_label(WARN, n);
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.label(self.tr("translate_block"));
                    for (tv, k) in [(Translate::Yes, "yes"), (Translate::No, "no"), (Translate::Ask, "ask")] {
                        if ui.selectable_label(b.translate == tv, t(self.lang, k)).clicked() && b.translate != tv {
                            self.set_block_translate(r.p, r.b, tv);
                        }
                    }
                });
            }
            RightTab::Tm => {
                if self.tm_matches.is_empty() {
                    ui.label(RichText::new(self.tr("no_tm")).color(MUTED));
                }
                let mut insert: Option<String> = None;
                for (i, m) in self.tm_matches.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let col = if m.score >= 100 {
                            OK
                        } else if m.score >= 85 {
                            WARN
                        } else {
                            MUTED
                        };
                        ui.label(RichText::new(format!("{}%", m.score)).monospace().strong().color(col));
                        ui.label(RichText::new(format!("Ctrl+{}", i + 1)).small().color(MUTED));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button(t(self.lang, "insert")).clicked() {
                                insert = Some(m.tgt.clone());
                            }
                        });
                    });
                    ui.label(RichText::new(seg::to_display(&m.src)).color(MUTED));
                    ui.label(seg::to_display(&m.tgt));
                    ui.add_space(4.0);
                    rule(ui, RULE_LIGHT);
                    ui.add_space(4.0);
                }
                if let Some(x) = insert {
                    self.editor = seg::to_display(&x);
                }
                self.concordance_ui(ui);
            }
            RightTab::Terms => {
                if self.term_hits.is_empty() {
                    ui.label(RichText::new(self.tr("no_terms")).color(MUTED));
                }
                let mut ins: Option<String> = None;
                for (a, b) in &self.term_hits {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(a).strong());
                        ui.label("→");
                        if ui.link(b).clicked() {
                            ins = Some(b.clone());
                        }
                    });
                }
                if let Some(x) = ins {
                    if !self.editor.is_empty() && !self.editor.ends_with(' ') {
                        self.editor.push(' ');
                    }
                    self.editor.push_str(&x);
                }
            }
            RightTab::History => {
                if let Some(st) = &self.store {
                    for h in st.segment_history(&s.id).unwrap_or_default().iter().rev().take(30) {
                        ui.label(
                            RichText::new(format!(
                                "{} · {} · {}",
                                h["at"].as_str().unwrap_or(""),
                                h["status"].as_str().unwrap_or(""),
                                h["author"].as_str().unwrap_or("")
                            ))
                            .small()
                            .color(MUTED),
                        );
                        ui.label(seg::to_display(h["tgt"].as_str().unwrap_or("")));
                        ui.separator();
                    }
                }
            }
        }
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        let Some(p) = &self.project else { return };
        let src_pages = p.doc.parts.iter().filter(|p| p.kind == PartKind::Page).count();
        let reflowed = p.doc.mode == Mode::A && self.translated_pdf.is_some() && self.preview_mode == PreviewMode::Translated;
        let n_pages = if reflowed { self.translated_pages.max(1) } else { src_pages };
        if self.page >= n_pages {
            self.page = n_pages.saturating_sub(1);
        }
        let Some(engine) = self.engine.clone() else { return };
        let (can_undo, can_redo) = (!self.undo.is_empty(), !self.redo.is_empty());
        let mut do_undo = false;
        let mut do_redo = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if tab(ui, self.preview_mode == PreviewMode::Original, t(self.lang, "original")) {
                self.preview_mode = PreviewMode::Original;
            }
            if self.translated_pdf.is_some() && tab(ui, self.preview_mode == PreviewMode::Translated, t(self.lang, "translated")) {
                self.preview_mode = PreviewMode::Translated;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui.small_button("›").clicked() && self.page + 1 < n_pages {
                    self.page += 1;
                }
                ui.label(RichText::new(format!("{} {} / {}", t(self.lang, "page"), self.page + 1, n_pages)).color(INK2));
                if ui.small_button("‹").clicked() && self.page > 0 {
                    self.page -= 1;
                }
                ui.separator();
                ui.add(egui::Slider::new(&mut self.zoom, 0.5..=3.0).show_value(false).trailing_fill(true)).on_hover_text(t(self.lang, "zoom"));
                ui.label(RichText::new(format!("{:.0} %", self.zoom * 100.0)).small().color(MUTED));
                ui.separator();
                do_redo = ui.add_enabled(can_redo, egui::Button::new("↷").small()).on_hover_text(format!("{} (Ctrl+Y)", t(self.lang, "redo"))).clicked();
                do_undo = ui.add_enabled(can_undo, egui::Button::new("↶").small()).on_hover_text(format!("{} (Ctrl+Z)", t(self.lang, "undo"))).clicked();
            });
        });
        if do_undo {
            self.undo();
        }
        if do_redo {
            self.redo();
        }
        let Some(p) = &self.project else { return };
        let mode = if self.translated_pdf.is_none() { PreviewMode::Original } else { self.preview_mode };
        let key = (self.page, mode, if mode == PreviewMode::Translated { self.translated_version } else { 0 });
        if self.preview_tex.as_ref().map(|(k, _, _)| *k) != Some(key) {
            let bytes = if mode == PreviewMode::Translated { self.translated_pdf.as_deref().unwrap_or(&p.original) } else { &p.original };
            match engine.render_page(bytes, self.page, 1100) {
                Ok(img) => {
                    let size = [img.width() as usize, img.height() as usize];
                    let ci = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                    let tex = ui.ctx().load_texture("page", ci, egui::TextureOptions::LINEAR);
                    self.preview_tex = Some((key, tex, size));
                }
                Err(e) => {
                    ui.colored_label(BAD, format!("{e}"));
                    return;
                }
            }
        }
        let Some((_, tex, size)) = &self.preview_tex else { return };
        // Mode A output has its own pages: no source block frames on it.
        let empty = Part { name: String::new(), kind: PartKind::Page, width: None, height: None, unit: String::new(), blocks: vec![], graphics: vec![] };
        let page_part = p.doc.parts.iter().filter(|x| x.kind == PartKind::Page).nth(self.page);
        let part_index = p.doc.parts.iter().position(|x| Some(x.name.as_str()) == page_part.map(|pp| pp.name.as_str())).unwrap_or(self.page);
        let part = if reflowed { &empty } else { page_part.unwrap_or(&empty) };
        let editable = !reflowed;
        let (pw, ph) = (part.width.unwrap_or(595.0), part.height.unwrap_or(842.0));
        let sel = self.selected_row();
        let mut clicked_block: Option<usize> = None;
        let mut geometry: Option<(usize, f32, f32, bool, bool)> = None; // (block, dx, dy, resize, started)
        let zoom = self.zoom;
        egui::ScrollArea::both().id_salt("preview").show(ui, |ui| {
            let avail = ui.available_width().max(200.0);
            let w = avail.min(size[0] as f32) * zoom;
            let h = w * size[1] as f32 / size[0] as f32;
            let resp = ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(tex.id(), Vec2::new(w, h))).sense(Sense::click()));
            let rect = resp.rect;
            ui.painter().rect_stroke(rect, R0, Stroke::new(1.0, RULE_STRONG), StrokeKind::Outside);
            let sx = rect.width() / pw;
            let sy = rect.height() / ph;
            let painter = ui.painter_at(rect);
            for (bi, b) in part.blocks.iter().enumerate() {
                let Some(bb) = b.bbox else { continue };
                let r = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + bb[0] * sx, rect.top() + bb[1] * sy),
                    egui::pos2(rect.left() + bb[2] * sx, rect.top() + bb[3] * sy),
                )
                .expand(2.0);
                let is_sel = sel.map_or(false, |s| s.p == self.page && s.b == bi);
                let col = match b.translate {
                    Translate::Yes => {
                        if b.is_translated() {
                            OK
                        } else {
                            ACCENT
                        }
                    }
                    Translate::No => RULE_STRONG,
                    Translate::Ask => WARN,
                };
                if is_sel {
                    painter.rect_stroke(r, R0, Stroke::new(2.0, INK), StrokeKind::Outside);
                    if editable && b.translate == Translate::Yes {
                        // drag the frame to move, the corner square to resize
                        let body = ui.interact(r, ui.scope_id().with(("blk", bi)), Sense::drag());
                        let handle = egui::Rect::from_center_size(r.right_bottom(), Vec2::splat(9.0));
                        painter.rect_filled(handle, R0, INK);
                        let hr = ui.interact(handle.expand(2.0), ui.scope_id().with(("hdl", bi)), Sense::drag());
                        if hr.dragged() || hr.drag_started() {
                            let d = hr.drag_delta();
                            geometry = Some((bi, d.x / sx, d.y / sy, true, hr.drag_started()));
                        } else if body.dragged() || body.drag_started() {
                            let d = body.drag_delta();
                            geometry = Some((bi, d.x / sx, d.y / sy, false, body.drag_started()));
                        }
                        if body.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
                        }
                        if hr.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
                        }
                    }
                } else {
                    painter.rect_stroke(r, R0, Stroke::new(1.0, col.gamma_multiply(0.55)), StrokeKind::Outside);
                }
            }
            if resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let x = (pos.x - rect.left()) / sx;
                    let y = (pos.y - rect.top()) / sy;
                    clicked_block = part
                        .blocks
                        .iter()
                        .position(|b| b.bbox.map_or(false, |bb| x >= bb[0] - 2.0 && x <= bb[2] + 2.0 && y >= bb[1] - 2.0 && y <= bb[3] + 2.0));
                }
            }
        });
        if let Some((bi, dx, dy, resize, started)) = geometry {
            if started {
                self.push_undo();
            }
            self.edit_block_geometry(part_index, bi, dx, dy, resize);
        }
        if let Some(bi) = clicked_block {
            self.select_block(part_index, bi);
        }
    }

    fn grid(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.filter_text).hint_text(t(self.lang, "filter")).desired_width(200.0));
            let mut changed = r.changed();
            changed |= ui.checkbox(&mut self.only_untranslated, t(self.lang, "only_untranslated")).changed();
            changed |= ui.checkbox(&mut self.show_locked, t(self.lang, "show_locked")).changed();
            if changed {
                self.rebuild_rows();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("{} {}", self.rows.len(), t(self.lang, "segments"))).small().color(MUTED));
            });
        });
        ui.add_space(2.0);
        let row_h = 24.0;
        let total_w = ui.available_width();
        let col_n = 44.0;
        let col_st = 26.0;
        let col_m = 44.0;
        let col_txt = ((total_w - col_n - col_st - col_m - 16.0) / 2.0).max(120.0);
        // header
        let (hr, _) = ui.allocate_exact_size(Vec2::new(total_w, 22.0), Sense::hover());
        let hp = ui.painter_at(hr);
        let cap = |s: String| s.to_uppercase();
        let src_l = self.project.as_ref().map(|p| p.doc.src_lang.clone()).unwrap_or_default();
        let tgt_l = self.project.as_ref().map(|p| p.doc.tgt_lang.clone()).unwrap_or_default();
        let hf = egui::FontId::proportional(10.5);
        let hy = hr.center().y;
        hp.text(egui::pos2(hr.left() + 8.0, hy), egui::Align2::LEFT_CENTER, "№", hf.clone(), MUTED);
        hp.text(egui::pos2(hr.left() + col_n, hy), egui::Align2::LEFT_CENTER, cap(format!("{} · {src_l}", t(self.lang, "source"))), hf.clone(), MUTED);
        hp.text(
            egui::pos2(hr.left() + col_n + col_txt, hy),
            egui::Align2::LEFT_CENTER,
            cap(format!("{} · {tgt_l}", t(self.lang, "target"))),
            hf.clone(),
            MUTED,
        );
        hp.text(egui::pos2(hr.left() + col_n + 2.0 * col_txt + 2.0, hy), egui::Align2::LEFT_CENTER, cap(t(self.lang, "st_short").into()), hf.clone(), MUTED);
        hp.text(egui::pos2(hr.left() + col_n + 2.0 * col_txt + col_st + 4.0, hy), egui::Align2::LEFT_CENTER, "%", hf, MUTED);
        hp.rect_filled(egui::Rect::from_min_max(egui::pos2(hr.left(), hr.bottom() - 1.0), hr.max), R0, INK);
        let n = self.rows.len();
        let mut clicked: Option<usize> = None;
        let sel = self.selected;
        let scroll_to = if self.scroll_to_selected { sel } else { None };
        self.scroll_to_selected = false;
        let mut sa = egui::ScrollArea::vertical().id_salt("grid").auto_shrink([false, false]);
        if let Some(i) = scroll_to {
            sa = sa.vertical_scroll_offset(((i as f32) * row_h - 60.0).max(0.0));
        }
        sa.show_rows(ui, row_h, n, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range {
                let r = self.rows[i];
                let (Some(b), Some(s)) = (self.block_at(r), self.seg_at(r)) else { continue };
                let locked = b.translate != Translate::Yes || s.locked;
                let is_sel = sel == Some(i);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                let painter = ui.painter_at(rect);
                if is_sel {
                    painter.rect_filled(rect, R0, SELECT);
                    painter.rect_filled(egui::Rect::from_min_size(rect.min, Vec2::new(3.0, row_h)), R0, INK);
                } else if resp.hovered() {
                    painter.rect_filled(rect, R0, FAINT);
                }
                painter.rect_filled(egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 1.0), rect.max), R0, RULE_LIGHT);
                let mut x = rect.left();
                let y = rect.center().y;
                let font = egui::FontId::proportional(13.5);
                painter.text(egui::pos2(x + 8.0, y), egui::Align2::LEFT_CENTER, format!("{}", i + 1), egui::FontId::monospace(11.5), MUTED);
                x += col_n;
                let src = seg::to_display(&s.source);
                let tgt = s.target.as_deref().map(seg::to_display).unwrap_or_default();
                let clip_src = egui::Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(x + col_txt - 12.0, rect.bottom()));
                ui.painter_at(clip_src).text(egui::pos2(x, y), egui::Align2::LEFT_CENTER, one_line(&src), font.clone(), if locked { MUTED } else { INK });
                x += col_txt;
                let clip_tgt = egui::Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(x + col_txt - 12.0, rect.bottom()));
                ui.painter_at(clip_tgt).text(egui::pos2(x, y), egui::Align2::LEFT_CENTER, one_line(&tgt), font.clone(), INK);
                x += col_txt;
                marker(&painter, egui::pos2(x + 8.0, y), seg_marker(s, locked));
                x += col_st;
                if let Some(m) = s.match_score {
                    let c = if m >= 100 {
                        OK
                    } else if m >= 85 {
                        WARN
                    } else {
                        MUTED
                    };
                    painter.text(egui::pos2(x + 4.0, y), egui::Align2::LEFT_CENTER, format!("{m}"), egui::FontId::monospace(11.5), c);
                } else if s.origin == Origin::Mt {
                    painter.text(egui::pos2(x + 4.0, y), egui::Align2::LEFT_CENTER, "MT", egui::FontId::monospace(11.0), MUTED);
                }
                if resp.clicked() {
                    clicked = Some(i);
                }
            }
        });
        if let Some(i) = clicked {
            self.select(i);
        }
    }

    fn editor_panel(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.selected_row() else {
            ui.label(RichText::new(t(self.lang, "drop_hint")).color(MUTED));
            return;
        };
        let (Some(b), Some(s)) = (self.block_at(r).cloned(), self.seg_at(r).cloned()) else { return };
        let locked = b.translate != Translate::Yes || s.locked;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 14.0), Sense::hover());
            marker(ui.painter(), rect.center(), seg_marker(&s, locked));
            ui.label(status_rich(self.lang, s.status));
            ui.label(RichText::new(format!("№ {} · {} · {}", self.selected.unwrap_or(0) + 1, kind_short(b.kind), s.id)).small().color(MUTED));
            if let Some(m) = s.match_score {
                ui.label(RichText::new(format!("TM {m}%")).small().color(MUTED));
            }
        });
        egui::Frame::new().fill(FAINT).stroke(Stroke::new(1.0, RULE)).corner_radius(R0).inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(seg::to_display(&s.source)).size(14.5).color(INK2));
        });
        ui.add_space(2.0);
        let empties: Vec<String> = b.tags.iter().filter(|t| t.kind == TagKind::X).map(|t| t.id.clone()).collect();
        let resp = ui.add_enabled(
            !locked,
            egui::TextEdit::multiline(&mut self.editor)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .font(egui::FontId::proportional(14.5))
                .margin(egui::Margin::symmetric(10, 8))
                .hint_text(t(self.lang, "target")),
        );
        if resp.changed() {
            let m = seg::from_display(&self.editor, &empties);
            let chk = seg::check_tags(&s.source, &m);
            if !chk.is_ok() && !self.editor.is_empty() {
                self.status = format!("{}: −{:?} +{:?}", t(self.lang, "tags_bad"), chk.missing, chk.extra);
            }
        }
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!locked, primary(t(self.lang, "confirm"))).clicked() {
                self.confirm_and_next(SegStatus::Translated);
            }
            if ui.add_enabled(!locked && s.target.is_some(), egui::Button::new(t(self.lang, "reviewed"))).clicked() {
                self.commit_editor_into(Some(SegStatus::Reviewed));
                self.rebuild_rows();
            }
            if ui.add_enabled(!locked && s.status == SegStatus::Reviewed, egui::Button::new(t(self.lang, "approve"))).clicked() {
                self.commit_editor_into(Some(SegStatus::Approved));
            }
            if ui.add_enabled(!locked && s.target.is_some(), egui::Button::new(t(self.lang, "reject"))).clicked() {
                self.commit_editor_into(Some(SegStatus::Rejected));
            }
            ui.separator();
            if ui.add_enabled(!locked, egui::Button::new(t(self.lang, "copy_source"))).clicked() {
                self.editor = seg::to_display(&s.source);
            }
            if ui.add_enabled(!locked && self.busy.is_none(), egui::Button::new(t(self.lang, "translate_sel"))).clicked() {
                let id = s.id.clone();
                self.start_translate(vec![id]);
            }
            ui.separator();
            if ui.button(t(self.lang, "prev")).clicked() {
                let i = self.selected.unwrap_or(0).saturating_sub(1);
                self.select(i);
            }
            if ui.button(t(self.lang, "next")).clicked() {
                let i = self.selected.map(|i| i + 1).unwrap_or(0);
                self.select(i);
            }
        });
    }

    fn hotkeys(&mut self, ctx: &egui::Context) {
        if self.project.is_none() || self.busy.is_some() {
            return;
        }
        // Block-level undo/redo when no text field has focus (text fields keep their own undo).
        if !ctx.egui_wants_keyboard_input() {
            let (z, y) = ctx.input_mut(|i| {
                let c = egui::Modifiers::COMMAND;
                (i.consume_key(c, egui::Key::Z), i.consume_key(c, egui::Key::Y) || i.consume_key(c | egui::Modifiers::SHIFT, egui::Key::Z))
            });
            if z {
                self.undo();
            }
            if y {
                self.redo();
            }
        }
        let (enter, up, down, r, s, ins, n1, n2, n3) = ctx.input_mut(|i| {
            let c = egui::Modifiers::COMMAND;
            (
                i.consume_key(c, egui::Key::Enter),
                i.consume_key(c, egui::Key::ArrowUp),
                i.consume_key(c, egui::Key::ArrowDown),
                i.consume_key(c, egui::Key::R),
                i.consume_key(c, egui::Key::S),
                i.consume_key(c, egui::Key::Insert) || i.consume_key(c | egui::Modifiers::SHIFT, egui::Key::S),
                i.consume_key(c, egui::Key::Num1),
                i.consume_key(c, egui::Key::Num2),
                i.consume_key(c, egui::Key::Num3),
            )
        });
        if enter {
            self.confirm_and_next(SegStatus::Translated);
        }
        if up {
            let i = self.selected.unwrap_or(0).saturating_sub(1);
            self.select(i);
        }
        if down {
            let i = self.selected.map(|i| i + 1).unwrap_or(0);
            self.select(i);
        }
        if r {
            self.commit_editor_into(Some(SegStatus::Reviewed));
            self.rebuild_rows();
        }
        if s {
            self.save_project_dialog();
        }
        if ins {
            if let Some(src) = self.selected_row().and_then(|r| self.seg_at(r)).map(|s| seg::to_display(&s.source)) {
                self.editor = src;
            }
        }
        for (k, idx) in [(n1, 0), (n2, 1), (n3, 2)] {
            if k {
                if let Some(m) = self.tm_matches.get(idx) {
                    self.editor = seg::to_display(&m.tgt);
                }
            }
        }
    }

    // ------------------------------------------------------------------ windows

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        let mut save = false;
        let mut refresh = false;
        let lang = self.lang;
        egui::Window::new(t(lang, "settings")).open(&mut open).default_width(560.0).show(ctx, |ui| {
            let s = &mut self.settings;
            egui::Grid::new("settings").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label(t(lang, "provider"));
                egui::ComboBox::from_id_salt("prov2").selected_text(provider_label(&s.provider.kind)).show_ui(ui, |ui| {
                    for k in ProviderConfig::kinds() {
                        ui.selectable_value(&mut s.provider.kind, k.to_string(), provider_label(k));
                    }
                });
                ui.end_row();
                if matches!(s.provider.kind.as_str(), "deepl" | "gemini" | "claude" | "openai") {
                    ui.label(t(lang, "api_key"));
                    ui.add(egui::TextEdit::singleline(&mut s.provider.api_key).password(true).desired_width(320.0).hint_text(env_hint(&s.provider.kind)));
                    ui.end_row();
                }
                if matches!(s.provider.kind.as_str(), "gemini" | "claude" | "ollama" | "openai") {
                    ui.label(t(lang, "model"));
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("model")
                            .selected_text(if s.provider.model.is_empty() { "default" } else { s.provider.model.as_str() })
                            .width(260.0)
                            .show_ui(ui, |ui| {
                                for m in &self.models {
                                    ui.selectable_value(&mut s.provider.model, m.clone(), m);
                                }
                            });
                        if ui.button("⟳").on_hover_text(t(lang, "refresh_models")).clicked() {
                            refresh = true;
                        }
                    });
                    ui.end_row();
                    ui.label("");
                    ui.add(egui::TextEdit::singleline(&mut s.provider.model).desired_width(320.0).hint_text("model id"));
                    ui.end_row();
                }
                if matches!(s.provider.kind.as_str(), "ollama" | "openai" | "deepl") {
                    ui.label(t(lang, "base_url"));
                    ui.add(egui::TextEdit::singleline(&mut s.provider.base_url).desired_width(320.0).hint_text(match s.provider.kind.as_str() {
                        "ollama" => "http://localhost:11434",
                        "openai" => "http://localhost:1234 (LM Studio) / https://api.openai.com",
                        _ => "auto (api-free for :fx keys)",
                    }));
                    ui.end_row();
                }
                if s.provider.kind == "deepl" {
                    ui.label(t(lang, "deepl_glossary"));
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut s.provider.glossary_id).desired_width(260.0));
                        if ui.button("⟳").on_hover_text("DeepL glossaries").clicked() {
                            refresh = true;
                        }
                    });
                    ui.end_row();
                    if !self.models.is_empty() {
                        ui.label("");
                        egui::ComboBox::from_id_salt("dg").selected_text("…").show_ui(ui, |ui| {
                            for m in &self.models {
                                if ui.selectable_label(false, m).clicked() {
                                    s.provider.glossary_id = m.split(' ').next().unwrap_or("").to_string();
                                }
                            }
                        });
                        ui.end_row();
                    }
                    ui.label("Formality");
                    egui::ComboBox::from_id_salt("form")
                        .selected_text(if s.provider.formality.is_empty() { "default" } else { s.provider.formality.as_str() })
                        .show_ui(ui, |ui| {
                            for f in ["default", "more", "less", "prefer_more", "prefer_less"] {
                                ui.selectable_value(&mut s.provider.formality, f.to_string(), f);
                            }
                        });
                    ui.end_row();
                }
                ui.label("Batch");
                ui.add(egui::Slider::new(&mut s.provider.batch, 1..=50));
                ui.end_row();
                ui.label(t(lang, "languages"));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut s.src_lang).desired_width(50.0));
                    ui.label("→");
                    ui.add(egui::TextEdit::singleline(&mut s.tgt_lang).desired_width(50.0));
                });
                ui.end_row();
                ui.label(t(lang, "quotes"));
                egui::ComboBox::from_id_salt("q").selected_text(&s.quote_policy).show_ui(ui, |ui| {
                    for q in ["preserve", "target-uk", "target-uk-02bc"] {
                        ui.selectable_value(&mut s.quote_policy, q.to_string(), q);
                    }
                });
                ui.end_row();
                ui.label(t(lang, "tm_threshold"));
                ui.add(egui::Slider::new(&mut s.tm_threshold, 50..=100));
                ui.end_row();
                ui.label(t(lang, "tm_auto"));
                ui.horizontal(|ui| {
                    ui.radio_value(&mut s.tm_auto_insert, 100, "100%");
                    ui.radio_value(&mut s.tm_auto_insert, 101, "101% (context)");
                });
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut s.protect_numbers, t(lang, "protect_numbers"));
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut s.translate_ask_blocks, t(lang, "translate_ask"));
                ui.end_row();
                ui.label(t(lang, "ocr"));
                egui::ComboBox::from_id_salt("ocr").selected_text(s.ocr.clone()).show_ui(ui, |ui| {
                    for b in core::ocr::BACKENDS {
                        ui.selectable_value(&mut s.ocr, b.to_string(), *b);
                    }
                });
                ui.end_row();
                ui.label("PaddleOCR-VL-1.8").on_hover_text(t(lang, "paddle_hint"));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut s.paddle_url).desired_width(200.0)).on_hover_text(t(lang, "paddle_pipeline"));
                    if ui.small_button(t(lang, "check")).clicked() {
                        let ok = core::paddle::reachable(&s.paddle_url);
                        self.paddle_status = Some(format!("{}: {}", s.paddle_url, if ok { "OK" } else { "—" }));
                    }
                });
                ui.end_row();
                ui.label(t(lang, "paddle_vlm"));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut s.paddle_vlm_url).desired_width(200.0));
                    ui.add(egui::TextEdit::singleline(&mut s.paddle_vlm_model).desired_width(170.0));
                    if ui.small_button(t(lang, "check")).clicked() {
                        let ok = core::paddle::reachable(&s.paddle_vlm_url);
                        self.paddle_status = Some(format!("{}: {}", s.paddle_vlm_url, if ok { "OK" } else { "—" }));
                    }
                });
                ui.end_row();
                if let Some(st) = &self.paddle_status {
                    ui.label("");
                    ui.label(RichText::new(st).small().color(MUTED));
                    ui.end_row();
                }
                ui.label(t(lang, "font_override"));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut s.font_override).desired_width(260.0).hint_text("auto"));
                    if ui.button(t(lang, "browse")).clicked() {
                        if let Some(f) = rfd::FileDialog::new().add_filter("Font", &["ttf", "otf"]).pick_file() {
                            s.font_override = f.display().to_string();
                        }
                    }
                });
                ui.end_row();
                ui.label(t(lang, "pdfium_dir"));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut s.pdfium_dir).desired_width(260.0).hint_text("auto"));
                    if ui.button(t(lang, "browse")).clicked() {
                        if let Some(f) = rfd::FileDialog::new().pick_folder() {
                            s.pdfium_dir = f.display().to_string();
                        }
                    }
                });
                ui.end_row();
            });
            ui.separator();
            ui.label(t(lang, "dnt"));
            let mut dnt = s.do_not_translate.join("\n");
            if ui.add(egui::TextEdit::multiline(&mut dnt).desired_rows(3).desired_width(f32::INFINITY)).changed() {
                s.do_not_translate = dnt.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
            }
            ui.separator();
            ui.label(RichText::new(t(lang, "provider_sees")).small().color(MUTED));
            ui.horizontal(|ui| {
                if ui.add(primary("OK")).clicked() {
                    save = true;
                }
            });
        });
        if refresh {
            self.refresh_models();
        }
        if save {
            let _ = self.settings.save();
            self.reload_glossary_cache();
            if self.engine.is_none() && !self.settings.pdfium_dir.is_empty() {
                self.engine = PdfEngine::load(Some(Path::new(&self.settings.pdfium_dir))).ok().map(Arc::new);
            }
            if let Some(p) = self.project.as_mut() {
                p.doc.quote_policy = QuotePolicy::by_name(&self.settings.quote_policy);
                p.doc.src_lang = self.settings.src_lang.clone();
                p.doc.tgt_lang = self.settings.tgt_lang.clone();
            }
            self.logln("settings saved");
            open = false;
        }
        self.show_settings = open;
    }

    fn glossary_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_glossaries;
        let lang = self.lang;
        let Some(store) = &self.store else { return };
        let gl = store.glossaries().unwrap_or_default();
        let mut changed_sel = false;
        let mut msg: Option<String> = None;
        egui::Window::new(t(lang, "glossaries")).open(&mut open).default_size([860.0, 560.0]).show(ctx, |ui| {
            ui.columns(2, |cols| {
                let ui = &mut cols[0];
                ui.label(RichText::new(t(lang, "use_glossaries")).strong());
                egui::ScrollArea::vertical().id_salt("gl").max_height(260.0).show(ui, |ui| {
                    for g in &gl {
                        ui.horizontal(|ui| {
                            let mut on = self.settings.glossaries.contains(&g.id);
                            if ui.checkbox(&mut on, "").changed() {
                                if on {
                                    self.settings.glossaries.push(g.id);
                                } else {
                                    self.settings.glossaries.retain(|x| *x != g.id);
                                }
                                changed_sel = true;
                            }
                            if let Some(pos) = self.settings.glossaries.iter().position(|x| *x == g.id) {
                                ui.label(RichText::new(format!("{}", pos + 1)).strong().color(OK));
                                if ui.small_button("▲").clicked() && pos > 0 {
                                    self.settings.glossaries.swap(pos, pos - 1);
                                    changed_sel = true;
                                }
                            }
                            let label =
                                format!("{} · {} · {}→{} · {} · {}", g.name, g.kind, g.src_lang, g.tgt_lang, g.terms, g.category.clone().unwrap_or_default());
                            if ui.selectable_label(self.gui_glossary.selected == Some(g.id), label).clicked() {
                                self.gui_glossary.selected = Some(g.id);
                            }
                        });
                    }
                });
                ui.separator();
                ui.label(RichText::new(t(lang, "create")).strong());
                egui::Grid::new("newg").num_columns(2).show(ui, |ui| {
                    ui.label(t(lang, "name"));
                    ui.text_edit_singleline(&mut self.gui_glossary.new_name);
                    ui.end_row();
                    ui.label(t(lang, "category"));
                    ui.add(egui::TextEdit::singleline(&mut self.gui_glossary.new_cat).hint_text("лісове господарство/ДЗЗ"));
                    ui.end_row();
                    ui.label(t(lang, "kind"));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.gui_glossary.new_kind, "base".to_string(), "base");
                        ui.radio_value(&mut self.gui_glossary.new_kind, "temp".to_string(), "temp");
                    });
                    ui.end_row();
                });
                if ui.button(t(lang, "create")).clicked() && !self.gui_glossary.new_name.trim().is_empty() {
                    let cat = if self.gui_glossary.new_cat.trim().is_empty() { None } else { store.category_path(&self.gui_glossary.new_cat).ok().flatten() };
                    match store.create_glossary(
                        self.gui_glossary.new_name.trim(),
                        cat,
                        &self.gui_glossary.new_kind,
                        &self.settings.src_lang,
                        &self.settings.tgt_lang,
                        "gui",
                    ) {
                        Ok(id) => {
                            self.gui_glossary.selected = Some(id);
                            self.gui_glossary.new_name.clear();
                        }
                        Err(e) => msg = Some(format!("{}: {e}", t(lang, "error"))),
                    }
                }
                if let Ok((_, conflicts)) = store.merge(&self.settings.glossaries, &[]) {
                    if !conflicts.is_empty() {
                        ui.separator();
                        ui.label(RichText::new(t(lang, "conflicts")).strong().color(WARN));
                        for c in conflicts.iter().take(20) {
                            ui.label(format!("{}: «{}» ({}) ↔ «{}» ({})", c.src, c.a, c.a_from, c.b, c.b_from));
                        }
                    }
                }

                let ui = &mut cols[1];
                let Some(gid) = self.gui_glossary.selected else { return };
                ui.horizontal(|ui| {
                    if ui.button(t(lang, "import_csv")).clicked() {
                        if let Some(f) = rfd::FileDialog::new().add_filter("CSV/TSV", &["csv", "tsv", "txt"]).pick_file() {
                            msg = Some(match std::fs::read_to_string(&f).map_err(anyhow::Error::from).and_then(|s| store.import_csv(gid, &s, "user:gui")) {
                                Ok(n) => format!("{n} terms imported"),
                                Err(e) => format!("{}: {e}", t(lang, "error")),
                            });
                        }
                    }
                    if ui.button(t(lang, "export_tbx")).clicked() {
                        if let Some(f) = rfd::FileDialog::new().set_file_name("glossary.tbx").save_file() {
                            if let Ok(s) = store.export_tbx(gid) {
                                let _ = std::fs::write(f, s);
                            }
                        }
                    }
                });
                ui.label(RichText::new(t(lang, "add_term")).strong());
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.gui_glossary.term_src).desired_width(130.0).hint_text("source"));
                    ui.add(egui::TextEdit::singleline(&mut self.gui_glossary.term_tgt).desired_width(130.0).hint_text("target"));
                });
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.gui_glossary.term_url).desired_width(180.0).hint_text("URL"));
                    ui.checkbox(&mut self.gui_glossary.term_verified, t(lang, "verified"));
                    if ui.button("+").clicked() && !self.gui_glossary.term_src.trim().is_empty() {
                        let g = &self.gui_glossary;
                        let url = if g.term_url.trim().is_empty() { None } else { Some(g.term_url.trim()) };
                        let _ = store.upsert_term(
                            gid,
                            g.term_src.trim(),
                            g.term_tgt.trim(),
                            if g.term_verified { "verified" } else { "unverified" },
                            url,
                            None,
                            g.term_src.trim() == g.term_tgt.trim(),
                            "user:gui",
                        );
                        self.gui_glossary.term_src.clear();
                        self.gui_glossary.term_tgt.clear();
                        self.gui_glossary.term_url.clear();
                        changed_sel = true;
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical().id_salt("terms").show(ui, |ui| {
                    egui::Grid::new("tt").striped(true).num_columns(3).show(ui, |ui| {
                        for tr in store.terms(gid).unwrap_or_default() {
                            ui.label(&tr.src);
                            ui.label(&tr.tgt);
                            let col = if tr.status == "verified" { OK } else { WARN };
                            let r =
                                ui.label(RichText::new(if tr.status == "verified" { t(lang, "verified") } else { t(lang, "unverified") }).color(col).small());
                            if let Some(u) = &tr.source_url {
                                r.on_hover_text(u);
                            }
                            ui.end_row();
                        }
                    });
                });
            });
        });
        if let Some(m) = msg {
            self.logln(m);
        }
        if changed_sel {
            let _ = self.settings.save();
            self.reload_glossary_cache();
        }
        self.show_glossaries = open;
    }

    fn qa_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_qa;
        let lang = self.lang;
        let mut goto: Option<String> = None;
        let Some(r) = self.qa_report.clone() else {
            self.show_qa = false;
            return;
        };
        egui::Window::new(t(lang, "qa_report")).open(&mut open).default_size([720.0, 480.0]).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let col = if r.passed() { OK } else { BAD };
                ui.label(RichText::new(&r.status).strong().size(18.0).color(col));
                for (k, v) in &r.gates {
                    ui.label(RichText::new(format!("{k} {v}")).small().monospace().color(if v == "PASS" { OK } else { BAD }));
                }
            });
            ui.label(RichText::new(r.soft.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join(" · ")).small().color(MUTED));
            if let Some(out) = &self.last_output {
                ui.horizontal(|ui| {
                    if ui.button(t(lang, "open_file")).clicked() {
                        open_in_shell(out);
                    }
                    if ui.button(t(lang, "open_folder")).clicked() {
                        if let Some(d) = out.parent() {
                            open_in_shell(d);
                        }
                    }
                    if ui.button(t(lang, "open_html")).clicked() {
                        let html = PathBuf::from(format!("{}.qa.html", out.with_extension("").display()));
                        let _ = std::fs::write(&html, qa::to_html(&r));
                        open_in_shell(&html);
                    }
                });
            }
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for i in &r.issues {
                    ui.horizontal(|ui| {
                        let col = if i.severity == qa::Severity::Error { BAD } else { WARN };
                        ui.label(RichText::new(&i.gate).color(col).strong());
                        if let Some(s) = &i.segment {
                            if ui.link(s).clicked() {
                                goto = Some(s.clone());
                            }
                        }
                        ui.label(&i.message);
                    });
                }
            });
        });
        if let Some(id) = goto {
            self.show_locked = true;
            self.only_untranslated = false;
            self.part_filter = None;
            self.filter_text.clear();
            self.rebuild_rows();
            if let Some(i) = self.rows.iter().position(|r| self.seg_at(*r).map_or(false, |s| s.id == id)) {
                self.select(i);
            }
        }
        self.show_qa = open;
    }

    fn history_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_history;
        let lang = self.lang;
        let Some(store) = &self.store else { return };
        egui::Window::new(t(lang, "events")).open(&mut open).default_size([760.0, 460.0]).show(ctx, |ui| {
            match store.verify_chain() {
                Ok(None) => ui.colored_label(OK, t(lang, "chain_ok")),
                Ok(Some(id)) => ui.colored_label(BAD, format!("{} {id}", t(lang, "chain_bad"))),
                Err(e) => ui.colored_label(BAD, e.to_string()),
            };
            ui.separator();
            ui.label(RichText::new("Jobs").strong());
            for j in store.jobs(10).unwrap_or_default() {
                ui.label(
                    RichText::new(format!(
                        "{} · {} · {} · {}",
                        j["started_at"].as_str().unwrap_or(""),
                        j["document"].as_str().unwrap_or(""),
                        j["scenario"].as_str().unwrap_or(""),
                        j["target"].as_str().unwrap_or("—")
                    ))
                    .small(),
                );
            }
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for e in store.events(200).unwrap_or_default() {
                    ui.label(
                        RichText::new(format!(
                            "{} · {} · {} {} · {} · {}",
                            e.at,
                            e.actor,
                            e.entity,
                            e.entity_id.unwrap_or_default(),
                            e.action,
                            e.payload.unwrap_or_default().chars().take(120).collect::<String>()
                        ))
                        .small()
                        .monospace(),
                    );
                }
            });
            ui.separator();
            ui.label(RichText::new("Log").strong());
            for l in self.log.iter().rev().take(20) {
                ui.label(RichText::new(l).small());
            }
        });
        self.show_history = open;
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_about;
        egui::Window::new("td.cat").open(&mut open).resizable(false).show(ctx, |ui| {
            if let Some(m) = &self.mark {
                ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(m.id(), Vec2::new(48.0, 64.0))));
            }
            ui.label(RichText::new(format!("td.cat {}", env!("CARGO_PKG_VERSION"))).strong().size(18.0).color(INK));
            ui.label("Layout-preserving CAT translator for PDF, DOCX and PPTX.");
            ui.label("Перекладач PDF, DOCX і PPTX зі збереженням верстки.");
            ui.label(format!("PDFium: {}", self.engine.as_ref().map(|e| e.library_path.clone()).unwrap_or_else(|| "—".into())));
            ui.label(format!("DB: {}", Store::default_path().display()));
            ui.hyperlink_to("github.com/yevheniikhan/td.cat", "https://github.com/yevheniikhan/td.cat");
            ui.label(RichText::new("MIT OR Apache-2.0").small().color(MUTED));
        });
        self.show_about = open;
    }
}

impl eframe::App for TdApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_jobs(&ctx);
        // Drag & drop
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if let Some(p) = dropped.into_iter().next() {
            self.open_path(p);
        }
        self.hotkeys(&ctx);

        egui::Panel::top("cmd")
            .frame(egui::Frame::new().fill(SHEET).stroke(Stroke::new(1.0, RULE)).inner_margin(egui::Margin::symmetric(12, 8)))
            .show(ui, |ui| self.command_bar(ui));
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(b) = &self.busy {
                    ui.spinner();
                    ui.label(b);
                    let (d, n) = self.progress;
                    if n > 0 {
                        ui.add(egui::ProgressBar::new(d as f32 / n as f32).desired_width(200.0).desired_height(6.0).fill(INK).corner_radius(R0));
                        ui.label(RichText::new(format!("{d}/{n}")).small().monospace().color(MUTED));
                    }
                }
                ui.label(RichText::new(&self.status).small().color(INK2));
            });
        });
        if (self.project.is_some() || self.busy.is_some()) && self.workspace == Workspace::Segments {
            egui::Panel::left("left").default_size(280.0).min_size(240.0).resizable(true).show(ui, |ui| self.left_panel(ui));
            egui::Panel::right("right")
                .default_size(340.0)
                .min_size(280.0)
                .resizable(true)
                .show(ui, |ui| egui::ScrollArea::vertical().id_salt("right").show(ui, |ui| self.right_panel(ui)));
        }
        let is_pdf = self.project.as_ref().map_or(false, |p| p.doc.kind == DocKind::Pdf) && self.engine.is_some();
        egui::CentralPanel::default().show(ui, |ui| {
            if self.project.is_none() {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.22);
                    if let Some(m) = &self.mark {
                        ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(m.id(), Vec2::new(105.0, 140.0))));
                    }
                    ui.add_space(10.0);
                    ui.label(RichText::new("td.cat").size(34.0).strong().color(INK));
                    ui.label(RichText::new(t(self.lang, "tagline")).size(14.0).color(INK2));
                    ui.add_space(18.0);
                    if self.busy.is_none() && ui.add(primary(t(self.lang, "open")).min_size(Vec2::new(180.0, 32.0))).clicked() {
                        self.open_dialog();
                    }
                    ui.add_space(8.0);
                    ui.label(RichText::new(t(self.lang, "drop_hint")).small().color(MUTED));
                    if self.engine.is_none() {
                        ui.add_space(14.0);
                        ui.label(RichText::new(t(self.lang, "pdfium_missing")).small().color(WARN));
                    }
                });
                return;
            }
            if self.workspace == Workspace::Rebuild {
                self.rebuild_view(ui);
                return;
            }
            egui::Panel::bottom("editor").resizable(true).default_size(210.0).show(ui, |ui| self.editor_panel(ui));
            if is_pdf {
                egui::Panel::bottom("grid").resizable(true).default_size(ui.available_height() * 0.42).show(ui, |ui| self.grid(ui));
                egui::CentralPanel::default().show(ui, |ui| self.preview(ui));
            } else {
                egui::CentralPanel::default().show(ui, |ui| self.grid(ui));
            }
        });

        if self.show_settings {
            self.settings_window(&ctx);
        }
        if self.show_glossaries {
            self.glossary_window(&ctx);
        }
        if self.show_qa {
            self.qa_window(&ctx);
        }
        if self.show_history {
            self.history_window(&ctx);
        }
        if self.show_about {
            self.about_window(&ctx);
        }
        if self.show_blocks {
            self.blocks_window(&ctx);
        }
        if self.show_versions {
            self.versions_window(&ctx);
        }
        if self.show_preflight {
            self.preflight_window(&ctx);
        }
    }
}

// ---------------------------------------------------------------------- helpers

fn provider_label(k: &str) -> &'static str {
    match k {
        "deepl" => "DeepL",
        "gemini" => "Google Gemini",
        "claude" => "Anthropic Claude",
        "ollama" => "Ollama (local)",
        "openai" => "OpenAI-compatible",
        "pseudo" => "Pseudo (test layout)",
        "copy" => "Copy source",
        _ => "?",
    }
}

fn env_hint(k: &str) -> &'static str {
    match k {
        "deepl" => "or DEEPL_AUTH_KEY",
        "gemini" => "or GEMINI_API_KEY",
        "claude" => "or ANTHROPIC_API_KEY",
        "openai" => "or OPENAI_API_KEY",
        _ => "",
    }
}

fn status_rich(lang: Lang, s: SegStatus) -> RichText {
    let (k, col) = match s {
        SegStatus::NotTranslated => ("st_not", MUTED),
        SegStatus::Translated => ("st_tr", ACCENT),
        SegStatus::Reviewed => ("st_rev", OK),
        SegStatus::Approved => ("st_app", INK),
        SegStatus::Rejected => ("st_rej", BAD),
    };
    RichText::new(t(lang, k)).color(col).strong()
}

fn kind_short(k: BlockKind) -> &'static str {
    match k {
        BlockKind::Paragraph => "para",
        BlockKind::Heading => "heading",
        BlockKind::ListItem => "list",
        BlockKind::TableCell => "cell",
        BlockKind::Caption => "caption",
        BlockKind::PageHeader => "header",
        BlockKind::PageFooter => "footer",
        BlockKind::PageNumber => "page-no",
        BlockKind::Footnote => "footnote",
        BlockKind::Formula => "formula",
        BlockKind::Code => "code",
        BlockKind::Shape => "shape",
        BlockKind::Other => "other",
    }
}

fn short_part(name: &str) -> String {
    name.rsplit('/').next().unwrap_or(name).trim_end_matches(".xml").to_string()
}

fn one_line(s: &str) -> String {
    let t: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > 240 {
        t.chars().take(240).collect::<String>() + "…"
    } else {
        t
    }
}

fn open_in_shell(p: &Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(p).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(p).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(p).spawn();
    }
}
