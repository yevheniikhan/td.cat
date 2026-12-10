//! # tdcat-pdf
//!
//! PDF ⇄ IR on top of PDFium (`pdfium-render`, MIT/Apache; PDFium itself is BSD-3).
//!
//! * **Parsing:** every visible text object becomes a span with font, size, colour and bbox;
//!   spans are grouped into lines and lines into blocks (columns are respected because a line
//!   joins a block only if it overlaps it horizontally). Repeating headers/footers, page
//!   numbers, codes and formulas are classified `translate = no`.
//! * **Assembly, mode B (overlay):** the original PDF stays; only the text objects of
//!   translated blocks are removed and the translation is typeset into the same bbox with a
//!   TrueType font that covers the target script. Font size is reduced by binary search
//!   (not below 85 % of the original); vector graphics, images, colour spaces and
//!   transparency are never touched.
//!
//! PDFium is loaded dynamically: put `pdfium.dll` (Windows) / `libpdfium.so` / `libpdfium.dylib`
//! next to the executable, or set `TDCAT_PDFIUM_DIR`.

use anyhow::{anyhow, bail, Context, Result};
use pdfium_render::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tdcat_ir::*;
use tdcat_segment as seg;

pub mod fonts;
pub mod layout;

pub use fonts::FontSet;

/// A loaded PDFium library.
pub struct PdfEngine {
    pdfium: Pdfium,
    pub library_path: String,
}

/// Directories searched for the PDFium shared library.
pub fn pdfium_search_dirs(extra: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Some(e) = extra {
        dirs.push(e.to_path_buf());
    }
    if let Ok(d) = std::env::var("TDCAT_PDFIUM_DIR") {
        dirs.push(PathBuf::from(d));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.to_path_buf());
            dirs.push(d.join("pdfium"));
            dirs.push(d.join("lib"));
        }
    }
    dirs.push(PathBuf::from("."));
    dirs.push(PathBuf::from("./pdfium/lib"));
    dirs
}

impl PdfEngine {
    /// Bind to PDFium: first next to the executable / given dir, then the system library.
    pub fn load(extra: Option<&Path>) -> Result<Self> {
        for d in pdfium_search_dirs(extra) {
            let p = Pdfium::pdfium_platform_library_name_at_path(&d);
            if p.exists() {
                if let Ok(b) = Pdfium::bind_to_library(&p) {
                    return Ok(PdfEngine { pdfium: Pdfium::new(b), library_path: p.display().to_string() });
                }
            }
        }
        match Pdfium::bind_to_system_library() {
            Ok(b) => Ok(PdfEngine { pdfium: Pdfium::new(b), library_path: "system".into() }),
            Err(e) => bail!(
                "PDFium library not found ({e}). Download pdfium for your platform from \
                 https://github.com/bblanchon/pdfium-binaries/releases (chromium/8179) and put \
                 pdfium.dll next to tdcat.exe, or set TDCAT_PDFIUM_DIR"
            ),
        }
    }

    pub fn pdfium(&self) -> &Pdfium {
        &self.pdfium
    }

    /// Render a page to RGBA for previews and visual QA.
    pub fn render_page(&self, bytes: &[u8], page: usize, width_px: i32) -> Result<image::RgbaImage> {
        let doc = self.pdfium.load_pdf_from_byte_slice(bytes, None)?;
        let p = doc.pages().get(page as PdfPageIndex)?;
        let cfg = PdfRenderConfig::new().set_target_width(width_px);
        let img = p.render_with_config(&cfg)?.as_image()?;
        Ok(img.to_rgba8())
    }

    pub fn page_count(&self, bytes: &[u8]) -> Result<usize> {
        let doc = self.pdfium.load_pdf_from_byte_slice(bytes, None)?;
        Ok(doc.pages().len() as usize)
    }

