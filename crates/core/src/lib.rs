//! # tdcat-core
//!
//! The pipeline that ties the crates together:
//!
//! ```text
//! open (PDF | DOCX | PPTX) → IR → incremental reuse → TM (100 % / 101 %) → provider (protect →
//! translate → restore → tag check) → review → assemble (overlay PDF | DOCX | PPTX) → QA
//! ```
//!
//! Every step is a pure function over the IR plus the local store, so the GUI, the CLI and
//! the MCP server all share exactly the same behaviour.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tdcat_ir::*;
use tdcat_providers::{Provider, ProviderConfig, Seg, Term};
use tdcat_segment as seg;
use tdcat_store::Store;

pub use tdcat_cat as cat;
pub use tdcat_ir as ir;
pub use tdcat_ooxml as ooxml;
pub use tdcat_pdf as pdf;
pub use tdcat_providers as providers;
pub use tdcat_qa as qa;
pub use tdcat_rebuild as rebuild;

pub mod ocr;
pub mod paddle;
pub mod verify;
pub use tdcat_store as store;

/// User settings (stored as JSON next to the database).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub provider: ProviderConfig,
    pub src_lang: String,
    pub tgt_lang: String,
    /// `preserve | target-uk | target-uk-02bc`
    pub quote_policy: String,
    pub mode: String,
    /// Minimum fuzzy score shown in the TM panel.
    pub tm_threshold: u8,
    /// Insert TM matches ≥ this score automatically (100 = exact, 101 = context only).
    pub tm_auto_insert: u8,
    pub protect_numbers: bool,
    /// Extra "do not translate" strings (product names, Latin binomials…).
    pub do_not_translate: Vec<String>,
    /// Glossary IDs in priority order.
    pub glossaries: Vec<i64>,
    /// Force this TTF/OTF for PDF overlay.
    pub font_override: String,
    /// Translate repeated headers/footers ("ask" blocks) too.
    pub translate_ask_blocks: bool,
    pub ui_lang: String,
    pub pdfium_dir: String,
    /// OCR for scanned PDF pages: auto | paddle | paddle-vlm | windows | tesseract | vision | off
    pub ocr: String,
    /// PaddleOCR-VL-1.8 pipeline server (`paddlex --serve --pipeline PaddleOCR-VL-1.8`).
    pub paddle_url: String,
    /// PaddleOCR-VL recogniser, OpenAI-compatible (`paddleocr genai_server`, vLLM, llama.cpp, Ollama).
    pub paddle_vlm_url: String,
    pub paddle_vlm_model: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            provider: ProviderConfig::default(),
            src_lang: "en".into(),
            tgt_lang: "uk".into(),
            quote_policy: "target-uk".into(),
            mode: "B".into(),
            tm_threshold: 70,
            tm_auto_insert: 100,
            protect_numbers: true,
            do_not_translate: vec![],
            glossaries: vec![],
            font_override: String::new(),
            translate_ask_blocks: false,
            ui_lang: "uk".into(),
            pdfium_dir: String::new(),
            ocr: "auto".into(),
            paddle_url: "http://127.0.0.1:8080".into(),
            paddle_vlm_url: "http://127.0.0.1:8118/v1".into(),
            paddle_vlm_model: "PaddleOCR-VL-1.8-0.9B".into(),
        }
    }
}