    /// Parse a PDF into the IR.
    pub fn parse(&self, bytes: &[u8], src_name: &str) -> Result<Document> {
        let pdf = self.pdfium.load_pdf_from_byte_slice(bytes, None).context("opening PDF")?;
        let mut doc = Document::new(src_name, DocKind::Pdf, bytes);
        let mut pages_spans: Vec<(f32, f32, Vec<Span>, bool)> = vec![];
        let mut pages_graphics: Vec<Vec<[f32; 4]>> = vec![];
        for (pno, page) in pdf.pages().iter().enumerate() {
            let w = page.width().value;
            let h = page.height().value;
            let mut spans = vec![];
            let mut image_area = 0.0f32;
            let mut graphics = vec![];
            for (idx, obj) in page.objects().iter().enumerate() {
                if obj.as_image_object().is_some() || obj.as_path_object().is_some() || obj.as_shading_object().is_some() {
                    if let Ok(q) = obj.bounds() {
                        let (l, r, b, tp) = (q.left().value, q.right().value, q.bottom().value, q.top().value);
                        let area = (r - l).abs() * (tp - b).abs();
                        if obj.as_image_object().is_some() {
                            image_area += area;
                        }
                        // ignore hairlines' zero area? keep rules (they are obstacles), skip page backgrounds
                        if area < 0.9 * w * h && ((r - l).abs() > 1.0 || (tp - b).abs() > 1.0) {
                            graphics.push([l.min(r), h - b.max(tp), l.max(r), h - b.min(tp)]);
                        }
                    }
                    continue;
                }
                let Some(t) = obj.as_text_object() else { continue };
                if !t.is_visible() {
                    continue;
                }
                let text = t.text();
                if text.trim().is_empty() {
                    continue;
                }
                let Ok(q) = t.bounds() else { continue };
                let (l, r, b, tp) = (q.left().value, q.right().value, q.bottom().value, q.top().value);
                let font = t.font();
                let name = font.name();
                let fill = t.fill_color().ok();
                let size = t.scaled_font_size().value;
                let bold = name.to_lowercase().contains("bold")
                    || matches!(
                        font.weight(),
                        Ok(PdfFontWeight::Weight600 | PdfFontWeight::Weight700Bold | PdfFontWeight::Weight800 | PdfFontWeight::Weight900)
                    );
                let m = t.matrix().ok();
                let base_y = m.as_ref().map(|m| h - m.f()).unwrap_or(h - b.min(tp));
                let rotated = m.as_ref().map_or(false, |m| m.b().abs() > 0.01 || m.c().abs() > 0.01);
                spans.push(Span {
                    obj: idx,
                    base_y,
                    rotated,
                    text,
                    x0: l.min(r),
                    x1: l.max(r),
                    y0: h - b.max(tp),
                    y1: h - b.min(tp),
                    size: if size > 0.0 { size } else { (tp - b).abs() },
                    font: name,
                    bold,
                    italic: font.is_italic(),
                    color: fill.map(|c| Color::Rgb(c.red(), c.green(), c.blue())).unwrap_or(Color::Rgb(0, 0, 0)),
                });
            }
            let scan = spans.is_empty() && image_area > 0.8 * w * h;
            let _ = pno;
            pages_spans.push((w, h, spans, scan));
            pages_graphics.push(graphics);
        }

        // Group spans → lines → blocks, per page.
        let mut page_blocks: Vec<Vec<RawBlock>> = pages_spans.iter().map(|(_, _, s, _)| group_blocks(s)).collect();
        classify(&mut page_blocks, &pages_spans);

        for (pno, ((w, h, _, scan), blocks)) in pages_spans.iter().zip(page_blocks).enumerate() {
            let part_name = format!("page:{pno}");
            let mut out_blocks = vec![];
            for (bi, rb) in blocks.into_iter().enumerate() {
                let dom = rb.dominant();
                let style_id = doc.intern_style(Style {
                    font_family: Some(dom.font.clone()),
                    size_pt: Some((dom.size * 100.0).round() / 100.0),
                    bold: dom.bold,
                    italic: dom.italic,
                    color: Some(dom.color.clone()),
                    ..Default::default()
                });
                let text = rb.text();
                let anchor = format!("{part_name}#b:{bi}");
                let markup = seg::escape(&text);
                let segments = seg::split_sentences(&markup)
                    .into_iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let mut sg = Segment::new(&format!("{anchor}#{i}"), s);
                        if !seg::plain_text(&sg.source).chars().any(|c| c.is_alphabetic()) {
                            sg.locked = true;
                        }
                        sg
                    })
                    .collect::<Vec<_>>();
                let lines = rb.lines.iter().map(|l| Line { bbox: l.bbox(), baseline: l.baseline(), text: l.text(), style: style_id.clone() }).collect();
                let objs: Vec<String> = rb.lines.iter().flat_map(|l| l.spans.iter().map(|s| s.obj.to_string())).collect();
                out_blocks.push(Block {
                    id: short_hash(&anchor),
                    kind: rb.kind,
                    ord: bi as u32,
                    bbox: Some(rb.bbox()),
                    z: rb.lines.first().and_then(|l| l.spans.first()).map(|s| s.obj as u32).unwrap_or(0),
                    translate: rb.translate,
                    why: rb.why.clone(),
                    lock_hash: if rb.translate == Translate::Yes { None } else { Some(text_hash(&text)) },
                    style: Some(style_id),
                    tags: vec![],
                    segments,
                    lines,
                    locator: format!("objs:{}", objs.join(",")),
                    joiner: " ".into(),
                });
            }
            doc.parts.push(Part {
                name: part_name,
                kind: PartKind::Page,
                width: Some(*w),
                height: Some(*h),
                unit: "pt".into(),
                blocks: out_blocks,
                graphics: pages_graphics.get(pno).cloned().unwrap_or_default(),
            });
            if *scan {
                doc.meta.insert(format!("page:{pno}:scan"), "true".into());
            }
        }
        Ok(doc)
    }

    /// Mode B overlay: remove the text objects of translated blocks and typeset the target.
    pub fn assemble_overlay(&self, original: &[u8], doc: &Document, fonts: &FontSet) -> Result<(Vec<u8>, Vec<FitReport>)> {
        let mut pdf = self.pdfium.load_pdf_from_byte_slice(original, None)?;
        let mut tokens: HashMap<String, PdfFontToken> = HashMap::new();
        let mut reports = vec![];
        for part in &doc.parts {
            let pno: usize = part.name.trim_start_matches("page:").parse().map_err(|_| anyhow!("bad part {}", part.name))?;
            let h = part.height.unwrap_or(842.0);
            let todo: Vec<&Block> = part.blocks.iter().filter(|b| b.translate == Translate::Yes && b.segments.iter().any(|s| s.target.is_some())).collect();
            if todo.is_empty() {
                continue;
            }
            // Load the fonts we need (once per document).
            for b in &todo {
                let st = b.style.as_deref().and_then(|s| doc.style(s)).cloned().unwrap_or_default();
                let face = fonts.pick(&st);
                if !tokens.contains_key(&face.key) {
                    let t = pdf.fonts_mut().load_true_type_from_bytes(&face.bytes, true).map_err(|e| anyhow!("loading font {}: {e}", face.key))?;
                    tokens.insert(face.key.clone(), t);
                }
            }
            let mut page = pdf.pages().get(pno as PdfPageIndex)?;
            // 1) remove source text objects (descending index keeps indices valid)
            let mut remove: Vec<usize> = todo.iter().flat_map(|b| b.locator.trim_start_matches("objs:").split(',').filter_map(|x| x.parse().ok())).collect();
            remove.sort_unstable();
            remove.dedup();
            for idx in remove.into_iter().rev() {
                page.objects_mut().remove_object_at_index(idx)?;
            }
            // 2) typeset translations
            for b in todo {
                let st = b.style.as_deref().and_then(|s| doc.style(s)).cloned().unwrap_or_default();
                let face = fonts.pick(&st);
                let token = tokens[&face.key];
                let mut target = seg::plain_text(&b.target());
                if doc.quote_policy.name != "preserve" {
                    let q = &doc.quote_policy;
                    target = seg::apply_quotes(&seg::escape(&target), q.open, q.close, q.inner_open, q.inner_close, q.apostrophe);
                    target = seg::plain_text(&target);
                }
                let bbox = b.bbox.unwrap_or([0.0, 0.0, 100.0, 100.0]);
                let size0 = st.size_pt.unwrap_or(10.0);
                let pitch = layout::line_pitch(&b.lines).unwrap_or(size0 * 1.2);
                let align = layout::detect_alignment(&b.lines, &bbox);
                let free = layout::free_box(part, b, part.width.unwrap_or(595.0), h);
                let fit = layout::fit_with_free(&face, &target, &bbox, &free, b.lines.len(), size0, pitch / size0, 0.85);
                // Centred / right-aligned text stays in the original box.
                let bbox = if align == layout::Align::Left { [bbox[0], bbox[1], bbox[0] + fit.width, bbox[3]] } else { bbox };
                let color = match &st.color {
                    Some(Color::Rgb(r, g, bl)) => PdfColor::new(*r, *g, *bl, 255),
                    _ => PdfColor::new(0, 0, 0, 255),
                };
                // First baseline: keep the original first baseline when we have it.
                let first_base = b.lines.first().map(|l| l.baseline).unwrap_or(bbox[1] + fit.size);
                for (i, line) in fit.lines.iter().enumerate() {
                    if line.is_empty() {
                        continue;
                    }
                    let y_top = first_base + i as f32 * fit.size * fit.leading;
                    let lw = face.measure(line, fit.size);
                    let x = match align {
                        layout::Align::Center => bbox[0] + ((bbox[2] - bbox[0]) - lw) / 2.0,
                        layout::Align::Right => bbox[2] - lw,
                        layout::Align::Left => bbox[0],
                    };
                    let mut obj = page.objects_mut().create_text_object(PdfPoints::new(x), PdfPoints::new(h - y_top), line, token, PdfPoints::new(fit.size))?;
                    obj.set_fill_color(color)?;
                }
                reports.push(FitReport {
                    block: b.id.clone(),
                    page: pno,
                    size_orig: size0,
                    size_used: fit.size,
                    overflow_pt: fit.overflow,
                    missing_glyphs: face.missing_glyphs(&target),
                    font: face.key.clone(),
                });
            }
            // Colour changes after the last insertion are only written on regeneration.
            page.regenerate_content()?;
        }
        let out = pdf.save_to_bytes()?;
        Ok((out, reports))
    }
}

/// How a block was fitted (feeds the QA "positions/overflow" gate).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct FitReport {
    pub block: String,
    pub page: usize,
    pub size_orig: f32,
    pub size_used: f32,
    pub overflow_pt: f32,
    pub missing_glyphs: Vec<char>,
    pub font: String,
}

// ----------------------------------------------------------------------------------------
// Grouping and classification
// ----------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Span {
    obj: usize,
    text: String,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    size: f32,
    /// Baseline origin (top-left page coordinates).
    base_y: f32,
    rotated: bool,
    font: String,
    bold: bool,
    italic: bool,
    color: Color,
}

#[derive(Clone, Debug, Default)]
struct RawLine {
    spans: Vec<Span>,
}

impl RawLine {
    fn bbox(&self) -> [f32; 4] {
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for s in &self.spans {
            b[0] = b[0].min(s.x0);
            b[1] = b[1].min(s.y0);
            b[2] = b[2].max(s.x1);
            b[3] = b[3].max(s.y1);
        }
        b
    }
    /// Baseline: median of the span origins.
    fn baseline(&self) -> f32 {
        let mut v: Vec<f32> = self.spans.iter().map(|s| s.base_y).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[v.len() / 2]
    }
    fn size(&self) -> f32 {
        self.spans.iter().map(|s| s.size).fold(0.0, f32::max)
    }
    fn text(&self) -> String {
        let mut spans = self.spans.clone();
        spans.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap());
        let mut s = String::new();
        let mut last_x1: Option<f32> = None;
        for sp in &spans {
            if let Some(x1) = last_x1 {
                let gap = sp.x0 - x1;
                if gap > sp.size * 0.15 && !s.ends_with(' ') && !sp.text.starts_with(' ') {
                    s.push(' ');
                }
            }
            s.push_str(&sp.text);
            last_x1 = Some(sp.x1);
        }
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

#[derive(Clone, Debug)]
struct RawBlock {
    lines: Vec<RawLine>,
    kind: BlockKind,
    translate: Translate,
    why: Option<String>,
}

impl RawBlock {
    fn bbox(&self) -> [f32; 4] {
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for l in &self.lines {
            let lb = l.bbox();
            b[0] = b[0].min(lb[0]);
            b[1] = b[1].min(lb[1]);
            b[2] = b[2].max(lb[2]);
            b[3] = b[3].max(lb[3]);
        }
        b
    }
    fn text(&self) -> String {
        let mut out = String::new();
        for l in &self.lines {
            let t = l.text();
            if out.ends_with('-') && t.chars().next().map_or(false, |c| c.is_lowercase()) {
                out.pop(); // de-hyphenate "for-\nest"
                out.push_str(&t);
            } else {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&t);
            }
        }
        out
    }
    fn dominant(&self) -> Span {
        let mut by: HashMap<(String, i32, bool, bool), usize> = HashMap::new();
        let mut first: HashMap<(String, i32, bool, bool), Span> = HashMap::new();
        for s in self.lines.iter().flat_map(|l| l.spans.iter()) {
            let k = (s.font.clone(), (s.size * 10.0) as i32, s.bold, s.italic);
            *by.entry(k.clone()).or_default() += s.text.chars().count();
            first.entry(k).or_insert_with(|| s.clone());
        }
        let k = by.into_iter().max_by_key(|(_, n)| *n).map(|(k, _)| k).unwrap();
        first.remove(&k).unwrap()
    }
}