impl Settings {
    pub fn default_path() -> PathBuf {
        Store::default_path().with_file_name("settings.json")
    }
    pub fn load() -> Settings {
        std::fs::read_to_string(Self::default_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    pub fn save(&self) -> Result<()> {
        let p = Self::default_path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(p, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}

/// An open document: original bytes + IR.
pub struct Project {
    pub path: PathBuf,
    pub original: Vec<u8>,
    pub doc: Document,
    /// Last stored commit of this IR.
    pub head: Option<String>,
}

/// Serialized project file (`*.tdcat.json`).
#[derive(Serialize, Deserialize)]
struct ProjectFile {
    tdcat_project: u32,
    original_path: String,
    head: Option<String>,
    ir: Document,
}

impl Project {
    /// Open a PDF, DOCX or PPTX (or a saved `*.tdcat.json` project).
    pub fn open(path: &Path, engine: Option<&pdf::PdfEngine>, settings: &Settings) -> Result<Project> {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if name.ends_with(".tdcat.json") {
            let pf: ProjectFile = serde_json::from_str(&std::fs::read_to_string(path)?)?;
            let orig = PathBuf::from(&pf.original_path);
            let original = std::fs::read(&orig).with_context(|| format!("original file {} not found", orig.display()))?;
            if sha256_hex(&original) != pf.ir.sha256 {
                bail!("{} changed since the project was saved; open the new version directly to reuse translations incrementally", orig.display());
            }
            return Ok(Project { path: orig, original, doc: pf.ir, head: pf.head });
        }
        let original = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let kind = DocKind::from_path(path).ok_or_else(|| anyhow!("unsupported file type: {name} (PDF, DOCX, PPTX)"))?;
        let mut doc = match kind {
            DocKind::Pdf => engine.ok_or_else(|| anyhow!("PDF support needs the PDFium library (pdfium.dll)"))?.parse(&original, &name)?,
            _ => ooxml::parse(&original, &name, kind)?,
        };
        doc.src_lang = settings.src_lang.clone();
        doc.tgt_lang = settings.tgt_lang.clone();
        doc.quote_policy = QuotePolicy::by_name(&settings.quote_policy);
        doc.mode = if settings.mode == "A" { Mode::A } else { Mode::B };
        if settings.translate_ask_blocks {
            for p in doc.parts.iter_mut() {
                for b in p.blocks.iter_mut().filter(|b| b.translate == Translate::Ask) {
                    b.translate = Translate::Yes;
                }
            }
        }
        let mut p = Project { path: path.to_path_buf(), original, doc, head: None };
        if let (DocKind::Pdf, Some(e)) = (kind, engine) {
            if settings.ocr != "off" && p.doc.meta.iter().any(|(k, v)| k.ends_with(":scan") && v == "true") {
                if let Err(err) = ocr::ocr_project(&mut p, e, &settings.ocr, settings, |_, _| {}) {
                    p.doc.meta.insert("ocr:error".into(), err.to_string());
                }
            }
        }
        Ok(p)
    }

    pub fn save_project(&self, path: &Path) -> Result<()> {
        let pf = ProjectFile { tdcat_project: 1, original_path: self.path.display().to_string(), head: self.head.clone(), ir: self.doc.clone() };
        std::fs::write(path, serde_json::to_string(&pf)?)?;
        Ok(())
    }

    /// Default output path: `report.docx` → `report.uk.docx`.
    pub fn default_output(&self) -> PathBuf {
        let stem = self.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "out".into());
        let ext = self.path.extension().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        self.path.with_file_name(format!("{stem}.{}.{ext}", self.doc.tgt_lang))
    }

    /// Store a snapshot of the IR in the store; returns the commit id.
    pub fn commit(&mut self, store: &Store, message: &str) -> Result<String> {
        let id = store.commit(&self.doc, self.head.as_deref(), message)?;
        self.head = Some(id.clone());
        Ok(id)
    }
}

/// Reuse translations of unchanged segments from the latest stored version of a file with the
/// same name (concept, layer 11). Returns the number of reused segments.
pub fn incremental_reuse(p: &mut Project, store: &Store) -> Result<usize> {
    let Some(prev_id) = store.latest_commit_by_name(&p.doc.src)? else { return Ok(0) };
    let prev = store.load_commit(&prev_id)?;
    p.head = Some(prev_id.clone());
    // Block decisions made by the user (translate yes/no/ask) survive re-parsing.
    let user_blocks: BTreeMap<&str, (Translate, Option<String>)> = prev
        .parts
        .iter()
        .flat_map(|pt| pt.blocks.iter())
        .filter(|b| b.why.as_deref() == Some("set by user"))
        .map(|b| (b.id.as_str(), (b.translate, b.why.clone())))
        .collect();
    for b in p.doc.parts.iter_mut().flat_map(|pt| pt.blocks.iter_mut()) {
        if let Some((t, w)) = user_blocks.get(b.id.as_str()) {
            b.translate = *t;
            b.why = w.clone();
        }
    }
    let same_file = prev.sha256 == p.doc.sha256;
    let mut by_hash: BTreeMap<String, &Segment> = BTreeMap::new();
    for s in prev.segments().filter(|s| s.target.is_some()) {
        by_hash.entry(format!("{}|{}", s.src_hash, s.source)).or_insert(s);
    }
    let mut n = 0;
    for part in p.doc.parts.iter_mut() {
        for b in part.blocks.iter_mut() {
            for s in b.segments.iter_mut().filter(|s| s.target.is_none() && !s.locked) {
                if let Some(old) = by_hash.get(&format!("{}|{}", s.src_hash, s.source)) {
                    s.target = old.target.clone();
                    s.status = old.status;
                    // Same file: keep the original origin; new version: a document match (PerfectMatch).
                    if same_file {
                        s.origin = old.origin;
                        s.match_score = old.match_score;
                        s.note = old.note.clone();
                    } else {
                        s.origin = Origin::DocumentMatch;
                        s.match_score = Some(101);
                    }
                    s.provider = old.provider.clone();
                    n += 1;
                }
            }
        }
    }
    Ok(n)
}

/// Pre-translate from TM: insert matches ≥ `auto_insert`, record the best score for others.
pub fn apply_tm(p: &mut Project, store: &Store, settings: &Settings) -> Result<(usize, usize)> {
    let mut inserted = 0;
    let mut fuzzy = 0;
    let ids: Vec<String> = p.doc.translatable().filter(|(_, s)| s.target.is_none()).map(|(_, s)| s.id.clone()).collect();
    for id in ids {
        let (prev, next) = p.doc.context_of(&id);
        let src = p.doc.segment_mut(&id).unwrap().source.clone();
        let m = store.tm_lookup(&src, &p.doc.src_lang, &p.doc.tgt_lang, prev.as_deref(), next.as_deref(), settings.tm_threshold, 1)?;
        if let Some(best) = m.first() {
            let s = p.doc.segment_mut(&id).unwrap();
            s.match_score = Some(best.score);
            if best.score >= settings.tm_auto_insert.max(100) || (best.score >= 100 && settings.tm_auto_insert <= 100) {
                // Exact matches can still carry different numbers in tags → check.
                if seg::check_tags(&s.source, &best.tgt).is_ok() {
                    s.target = Some(best.tgt.clone());
                    s.origin = Origin::Tm;
                    s.status = SegStatus::Translated;
                    s.provider = Some("tm".into());
                    inserted += 1;
                    continue;
                }
            }
            fuzzy += 1;
        }
    }
    Ok((inserted, fuzzy))
}

/// Options for machine translation.
pub struct TranslateOptions<'a> {
    pub glossary: Vec<(String, String)>,
    pub do_not_translate: Vec<String>,
    pub protect_numbers: bool,
    /// Only segments without a target.
    pub only_empty: bool,
    /// Restrict to these segment IDs (empty = all).
    pub only_ids: Vec<String>,
    pub progress: Option<&'a mut dyn FnMut(usize, usize)>,
    /// Segments per provider call (progress granularity).
    pub chunk: usize,
}

impl Default for TranslateOptions<'_> {
    fn default() -> Self {
        TranslateOptions { glossary: vec![], do_not_translate: vec![], protect_numbers: true, only_empty: true, only_ids: vec![], progress: None, chunk: 20 }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TranslateStats {
    pub sent: usize,
    pub ok: usize,
    pub repaired: usize,
    pub tag_problems: usize,
    pub placeholder_problems: usize,
}

/// Repair what can be repaired safely: drop invented tags, append lost standalone tags.
pub fn repair_tags(source: &str, target: &str) -> String {
    let chk = seg::check_tags(source, target);
    if chk.is_ok() {
        return target.to_string();
    }
    let src_ids: Vec<String> = seg::tag_signature(source);
    let mut items: Vec<seg::Inline> = seg::parse(target)
        .into_iter()
        .filter(|i| match i {
            seg::Inline::Empty(id) => src_ids.contains(&format!("x{id}")),
            seg::Inline::Open(id) => src_ids.contains(&format!("g{id}")),
            seg::Inline::Close(id) => src_ids.contains(&format!("/g{id}")),
            seg::Inline::Text(_) => true,
        })
        .collect();
    let have: Vec<String> = seg::tag_signature(&seg::serialize(&items));
    for s in &src_ids {
        if s.starts_with('x') && !have.contains(s) {
            items.push(seg::Inline::Empty(s[1..].to_string()));
        }
    }
    seg::serialize(&items)
}

/// Machine-translate segments with a provider.
pub fn translate(p: &mut Project, provider: &dyn Provider, opts: &mut TranslateOptions) -> Result<TranslateStats> {
    let popts = seg::ProtectOptions { do_not_translate: opts.do_not_translate.clone(), numbers: opts.protect_numbers };
    let ns = seg::NumberStyle::for_lang(&p.doc.tgt_lang);
    let todo: Vec<(String, String)> = p
        .doc
        .translatable()
        .filter(|(_, s)| !opts.only_empty || s.target.is_none())
        .filter(|(_, s)| opts.only_ids.is_empty() || opts.only_ids.contains(&s.id))
        .map(|(_, s)| (s.id.clone(), s.source.clone()))
        .collect();
    let all: Vec<&Segment> = p.doc.segments().collect();
    let pos: BTreeMap<&str, usize> = all.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();
    let mut tables = BTreeMap::new();
    let mut segs = vec![];
    for (id, src) in &todo {
        let (protected, table) = seg::protect(src, &popts);
        tables.insert(id.clone(), table);
        let i = pos[id.as_str()];
        segs.push(Seg {
            id: id.clone(),
            text: protected,
            context_before: i.checked_sub(1).map(|j| seg::plain_text(&all[j].source)),
            context_after: all.get(i + 1).map(|s| seg::plain_text(&s.source)),
        });
    }
    let terms: Vec<Term> = opts.glossary.iter().map(|(s, t)| Term { src: s.clone(), tgt: t.clone() }).collect();
    let mut stats = TranslateStats { sent: segs.len(), ..Default::default() };
    let total = segs.len();
    let mut done = 0;
    let name = provider.name();
    for chunk in segs.chunks(opts.chunk.max(1)) {
        let out = provider.translate(chunk, &p.doc.src_lang, &p.doc.tgt_lang, &terms)?;
        for t in out {
            let Some(table) = tables.get(&t.id) else { continue };
            let (restored, missing, extra) = seg::restore(&t.text, table, ns);
            if !missing.is_empty() || !extra.is_empty() {
                stats.placeholder_problems += 1;
            }
            let src = p.doc.segment_mut(&t.id).map(|s| s.source.clone()).unwrap_or_default();
            let mut text = restored;
            if !seg::check_tags(&src, &text).is_ok() {
                let fixed = repair_tags(&src, &text);
                if seg::check_tags(&src, &fixed).is_ok() {
                    stats.repaired += 1;
                    text = fixed;
                } else {
                    stats.tag_problems += 1;
                }
            }
            if let Some(s) = p.doc.segment_mut(&t.id) {
                if text.trim().is_empty() {
                    continue;
                }
                let tags_ok = seg::check_tags(&s.source, &text).is_ok();
                s.target = Some(text);
                s.status = SegStatus::Translated;
                s.origin = Origin::Mt;
                s.provider = Some(name.clone());
                s.match_score = None;
                s.note = if tags_ok && missing.is_empty() { None } else { Some(format!("check: tags/placeholders (missing {missing:?})")) };
                if tags_ok {
                    stats.ok += 1;
                }
            }
        }
        done += chunk.len();
        if let Some(cb) = opts.progress.as_mut() {
            cb(done, total);
        }
    }
    Ok(stats)
}

/// Change a segment status (CAT state machine), log it, and feed the TM on review/approval.
pub fn set_status(p: &mut Project, store: &Store, seg_id: &str, new: SegStatus, actor: &str) -> Result<()> {
    let (prev, next) = p.doc.context_of(seg_id);
    let (src_lang, tgt_lang, sha) = (p.doc.src_lang.clone(), p.doc.tgt_lang.clone(), p.doc.sha256.clone());
    let s = p.doc.segment_mut(seg_id).ok_or_else(|| anyhow!("segment {seg_id} not found"))?;
    if s.status != new && !s.status.can_go_to(new) {
        bail!("{} → {} is not allowed", s.status.as_str(), new.as_str());
    }
    if s.target.is_none() && new != SegStatus::NotTranslated {
        bail!("segment has no translation");
    }
    let from = s.status;
    s.status = new;
    if matches!(new, SegStatus::Reviewed | SegStatus::Approved) || (new == SegStatus::Translated && actor.starts_with("user")) {
        if let Some(t) = &s.target {
            store.tm_add(&s.source, t, &src_lang, &tgt_lang, prev.as_deref(), next.as_deref(), if actor.starts_with("user") { "human" } else { "approved" })?;
        }
    }
    store.record_version(seg_id, &sha, None, s.target.as_deref(), new.as_str(), "human", s.match_score, s.provider.as_deref(), actor)?;
    store.log_event(actor, "segment", seg_id, "status", &serde_json::json!({"from": from.as_str(), "to": new.as_str()}))?;
    Ok(())
}

/// Edit a target by hand (from the editor or MCP). Validates tags; status → translated.
pub fn edit_target(p: &mut Project, store: &Store, seg_id: &str, markup: &str, actor: &str) -> Result<seg::TagCheck> {
    let sha = p.doc.sha256.clone();
    let s = p.doc.segment_mut(seg_id).ok_or_else(|| anyhow!("segment {seg_id} not found"))?;
    if s.locked {
        bail!("segment is locked");
    }
    let chk = seg::check_tags(&s.source, markup);
    let before = s.target.clone();
    s.target = Some(markup.to_string());
    s.origin = Origin::Human;
    if s.status == SegStatus::NotTranslated || s.status == SegStatus::Approved || s.status == SegStatus::Rejected {
        s.status = SegStatus::Translated;
    }
    store.record_version(seg_id, &sha, None, Some(markup), s.status.as_str(), "human", s.match_score, Some(actor), actor)?;
    store.log_event(actor, "segment", seg_id, "edit", &serde_json::json!({"before": before, "after": markup}))?;
    Ok(chk)
}

/// Result of assembly.
pub struct Assembled {
    pub path: PathBuf,
    pub layout: Vec<qa::LayoutInfo>,
}

/// Build the translated file next to the original (or at `out`).
pub fn assemble(p: &Project, out: Option<&Path>, engine: Option<&pdf::PdfEngine>, settings: &Settings) -> Result<Assembled> {
    let out = out.map(Path::to_path_buf).unwrap_or_else(|| p.default_output());
    let mut layout = vec![];
    let bytes = match p.doc.kind {
        DocKind::Pdf if p.doc.mode == Mode::A => {
            let r = rebuild_pdf(p, engine, settings)?;
            r.pdf
        }
        DocKind::Pdf => {
            let e = engine.ok_or_else(|| anyhow!("PDF assembly needs PDFium"))?;
            let fonts = overlay_fonts(settings)?;
            let (b, rep) = e.assemble_overlay(&p.original, &p.doc, &fonts)?;
            layout = rep
                .into_iter()
                .map(|r| qa::LayoutInfo {
                    block: r.block,
                    page: r.page,
                    overflow_pt: r.overflow_pt,
                    size_orig: r.size_orig,
                    size_used: r.size_used,
                    missing_glyphs: r.missing_glyphs,
                })
                .collect();
            b
        }
        _ => ooxml::write(&p.original, &p.doc)?,
    };
    std::fs::write(&out, bytes).with_context(|| format!("writing {}", out.display()))?;
    Ok(Assembled { path: out, layout })
}

fn overlay_fonts(settings: &Settings) -> Result<pdf::FontSet> {
    let fonts = pdf::FontSet::discover(if settings.font_override.is_empty() { None } else { Some(Path::new(&settings.font_override)) });
    if fonts.is_empty() {
        bail!("no TrueType font with Cyrillic found; set a font in Settings (e.g. C:\\Windows\\Fonts\\arial.ttf)");
    }
    Ok(fonts)
}

/// Mode A result: the reflowed PDF plus the Typst source it was compiled from.
pub struct Rebuilt {
    pub pdf: Vec<u8>,
    pub typst: String,
    pub pages: usize,
}

/// Build the semantic model; for PDFs figures are cut from the overlay-translated PDF so the
/// labels inside diagrams are translated too.
pub fn rebuild_model(p: &Project, engine: Option<&pdf::PdfEngine>, settings: &Settings) -> Result<rebuild::Model> {
    let fig_src = match (p.doc.kind, engine) {
        (DocKind::Pdf, Some(e)) => match overlay_fonts(settings).and_then(|f| e.assemble_overlay(&p.original, &p.doc, &f)) {
            Ok((b, _)) => Some(b),
            Err(_) => Some(p.original.clone()),
        },
        _ => None,
    };
    rebuild::build_model(&p.doc, engine, fig_src.as_deref())
}

/// Mode A: IR → Typst → new PDF with reflow (works for PDF, DOCX and PPTX sources).
pub fn rebuild_pdf(p: &Project, engine: Option<&pdf::PdfEngine>, settings: &Settings) -> Result<Rebuilt> {
    let m = rebuild_model(p, engine, settings)?;
    let (pdf, typst) = rebuild::typst_out::render_pdf(&m)?;
    let pages = engine.and_then(|e| e.page_count(&pdf).ok()).unwrap_or(0);
    Ok(Rebuilt { pdf, typst, pages })
}

/// The document "translated" into itself: every segment's target is its source, the target
/// language is the source language and quotes stay as they are. Rebuilding this view gives a
/// clean new PDF/DOCX/PPTX of the original text: reflowed (mode A), re-typeset over a scan
/// (mode B), or converted between formats, with no translation at all.
pub fn source_view(p: &Project) -> Project {
    let mut q = Project { path: p.path.clone(), original: p.original.clone(), doc: p.doc.clone(), head: p.head.clone() };
    q.doc.tgt_lang = q.doc.src_lang.clone();
    q.doc.quote_policy.name = "preserve".into();
    for part in q.doc.parts.iter_mut() {
        for b in part.blocks.iter_mut() {
            for sg in b.segments.iter_mut() {
                if !sg.locked {
                    sg.target = Some(sg.source.clone());
                }
            }
        }
    }
    q
}

/// [`export_as`] of the [`source_view`]: rebuild without translating.
pub fn export_source(p: &Project, fmt: &str, out: &Path, engine: Option<&pdf::PdfEngine>, settings: &Settings, dpi: f32) -> Result<Vec<PathBuf>> {
    let mut s = settings.clone();
    s.tgt_lang = s.src_lang.clone();
    s.quote_policy = "preserve".into();
    export_as(&source_view(p), fmt, out, engine, &s, dpi)
}

/// A rebuild with its verification.
pub struct Checked {
    pub pdf: Vec<u8>,
    pub typst: String,
    pub check: verify::RebuildCheck,
    pub report_html: String,
}

/// The main workflow: rebuild the document into a clean new layout (mode A) and verify the
/// result: completeness, reading order, figures, overflow, orphan headings, type sizes and
/// reproducibility (the model is compiled twice and the bytes compared). `translated = false`
/// rebuilds the original text; `true` uses the translation in the IR.
pub fn rebuild_checked(p: &Project, engine: &pdf::PdfEngine, settings: &Settings, translated: bool) -> Result<Checked> {
    let view;
    let (q, s) = if translated {
        (p, settings.clone())
    } else {
        view = source_view(p);
        let mut s = settings.clone();
        s.tgt_lang = s.src_lang.clone();
        s.quote_policy = "preserve".into();
        (&view, s)
    };
    let m = rebuild_model(q, Some(engine), &s)?;
    let (pdf, typst) = rebuild::typst_out::render_pdf(&m)?;
    let (again, _) = rebuild::typst_out::render_pdf(&m)?;
    let pages_source = if p.doc.kind == DocKind::Pdf { p.doc.parts.iter().filter(|x| x.kind == PartKind::Page).count() } else { 0 };
    let check = verify::check(engine, &m, &pdf, pages_source, pdf == again)?;
    let title = p.path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
    let original = if p.doc.kind == DocKind::Pdf { Some(p.original.as_slice()) } else { None };
    let report_html = verify::report_html(engine, &check, &title, original, &pdf);
    Ok(Checked { pdf, typst, check, report_html })
}

/// Output formats of [`export_as`].
pub const EXPORT_FORMATS: &[(&str, &str)] = &[
    ("pdf-a", "PDF, mode A (reflow, Typst)"),
    ("pdf-b", "PDF, mode B (overlay)"),
    ("docx", "DOCX, flow (editable)"),
    ("docx-fixed", "DOCX, fixed layout (one page = one page)"),
    ("pptx-fixed", "PPTX, one page = one slide"),
    ("png", "PNG per page"),
    ("jpg", "JPEG per page"),
    ("typ", "Typst source"),
    ("pdf-ocr", "PDF, searchable original (invisible OCR text layer)"),
    ("pdf-x", "PDF/X-3, CMYK for print (Ghostscript)"),
    ("pdf-cmyk", "PDF, CMYK (Ghostscript)"),
];

/// Produce one output format from the same IR (concept: "three outputs from one IR").
/// Returns the written files (raster formats write one file per page).
pub fn export_as(p: &Project, fmt: &str, out: &Path, engine: Option<&pdf::PdfEngine>, settings: &Settings, dpi: f32) -> Result<Vec<PathBuf>> {
    let need_engine = || engine.ok_or_else(|| anyhow!("this output needs PDFium"));
    let write = |path: &Path, bytes: &[u8]| -> Result<Vec<PathBuf>> {
        std::fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))?;
        Ok(vec![path.to_path_buf()])
    };
    match fmt {
        "pdf-a" => write(out, &rebuild_pdf(p, engine, settings)?.pdf),
        "typ" => write(out, rebuild_pdf(p, engine, settings)?.typst.as_bytes()),
        "pdf-b" => {
            if p.doc.kind != DocKind::Pdf {
                bail!("mode B overlay applies to PDF sources; use pdf-a for DOCX/PPTX");
            }
            let (b, _) = need_engine()?.assemble_overlay(&p.original, &p.doc, &overlay_fonts(settings)?)?;
            write(out, &b)
        }
        "docx" => {
            let m = rebuild_model(p, engine, settings)?;
            write(out, &rebuild::docx_flow::render_docx(&m)?)
        }
        "docx-fixed" | "pptx-fixed" => {
            if p.doc.kind != DocKind::Pdf {
                bail!("fixed layouts are built from PDF sources");
            }
            let e = need_engine()?;
            let fonts = overlay_fonts(settings).unwrap_or_default();
            let b = if fmt == "docx-fixed" {
                rebuild::fixed::render_docx_fixed(&p.doc, e, &p.original, &fonts)?
            } else {
                rebuild::fixed::render_pptx_fixed(&p.doc, e, &p.original, &fonts)?
            };
            write(out, &b)
        }
        "pdf-x" | "pdf-cmyk" => {
            // Translated PDF (A or B by the project mode) → CMYK through Ghostscript.
            let e = need_engine()?;
            let src = match (p.doc.kind, p.doc.mode) {
                (DocKind::Pdf, Mode::B) => e.assemble_overlay(&p.original, &p.doc, &overlay_fonts(settings)?)?.0,
                _ => rebuild_pdf(p, engine, settings)?.pdf,
            };
            let tmp = std::env::temp_dir().join(format!("tdcat-rgb-{}.pdf", std::process::id()));
            std::fs::write(&tmp, &src)?;
            let r = pdf::prepress::to_cmyk(&tmp, out, fmt == "pdf-x");
            let _ = std::fs::remove_file(&tmp);
            r?;
            Ok(vec![out.to_path_buf()])
        }
        "pdf-ocr" => {
            if !p.doc.meta.keys().any(|k| k.ends_with(":ocr")) {
                bail!("no OCR text in this document (no scanned pages, or OCR is off)");
            }
            let b = need_engine()?.add_invisible_text(&p.original, &p.doc, &overlay_fonts(settings)?)?;
            write(out, &b)
        }
        "png" | "jpg" => {
            let e = need_engine()?;
            let pdf_bytes = match (p.doc.kind, p.doc.mode) {
                (DocKind::Pdf, Mode::B) => e.assemble_overlay(&p.original, &p.doc, &overlay_fonts(settings)?)?.0,
                _ => rebuild_pdf(p, engine, settings)?.pdf,
            };
            let n = e.page_count(&pdf_bytes)?;
            let stem = out.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "page".into());
            let mut files = vec![];
            for i in 0..n {
                let path = out.with_file_name(format!("{stem}-{:03}.{fmt}", i + 1));
                let img = e.export_raster(&pdf_bytes, i, dpi, if fmt == "jpg" { Some(90) } else { None })?;
                std::fs::write(&path, img)?;
                files.push(path);
            }
            Ok(files)
        }
        other => bail!("unknown output format {other}; one of: {}", EXPORT_FORMATS.iter().map(|f| f.0).collect::<Vec<_>>().join(", ")),
    }
}