fn overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> f32 {
    (a1.min(b1) - a0.max(b0)).max(0.0)
}

fn group_blocks(spans: &[Span]) -> Vec<RawBlock> {
    // Lines: spans whose vertical extents overlap ≥ 50 % of the smaller height.
    let mut sorted: Vec<Span> = spans.to_vec();
    sorted.sort_by(|a, b| (a.y0 + a.y1).partial_cmp(&(b.y0 + b.y1)).unwrap().then(a.x0.partial_cmp(&b.x0).unwrap()));
    let mut lines: Vec<RawLine> = vec![];
    for s in sorted {
        let sh = s.y1 - s.y0;
        let mut placed = false;
        for l in lines.iter_mut().rev().take(6) {
            let lb = l.bbox();
            let lh = lb[3] - lb[1];
            let v = overlap(lb[1], lb[3], s.y0, s.y1);
            // same line if vertical overlap and horizontally adjacent (not another column)
            let hgap = if s.x0 > lb[2] {
                s.x0 - lb[2]
            } else if lb[0] > s.x1 {
                lb[0] - s.x1
            } else {
                0.0
            };
            if v >= 0.5 * sh.min(lh) && hgap < s.size * 1.0 {
                l.spans.push(s.clone());
                placed = true;
                break;
            }
        }
        if !placed {
            lines.push(RawLine { spans: vec![s] });
        }
    }
    lines.sort_by(|a, b| a.bbox()[1].partial_cmp(&b.bbox()[1]).unwrap());
    // Blocks: consecutive lines with small gap, similar size, horizontal overlap.
    let mut blocks: Vec<RawBlock> = vec![];
    for l in lines {
        let lb = l.bbox();
        let ls = l.size();
        let mut target = None;
        for (i, b) in blocks.iter().enumerate().rev() {
            let last = b.lines.last().unwrap();
            let pb = last.bbox();
            let gap = lb[1] - pb[3];
            let bb = b.bbox();
            let hov = overlap(bb[0], bb[2], lb[0], lb[2]);
            let same_size = (last.size() - ls).abs() <= 0.2 * ls.max(1.0);
            if gap > -0.5 * ls && gap < 0.9 * ls && hov > 0.3 * (lb[2] - lb[0]).min(bb[2] - bb[0]) && same_size {
                target = Some(i);
                break;
            }
        }
        match target {
            Some(i) => blocks[i].lines.push(l),
            None => blocks.push(RawBlock { lines: vec![l], kind: BlockKind::Paragraph, translate: Translate::Yes, why: None }),
        }
    }
    // Reading order: top to bottom; blocks starting on the same line go left to right.
    blocks.sort_by(|a, b| {
        let (ba, bb) = (a.bbox(), b.bbox());
        if (ba[1] - bb[1]).abs() < 3.0 {
            ba[0].partial_cmp(&bb[0]).unwrap()
        } else {
            ba[1].partial_cmp(&bb[1]).unwrap()
        }
    });
    blocks
}

fn looks_like_code(t: &str) -> Option<&'static str> {
    let compact: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Some("empty");
    }
    if compact.chars().all(|c| c.is_ascii_digit() || "-–/.,:()".contains(c)) {
        return Some("number");
    }
    if compact.len() >= 15
        && compact.starts_with(|c: char| c.is_ascii_uppercase())
        && compact[..2].chars().all(|c| c.is_ascii_uppercase())
        && compact[2..].chars().all(|c| c.is_ascii_alphanumeric())
    {
        return Some("IBAN/code");
    }
    if t.trim().starts_with("http") && !t.trim().contains(' ') {
        return Some("URL");
    }
    let letters = compact.chars().filter(|c| c.is_alphabetic()).count();
    if letters == 0 {
        return Some("no letters");
    }
    None
}

fn classify(pages: &mut [Vec<RawBlock>], meta: &[(f32, f32, Vec<Span>, bool)]) {
    // Repeated header/footer text across pages (digits normalised).
    let norm = |t: &str| t.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect::<String>().to_lowercase();
    let mut freq: HashMap<String, usize> = HashMap::new();
    for (pi, blocks) in pages.iter().enumerate() {
        let h = meta[pi].1;
        for b in blocks {
            let bb = b.bbox();
            if bb[3] < 0.08 * h || bb[1] > 0.92 * h {
                *freq.entry(norm(&b.text())).or_default() += 1;
            }
        }
    }
    let n_pages = pages.len();
    for (pi, blocks) in pages.iter_mut().enumerate() {
        let h = meta[pi].1;
        for b in blocks.iter_mut() {
            let t = b.text();
            let bb = b.bbox();
            let top = bb[3] < 0.08 * h;
            let bottom = bb[1] > 0.92 * h;
            if b.lines.iter().flat_map(|l| l.spans.iter()).any(|s| s.rotated) {
                b.translate = Translate::No;
                b.kind = BlockKind::Other;
                b.why = Some("rotated (watermark?)".into());
                continue;
            }
            if let Some(why) = looks_like_code(&t) {
                b.translate = Translate::No;
                b.why = Some(why.into());
                if (top || bottom) && why == "number" {
                    b.kind = BlockKind::PageNumber;
                }
                continue;
            }
            if (top || bottom) && n_pages > 1 && freq.get(&norm(&t)).copied().unwrap_or(0) * 2 >= n_pages {
                b.kind = if top { BlockKind::PageHeader } else { BlockKind::PageFooter };
                b.translate = Translate::Ask;
                b.why = Some("repeats on most pages".into());
                continue;
            }
            let font = b.dominant().font.to_lowercase();
            if ["cmmi", "cmsy", "cmex", "math", "symbol"].iter().any(|m| font.contains(m)) {
                b.kind = BlockKind::Formula;
                b.translate = Translate::No;
                b.why = Some(format!("math font {font}"));
                continue;
            }
            let dom = b.dominant();
            if b.lines.len() <= 2 && dom.bold && t.len() < 120 {
                b.kind = BlockKind::Heading;
            }
        }
    }
}

#[cfg(test)]
mod tests;