/// Run QA.
pub fn run_qa(p: &Project, layout: &[qa::LayoutInfo], glossary: &[(String, String)], settings: &Settings) -> qa::Report {
    let mut manifest = BTreeMap::new();
    manifest.insert("kind".into(), p.doc.kind.as_str().into());
    manifest.insert("mode".into(), if p.doc.mode == Mode::A { "A" } else { "B" }.into());
    manifest.insert("quote_policy".into(), p.doc.quote_policy.name.clone());
    manifest.insert("provider".into(), settings.provider.kind.clone());
    manifest.insert("generator".into(), format!("td.cat {}", env!("CARGO_PKG_VERSION")));
    qa::check(&p.doc, layout, glossary, manifest)
}

/// SSIM of two equally sized greyscale images (8×8 windows, standard constants).
pub fn ssim(a: &image::GrayImage, b: &image::GrayImage) -> f32 {
    let (w, h) = a.dimensions();
    if (w, h) != b.dimensions() || w < 8 || h < 8 {
        return 1.0;
    }
    let (c1, c2) = ((0.01f64 * 255.0).powi(2), (0.03f64 * 255.0).powi(2));
    let mut total = 0.0;
    let mut n = 0;
    for y in (0..h - 7).step_by(4) {
        for x in (0..w - 7).step_by(4) {
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for dy in 0..8 {
                for dx in 0..8 {
                    let va = a.get_pixel(x + dx, y + dy)[0] as f64;
                    let vb = b.get_pixel(x + dx, y + dy)[0] as f64;
                    sa += va;
                    sb += vb;
                    saa += va * va;
                    sbb += vb * vb;
                    sab += va * vb;
                }
            }
            let (ma, mb) = (sa / 64.0, sb / 64.0);
            let (va, vb, cov) = (saa / 64.0 - ma * ma, sbb / 64.0 - mb * mb, sab / 64.0 - ma * mb);
            total += ((2.0 * ma * mb + c1) * (2.0 * cov + c2)) / ((ma * ma + mb * mb + c1) * (va + vb + c2));
            n += 1;
        }
    }
    if n == 0 {
        1.0
    } else {
        (total / n as f64) as f32
    }
}

/// Verify the assembled file (concept, layer 14): re-parse it (structure must survive),
/// compare locked blocks pixel by pixel and non-text regions by SSIM (PDF).
pub fn verify_output(p: &Project, out: &Path, engine: Option<&pdf::PdfEngine>) -> (Vec<qa::Issue>, BTreeMap<String, serde_json::Value>) {
    let mut issues = vec![];
    let mut soft = BTreeMap::new();
    let issue = |gate: &str, sev: qa::Severity, part: &str, block: &str, msg: String| qa::Issue {
        gate: gate.into(),
        severity: sev,
        part: part.into(),
        block: block.into(),
        segment: None,
        message: msg,
    };
    let Ok(bytes) = std::fs::read(out) else {
        issues.push(issue("reparse", qa::Severity::Error, "", "", format!("cannot read {}", out.display())));
        return (issues, soft);
    };
    match p.doc.kind {
        DocKind::Docx | DocKind::Pptx => match ooxml::parse(&bytes, "out", p.doc.kind) {
            Ok(d2) => {
                if d2.parts.len() != p.doc.parts.len() {
                    issues.push(issue("reparse", qa::Severity::Error, "", "", format!("parts {} → {}", p.doc.parts.len(), d2.parts.len())));
                }
                for (a, b) in p.doc.parts.iter().zip(d2.parts.iter()) {
                    if a.blocks.len() != b.blocks.len() {
                        issues.push(issue("reparse", qa::Severity::Warning, &a.name, "", format!("blocks {} → {}", a.blocks.len(), b.blocks.len())));
                    }
                }
                soft.insert("reparse_blocks".into(), serde_json::json!(d2.blocks().count()));
            }
            Err(e) => issues.push(issue("reparse", qa::Severity::Error, "", "", format!("output does not re-open: {e}"))),
        },
        DocKind::Pdf => {
            let Some(e) = engine else { return (issues, soft) };
            if p.doc.mode == Mode::A {
                if let Err(err) = e.parse(&bytes, "out.pdf") {
                    issues.push(issue("reparse", qa::Severity::Error, "", "", format!("output does not re-open: {err}")));
                }
                return (issues, soft);
            }
            let dpi = 50.0;
            let mut min_ssim: f32 = 1.0;
            for part in p.doc.parts.iter().filter(|x| x.kind == PartKind::Page) {
                let pno: usize = part.name.trim_start_matches("page:").parse().unwrap_or(0);
                let (w, h) = (part.width.unwrap_or(595.0), part.height.unwrap_or(842.0));
                let (Ok(a), Ok(b)) = (e.render_region(&p.original, pno, [0.0, 0.0, w, h], dpi), e.render_region(&bytes, pno, [0.0, 0.0, w, h], dpi)) else {
                    issues.push(issue("reparse", qa::Severity::Error, &part.name, "", "page does not render".into()));
                    continue;
                };
                let k = dpi / 72.0;
                let crop = |img: &image::RgbaImage, r: [f32; 4]| {
                    let x = (r[0] * k).max(0.0) as u32;
                    let y = (r[1] * k).max(0.0) as u32;
                    let cw = ((r[2] - r[0]) * k).max(1.0) as u32;
                    let ch = ((r[3] - r[1]) * k).max(1.0) as u32;
                    image::imageops::crop_imm(
                        img,
                        x.min(img.width() - 1),
                        y.min(img.height() - 1),
                        cw.min(img.width() - x.min(img.width() - 1)),
                        ch.min(img.height() - y.min(img.height() - 1)),
                    )
                    .to_image()
                };
                // locked blocks must be pixel-identical
                for blk in part.blocks.iter().filter(|b| b.translate == Translate::No) {
                    let Some(r) = blk.bbox else { continue };
                    let (ca, cb) = (crop(&a, r), crop(&b, r));
                    let diff: u64 =
                        ca.pixels().zip(cb.pixels()).map(|(x, y)| (0..3).map(|c| (x[c] as i32 - y[c] as i32).unsigned_abs() as u64).sum::<u64>()).sum();
                    let mean = diff as f32 / (ca.pixels().len().max(1) * 3) as f32;
                    if mean > 2.0 {
                        issues.push(issue(
                            "locked_pixels",
                            qa::Severity::Error,
                            &part.name,
                            &blk.id,
                            format!("locked block changed (mean pixel difference {mean:.1})"),
                        ));
                    }
                }
                // graphics (non-text) should look the same: SSIM ≥ 0.9
                for g in part.graphics.iter().filter(|g| (g[2] - g[0]) * (g[3] - g[1]) > 400.0) {
                    let overlaps_text = part
                        .blocks
                        .iter()
                        .filter(|b| b.translate == Translate::Yes)
                        .filter_map(|b| b.bbox)
                        .any(|t| t[0] < g[2] && t[2] > g[0] && t[1] < g[3] && t[3] > g[1]);
                    if overlaps_text {
                        continue; // translated labels inside are expected to differ
                    }
                    let s = ssim(&image::DynamicImage::ImageRgba8(crop(&a, *g)).to_luma8(), &image::DynamicImage::ImageRgba8(crop(&b, *g)).to_luma8());
                    min_ssim = min_ssim.min(s);
                    if s < 0.9 {
                        issues.push(issue("graphics", qa::Severity::Warning, &part.name, "", format!("graphic region changed (SSIM {s:.2})")));
                    }
                }
            }
            soft.insert("min_ssim_graphics".into(), serde_json::json!(min_ssim));
        }
    }
    (issues, soft)
}

/// Merged glossary for the current settings (priority order = settings order).
pub fn glossary_terms(store: &Store, settings: &Settings) -> Result<(Vec<(String, String)>, Vec<store::Conflict>)> {
    if settings.glossaries.is_empty() {
        return Ok((vec![], vec![]));
    }
    let (m, c) = store.merge(&settings.glossaries, &[])?;
    Ok((m.into_iter().filter(|t| !t.dnt).map(|t| (t.src, t.tgt)).collect(), c))
}

/// Do-not-translate entries from settings plus glossary terms marked DNT.
pub fn dnt_terms(store: &Store, settings: &Settings) -> Vec<String> {
    let mut v = settings.do_not_translate.clone();
    if let Ok((m, _)) = store.merge(&settings.glossaries, &[]) {
        v.extend(m.into_iter().filter(|t| t.dnt).map(|t| t.src));
    }
    v
}

/// Export the CAT exchange file for the current IR.
pub fn export_cat(p: &Project, fmt: &str, out: &Path) -> Result<()> {
    let s = match fmt {
        "xliff" | "xliff2" | "xlf" => cat::export_xliff2(&p.doc),
        "sdlxliff" => cat::export_sdlxliff(&p.doc, true),
        "xliff12" | "mqxliff" => cat::export_xliff12(&p.doc),
        "bilingual-docx" | "docx" => {
            std::fs::write(out, ooxml::bilingual_docx(&p.doc)?)?;
            return Ok(());
        }
        "ir-xml" => tdcat_ir::xml::to_xml(&p.doc),
        "ir-json" => p.doc.to_json_pretty(),
        other => bail!("unknown export format {other} (xliff2, xliff12, sdlxliff, bilingual-docx, ir-xml, ir-json)"),
    };
    std::fs::write(out, s)?;
    Ok(())
}

/// Import translations from a CAT file returned by Trados/memoQ/another tool.
pub fn import_cat(p: &mut Project, path: &Path) -> Result<cat::ImportReport> {
    let xml = std::fs::read_to_string(path)?;
    if xml.contains("sdl.com/FileTypes/SdlXliff") {
        cat::import_sdlxliff(&mut p.doc, &xml)
    } else if xml.contains("<trans-unit") {
        cat::import_xliff12(&mut p.doc, &xml)
    } else {
        cat::import_xliff2(&mut p.doc, &xml)
    }
}

/// Import a TMX into the TM. Returns the number of new units.
pub fn import_tmx(store: &Store, path: &Path, src_lang: &str, tgt_lang: &str) -> Result<usize> {
    let units = cat::import_tmx(&std::fs::read_to_string(path)?, src_lang, tgt_lang)?;
    let mut n = 0;
    for u in units {
        if store.tm_add(&u.src, &u.tgt, src_lang, tgt_lang, None, None, "tmx")? {
            n += 1;
        }
    }
    Ok(n)
}

pub fn export_tmx(store: &Store, path: &Path, src_lang: &str, tgt_lang: &str) -> Result<usize> {
    let units: Vec<cat::TmxUnit> = store
        .tm_all(src_lang, tgt_lang)?
        .into_iter()
        .map(|(s, t, c)| cat::TmxUnit { src: s, tgt: t, src_lang: src_lang.into(), tgt_lang: tgt_lang.into(), created: Some(c), note: None })
        .collect();
    std::fs::write(path, cat::export_tmx(&units, src_lang))?;
    Ok(units.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair() {
        assert_eq!(repair_tags("a<x id=\"1\"/> <g id=\"2\">b</g>", "а <g id=\"2\">б</g><x id=\"9\"/>"), "а <g id=\"2\">б</g><x id=\"1\"/>");
    }
}
