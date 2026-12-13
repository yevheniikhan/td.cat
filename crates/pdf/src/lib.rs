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
pub mod meta;
pub mod prepress;

pub use fonts::FontSet;

/// A loaded PDFium library. PDFium can be bound only once per process, so the binding is a
/// process-wide singleton and every `PdfEngine` shares it.
pub struct PdfEngine {
    pdfium: &'static Pdfium,
    pub library_path: String,
}

static PDFIUM: std::sync::OnceLock<(Pdfium, String)> = std::sync::OnceLock::new();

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
        if let Some((p, path)) = PDFIUM.get() {
            return Ok(PdfEngine { pdfium: p, library_path: path.clone() });
        }
        let mut bound = None;
        for d in pdfium_search_dirs(extra) {
            let p = Pdfium::pdfium_platform_library_name_at_path(&d);
            if p.exists() {
                if let Ok(b) = Pdfium::bind_to_library(&p) {
                    bound = Some((b, p.display().to_string()));
                    break;
                }
            }
        }
        let (b, path) = match bound {
            Some(x) => x,
            None => match Pdfium::bind_to_system_library() {
                Ok(b) => (b, "system".to_string()),
                Err(e) => bail!(
                    "PDFium library not found ({e}). Download pdfium for your platform from \
                     https://github.com/bblanchon/pdfium-binaries/releases (chromium/8179) and put \
                     pdfium.dll next to tdcat.exe, or set TDCAT_PDFIUM_DIR"
                ),
            },
        };
        let (p, path) = PDFIUM.get_or_init(|| (Pdfium::new(b), path));
        Ok(PdfEngine { pdfium: p, library_path: path.clone() })
    }

    pub fn pdfium(&self) -> &Pdfium {
        self.pdfium
    }

    /// Render a page to RGBA for previews and visual QA.
    pub fn render_page(&self, bytes: &[u8], page: usize, width_px: i32) -> Result<image::RgbaImage> {
        let doc = self.pdfium.load_pdf_from_byte_slice(bytes, None)?;
        let p = doc.pages().get(page as PdfPageIndex)?;
        let cfg = PdfRenderConfig::new().set_target_width(width_px);
        let img = p.render_with_config(&cfg)?.as_image()?;
        Ok(img.to_rgba8())
    }

    /// Render a page region (`[x0, y0, x1, y1]` in pt, top-left origin) at `dpi`.
    pub fn render_region(&self, bytes: &[u8], page: usize, region: [f32; 4], dpi: f32) -> Result<image::RgbaImage> {
        let doc = self.pdfium.load_pdf_from_byte_slice(bytes, None)?;
        let p = doc.pages().get(page as PdfPageIndex)?;
        let w_pt = p.width().value;
        let h_pt = p.height().value;
        let width_px = (w_pt * dpi / 72.0).round().max(1.0) as i32;
        let cfg = PdfRenderConfig::new().set_target_width(width_px);
        let img = p.render_with_config(&cfg)?.as_image()?.to_rgba8();
        let sx = img.width() as f32 / w_pt;
        let sy = img.height() as f32 / h_pt;
        let x0 = (region[0].max(0.0) * sx).floor() as u32;
        let y0 = (region[1].max(0.0) * sy).floor() as u32;
        let x1 = ((region[2] * sx).ceil() as u32).min(img.width());
        let y1 = ((region[3] * sy).ceil() as u32).min(img.height());
        if x1 <= x0 || y1 <= y0 {
            bail!("empty region");
        }
        Ok(image::imageops::crop_imm(&img, x0, y0, x1 - x0, y1 - y0).to_image())
    }

    /// A copy of the PDF without any text objects (backgrounds for fixed DOCX/PPTX and
    /// for comparing non-text zones).
    pub fn strip_text(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        let doc = self.pdfium.load_pdf_from_byte_slice(bytes, None)?;
        for mut page in doc.pages().iter() {
            let idx: Vec<usize> = page.objects().iter().enumerate().filter(|(_, o)| o.as_text_object().is_some()).map(|(i, _)| i).collect();
            for i in idx.into_iter().rev() {
                page.objects_mut().remove_object_at_index(i)?;
            }
            page.regenerate_content()?;
        }
        Ok(doc.save_to_bytes()?)
    }

    /// Encode a page as PNG or JPEG at `dpi` (layer 15b: raster export).
    pub fn export_raster(&self, bytes: &[u8], page: usize, dpi: f32, jpeg_quality: Option<u8>) -> Result<Vec<u8>> {
        let doc = self.pdfium.load_pdf_from_byte_slice(bytes, None)?;
        let p = doc.pages().get(page as PdfPageIndex)?;
        let width_px = (p.width().value * dpi / 72.0).round().max(1.0) as i32;
        let img = p.render_with_config(&PdfRenderConfig::new().set_target_width(width_px))?.as_image()?;
        let rgb = image::DynamicImage::ImageRgb8(img.to_rgb8());
        let mut out = std::io::Cursor::new(Vec::new());
        match jpeg_quality {
            Some(q) => {
                let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q);
                rgb.write_with_encoder(enc)?;
            }
            None => rgb.write_to(&mut out, image::ImageFormat::Png)?,
        }
        Ok(out.into_inner())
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
                let italic = font.is_italic() || {
                    let n = name.to_lowercase();
                    n.contains("italic") || n.contains("oblique")
                };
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
                    italic,
                    color: fill.map(|c| Color::Rgb(c.red(), c.green(), c.blue())).unwrap_or(Color::Rgb(0, 0, 0)),
                });
            }
            let scan = spans.is_empty() && image_area > 0.8 * w * h;
            let _ = pno;
            pages_spans.push((w, h, spans, scan));
            pages_graphics.push(graphics);
        }

        // Group spans → lines → blocks, per page.
        let mut page_blocks: Vec<Vec<RawBlock>> = pages_spans.iter().zip(pages_graphics.iter()).map(|((_, _, s, _), g)| group_with_tables(s, g)).collect();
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
                let (markup, tags) = if rb.translate == Translate::Yes { rb.markup((dom.bold, dom.italic)) } else { (seg::escape(&text), vec![]) };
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
                    tags,
                    segments,
                    lines,
                    locator: format!("objs:{}", objs.join(",")),
                    joiner: " ".into(),
                    cell: rb.cell,
                    level: None,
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
        // Title, bookmarks and annotation texts (not on the canvas).
        match meta::extract(bytes) {
            Ok(info) => {
                if info.signed {
                    doc.meta.insert("pdf:signed".into(), "true".into());
                }
                if info.tagged {
                    doc.meta.insert("pdf:tagged".into(), "true".into());
                }
                if let Some(l) = info.lang {
                    doc.meta.insert("pdf:lang".into(), l);
                }
                // a title that is just the file name says nothing
                let stem = std::path::Path::new(src_name).file_stem().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
                let mut info = meta::MetaInfo { texts: info.texts, ..Default::default() };
                info.texts.retain(|(loc, t)| !(loc == "title" && t.trim().to_lowercase() == stem));
                if !info.texts.is_empty() {
                    let blocks = info
                        .texts
                        .into_iter()
                        .enumerate()
                        .map(|(i, (loc, text))| {
                            let anchor = format!("meta#{loc}");
                            Block {
                                id: short_hash(&anchor),
                                kind: if loc == "title" || loc.starts_with("outline") { BlockKind::Heading } else { BlockKind::Other },
                                ord: i as u32,
                                bbox: None,
                                z: 0,
                                translate: Translate::Yes,
                                why: Some(
                                    match loc.split(':').next().unwrap_or("") {
                                        "title" => "document title",
                                        "outline" => "bookmark",
                                        _ => "annotation",
                                    }
                                    .into(),
                                ),
                                lock_hash: None,
                                style: None,
                                tags: vec![],
                                segments: vec![Segment::new(&format!("{anchor}#0"), seg::escape(&text))],
                                lines: vec![],
                                locator: loc,
                                joiner: " ".into(),
                                cell: None,
                                level: None,
                            }
                        })
                        .collect();
                    doc.parts.push(Part {
                        name: "meta".into(),
                        kind: PartKind::Meta,
                        width: None,
                        height: None,
                        unit: String::new(),
                        blocks,
                        graphics: vec![],
                    });
                }
            }
            Err(e) => {
                doc.meta.insert("pdf:meta_error".into(), e.to_string());
            }
        }
        Ok(doc)
    }

    /// Mode B overlay: remove the text objects of translated blocks and typeset the target.
    pub fn assemble_overlay(&self, original: &[u8], doc: &Document, fonts: &FontSet) -> Result<(Vec<u8>, Vec<FitReport>)> {
        let mut pdf = self.pdfium.load_pdf_from_byte_slice(original, None)?;
        let mut tokens: HashMap<String, PdfFontToken> = HashMap::new();
        let mut reports = vec![];
        layout::set_hyphenation(&doc.tgt_lang);
        let fits = plan_fits(doc, fonts);
        for part in doc.parts.iter().filter(|p| p.kind == PartKind::Page) {
            let pno: usize = part.name.trim_start_matches("page:").parse().map_err(|_| anyhow!("bad part {}", part.name))?;
            let h = part.height.unwrap_or(842.0);
            let todo: Vec<&Block> = part.blocks.iter().filter(|b| b.translate == Translate::Yes && b.segments.iter().any(|s| s.target.is_some())).collect();
            if todo.is_empty() {
                continue;
            }
            // Load the fonts we need (once per document): the block face plus the faces of its
            // inline bold/italic runs.
            for b in &todo {
                let st = b.style.as_deref().and_then(|s| doc.style(s)).cloned().unwrap_or_default();
                let mut wanted = vec![fonts.pick(&st)];
                for t in &b.tags {
                    if let Some(f) = label_flag(&t.label, (st.bold, st.italic)) {
                        wanted.push(fonts.pick(&Style { bold: f.0, italic: f.1, ..st.clone() }));
                    }
                }
                for face in wanted {
                    if !tokens.contains_key(&face.key) {
                        let t = pdf.fonts_mut().load_true_type_from_bytes(&face.bytes, true).map_err(|e| anyhow!("loading font {}: {e}", face.key))?;
                        tokens.insert(face.key.clone(), t);
                    }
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
                let mut markup = b.target();
                if doc.quote_policy.name != "preserve" {
                    let q = &doc.quote_policy;
                    markup = seg::apply_quotes(&markup, q.open, q.close, q.inner_open, q.inner_close, q.apostrophe);
                }
                let dominant = (st.bold, st.italic);
                let styled = styled_chars(&markup, &b.tags, dominant);
                let target: String = styled.iter().map(|c| c.0).collect();
                let bbox = b.bbox.unwrap_or([0.0, 0.0, 100.0, 100.0]);
                let size0 = st.size_pt.unwrap_or(10.0);
                let pitch = layout::line_pitch(&b.lines).unwrap_or(size0 * 1.2);
                let align = layout::detect_alignment(&b.lines, &bbox);
                let _ = pitch;
                let Some((fit, sx)) = fits.get(&b.id).cloned() else { continue };
                if let Some(hex) = b.locator.strip_prefix("ocr:") {
                    // Scanned page: paint the background colour over the source text first.
                    let v = u32::from_str_radix(hex, 16).unwrap_or(0xFFFFFF);
                    let bg = PdfColor::new((v >> 16) as u8, (v >> 8) as u8, v as u8, 255);
                    let pad = 1.5;
                    let r = PdfRect::new_from_values(h - bbox[3] - pad, bbox[0] - pad, h - bbox[1] + pad, bbox[2] + pad);
                    page.objects_mut().create_path_object_rect(r, None, None, Some(bg))?;
                }
                // Centred / right-aligned text stays in the original box.
                let bbox = if align == layout::Align::Left { [bbox[0], bbox[1], bbox[0] + fit.width, bbox[3]] } else { bbox };
                let color = match &st.color {
                    Some(Color::Rgb(r, g, bl)) => PdfColor::new(*r, *g, *bl, 255),
                    _ => PdfColor::new(0, 0, 0, 255),
                };
                // First baseline: keep the original first baseline when we have it.
                let first_base = b.lines.first().map(|l| l.baseline).unwrap_or(bbox[1] + fit.size);
                let mut cursor = 0usize;
                for (i, line) in fit.lines.iter().enumerate() {
                    if line.is_empty() {
                        continue;
                    }
                    let y_top = first_base + i as f32 * fit.size * fit.leading;
                    // Inline formatting: split the line into runs of equal bold/italic.
                    let runs = line_runs(line, &styled, &mut cursor, dominant);
                    let run_face = |f: (bool, bool)| if f == dominant { face } else { fonts.pick(&Style { bold: f.0, italic: f.1, ..st.clone() }) };
                    let lw: f32 = runs.iter().map(|(t, f)| run_face(*f).measure(t, fit.size)).sum::<f32>() * sx;
                    let mut x = match align {
                        layout::Align::Center => bbox[0] + ((bbox[2] - bbox[0]) - lw) / 2.0,
                        layout::Align::Right => bbox[2] - lw,
                        layout::Align::Left => bbox[0],
                    };
                    for (text, f) in runs {
                        let rf = run_face(f);
                        let tok = tokens.get(&rf.key).copied().unwrap_or(token);
                        // Horizontal scaling (Tz) for lines that still don't fit: create at x/sx, then scale.
                        let mut obj =
                            page.objects_mut().create_text_object(PdfPoints::new(x / sx), PdfPoints::new(h - y_top), &text, tok, PdfPoints::new(fit.size))?;
                        if (sx - 1.0).abs() > 0.001 {
                            obj.scale(sx, 1.0)?;
                        }
                        obj.set_fill_color(color)?;
                        x += rf.measure(&text, fit.size) * sx;
                    }
                }
                reports.push(FitReport {
                    block: b.id.clone(),
                    page: pno,
                    size_orig: size0,
                    size_used: fit.size,
                    overflow_pt: fit.overflow,
                    missing_glyphs: face.missing_glyphs(&target),
                    font: face.key.clone(),
                    hscale: sx,
                });
            }
            // Colour changes after the last insertion are only written on regeneration.
            page.regenerate_content()?;
        }
        let out = pdf.save_to_bytes()?;
        // Title, bookmarks, annotations, /Lang, producer.
        let texts = meta_targets(doc);
        let out = match meta::apply(&out, &texts, &lang_tag(&doc.tgt_lang)) {
            Ok(b) => b,
            Err(_) => out, // never fail the assembly because of metadata
        };
        Ok((out, reports))
    }
}

/// Translated plain text of the `Meta` part, by locator.
pub fn meta_targets(doc: &Document) -> Vec<(String, String)> {
    doc.parts
        .iter()
        .filter(|p| p.kind == PartKind::Meta)
        .flat_map(|p| p.blocks.iter())
        .filter(|b| b.translate == Translate::Yes && b.segments.iter().any(|s| s.target.is_some()))
        .map(|b| {
            let mut m = b.target();
            if doc.quote_policy.name != "preserve" {
                let q = &doc.quote_policy;
                m = seg::apply_quotes(&m, q.open, q.close, q.inner_open, q.inner_close, q.apostrophe);
            }
            (b.locator.clone(), seg::plain_text(&m))
        })
        .collect()
}

/// BCP 47 tag with region for the common targets (`uk` → `uk-UA`).
pub fn lang_tag(l: &str) -> String {
    match l.split(['-', '_']).next().unwrap_or(l) {
        "uk" => "uk-UA".into(),
        "en" => "en-GB".into(),
        "de" => "de-DE".into(),
        "pl" => "pl-PL".into(),
        "fr" => "fr-FR".into(),
        _ => l.into(),
    }
}

/// Bold/italic flags a PDF inline tag stands for (`None` for tags that don't change style).
fn label_flag(label: &str, dominant: (bool, bool)) -> Option<(bool, bool)> {
    let parts: Vec<&str> = label.split('+').collect();
    if parts == ["r"] {
        return Some((false, false));
    }
    let b = parts.contains(&"b");
    let i = parts.contains(&"i");
    if !b && !i {
        return None;
    }
    let _ = dominant;
    Some((b, i))
}

/// Target markup → characters with their bold/italic flag (whitespace collapsed like the
/// word wrapper sees it).
fn styled_chars(markup: &str, tags: &[TagDef], dominant: (bool, bool)) -> Vec<(char, (bool, bool))> {
    let mut stack: Vec<(bool, bool)> = vec![dominant];
    let mut out: Vec<(char, (bool, bool))> = vec![];
    for it in seg::parse(markup) {
        match it {
            seg::Inline::Text(t) => {
                let f = *stack.last().unwrap();
                for c in t.chars() {
                    if c.is_whitespace() && c != '\n' {
                        if out.last().map_or(false, |l| l.0 != ' ' && l.0 != '\n') {
                            out.push((' ', f));
                        }
                    } else {
                        out.push((c, f));
                    }
                }
            }
            seg::Inline::Open(id) => {
                let cur = *stack.last().unwrap();
                let f = tags.iter().find(|t| t.id == id).and_then(|t| label_flag(&t.label, dominant)).unwrap_or(cur);
                stack.push(f);
            }
            seg::Inline::Close(_) => {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            seg::Inline::Empty(_) => {}
        }
    }
    while out.first().map_or(false, |c| c.0 == ' ') {
        out.remove(0);
    }
    out
}

/// Map one wrapped line back onto the styled characters (advancing `cursor`) and split it
/// into runs of equal style.
fn line_runs(line: &str, styled: &[(char, (bool, bool))], cursor: &mut usize, dominant: (bool, bool)) -> Vec<(String, (bool, bool))> {
    let mut runs: Vec<(String, (bool, bool))> = vec![];
    let mut last = dominant;
    for c in line.chars() {
        let f = if c.is_whitespace() {
            last
        } else {
            // skip whitespace in the source sequence, then match this character
            while *cursor < styled.len() && styled[*cursor].0.is_whitespace() {
                *cursor += 1;
            }
            let f = styled.get(*cursor).map(|s| s.1).unwrap_or(last);
            if styled.get(*cursor).map_or(false, |s| s.0 == c) {
                *cursor += 1;
            }
            f
        };
        last = f;
        match runs.last_mut() {
            Some(r) if r.1 == f => r.0.push(c),
            _ => runs.push((c.to_string(), f)),
        }
    }
    runs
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
    /// Horizontal scaling applied (1.0 = none).
    #[serde(default = "one")]
    pub hscale: f32,
}

fn one() -> f32 {
    1.0
}

/// Fit every translated block of the document (layer 12), then:
/// * uniform size per style: blocks sharing a style use the smallest size any of them needed
///   (never more than 10 % below the original), so body text doesn't jump between sizes;
/// * horizontal scaling ≥ 90 % for single lines that still overflow at the minimum size.
fn plan_fits(doc: &Document, fonts: &FontSet) -> HashMap<String, (layout::Fit, f32)> {
    struct Job<'a> {
        b: &'a Block,
        face: &'a fonts::Face,
        text: String,
        bbox: [f32; 4],
        free: [f32; 4],
        size0: f32,
        pitch: f32,
        style: String,
    }
    let mut jobs = vec![];
    for part in doc.parts.iter().filter(|p| p.kind == PartKind::Page) {
        let h = part.height.unwrap_or(842.0);
        for b in part.blocks.iter().filter(|b| b.translate == Translate::Yes && b.segments.iter().any(|s| s.target.is_some())) {
            let st = b.style.as_deref().and_then(|s| doc.style(s)).cloned().unwrap_or_default();
            let mut markup = b.target();
            if doc.quote_policy.name != "preserve" {
                let q = &doc.quote_policy;
                markup = seg::apply_quotes(&markup, q.open, q.close, q.inner_open, q.inner_close, q.apostrophe);
            }
            let text: String = styled_chars(&markup, &b.tags, (st.bold, st.italic)).iter().map(|c| c.0).collect();
            let size0 = st.size_pt.unwrap_or(10.0);
            jobs.push(Job {
                b,
                face: fonts.pick(&st),
                text,
                bbox: b.bbox.unwrap_or([0.0, 0.0, 100.0, 100.0]),
                free: layout::free_box(part, b, part.width.unwrap_or(595.0), h),
                size0,
                pitch: layout::line_pitch(&b.lines).unwrap_or(size0 * 1.2),
                style: b.style.clone().unwrap_or_default(),
            });
        }
    }
    let fit = |j: &Job, size: f32, min_ratio: f32| layout::fit_with_free(j.face, &j.text, &j.bbox, &j.free, j.b.lines.len(), size, j.pitch / size, min_ratio);
    let mut out: HashMap<String, (layout::Fit, f32)> = jobs.iter().map(|j| (j.b.id.clone(), (fit(j, j.size0, 0.85), 1.0))).collect();
    // uniform size per style
    let mut group_min: HashMap<&str, (f32, usize)> = HashMap::new();
    // (body text only: headings and labels keep their own size)
    for j in jobs.iter().filter(|j| j.b.lines.len() >= 2) {
        let f = &out[&j.b.id].0;
        let e = group_min.entry(j.style.as_str()).or_insert((f32::MAX, 0));
        e.0 = e.0.min(f.size.max(j.size0 * 0.9));
        e.1 += 1;
    }
    for j in jobs.iter().filter(|j| j.b.lines.len() >= 2) {
        let (target, n) = group_min[j.style.as_str()];
        let cur = out[&j.b.id].0.size;
        if n > 1 && target < cur - 0.05 {
            let f = fit(j, target, 1.0);
            if f.overflow <= 0.0 {
                out.insert(j.b.id.clone(), (f, 1.0));
            }
        }
    }
    // horizontal scaling for single lines that still overflow
    for j in &jobs {
        let (f, _) = out[&j.b.id].clone();
        if f.overflow > 0.0 && f.lines.len() == 1 {
            let need = j.face.measure(&f.lines[0], f.size);
            let avail = (j.free[2] - j.free[0]).max(j.bbox[2] - j.bbox[0]);
            let sx = (avail / need).clamp(0.9, 1.0);
            if need * sx <= avail + 0.5 {
                let mut f2 = f;
                f2.overflow = 0.0;
                out.insert(j.b.id.clone(), (f2, sx));
            }
        }
    }
    out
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

type Flag = (bool, bool); // (bold, italic)

impl RawLine {
    /// Same as `text()`, but every character carries the bold/italic flag of its span.
    fn styled(&self) -> Vec<(char, Flag)> {
        let mut spans = self.spans.clone();
        spans.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap());
        let mut raw: Vec<(char, Flag)> = vec![];
        let mut last_x1: Option<f32> = None;
        for sp in &spans {
            let f = (sp.bold, sp.italic);
            if let Some(x1) = last_x1 {
                let gap = sp.x0 - x1;
                if gap > sp.size * 0.15 && !raw.last().map_or(false, |c| c.0 == ' ') && !sp.text.starts_with(' ') {
                    raw.push((' ', f));
                }
            }
            raw.extend(sp.text.chars().map(|c| (c, f)));
            last_x1 = Some(sp.x1);
        }
        // collapse whitespace like split_whitespace().join(" ")
        let mut out: Vec<(char, Flag)> = vec![];
        for (c, f) in raw {
            if c.is_whitespace() {
                if !out.is_empty() && out.last().map_or(false, |l| l.0 != ' ') {
                    out.push((' ', out.last().unwrap().1));
                }
            } else {
                out.push((c, f));
            }
        }
        while out.last().map_or(false, |l| l.0 == ' ') {
            out.pop();
        }
        out
    }
}

#[derive(Clone, Debug)]
struct RawBlock {
    /// `[table, row, column]` when the block sits in a ruled table cell.
    cell: Option<[u32; 3]>,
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
    fn styled(&self) -> Vec<(char, Flag)> {
        let mut out: Vec<(char, Flag)> = vec![];
        for l in &self.lines {
            let t = l.styled();
            if out.last().map_or(false, |c| c.0 == '-') && t.first().map_or(false, |c| c.0.is_lowercase()) {
                out.pop();
                out.extend(t);
            } else {
                if !out.is_empty() {
                    let f = out.last().unwrap().1;
                    out.push((' ', f));
                }
                out.extend(t);
            }
        }
        out
    }
    /// Block markup with inline formatting: runs whose bold/italic differ from the dominant
    /// style become `<g>` tags labelled `b`, `i`, `b+i` or `r` (regular inside bold text).
    fn markup(&self, dominant: Flag) -> (String, Vec<TagDef>) {
        let chars = self.styled();
        let mut runs: Vec<(String, Flag)> = vec![];
        for (c, f) in chars {
            // spaces never start a new run
            let f = if c == ' ' { runs.last().map(|r| r.1).unwrap_or(f) } else { f };
            match runs.last_mut() {
                Some(r) if r.1 == f => r.0.push(c),
                _ => runs.push((c.to_string(), f)),
            }
        }
        let styled_runs = runs.iter().filter(|r| r.1 != dominant && r.0.chars().any(|c| c.is_alphanumeric())).count();
        if styled_runs == 0 {
            let text: String = runs.iter().map(|r| r.0.as_str()).collect();
            return (seg::escape(&text), vec![]);
        }
        let mut markup = String::new();
        let mut tags = vec![];
        for (text, f) in runs {
            if f == dominant || !text.chars().any(|c| c.is_alphanumeric()) {
                markup.push_str(&seg::escape(&text));
                continue;
            }
            let lead = text.len() - text.trim_start().len();
            let trail = text.len() - text.trim_end().len();
            let core = &text[lead..text.len() - trail];
            let id = (tags.len() + 1).to_string();
            let label = match f {
                (true, true) => "b+i",
                (true, false) => "b",
                (false, true) => "i",
                (false, false) => "r",
            };
            markup.push_str(&text[..lead]);
            markup.push_str(&format!("<g id=\"{id}\">{}</g>", seg::escape(core)));
            markup.push_str(&text[text.len() - trail..]);
            tags.push(TagDef { id, kind: TagKind::G, label: label.into(), style: None, raw_open: None, raw_close: None });
        }
        (markup, tags)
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
    if std::env::var_os("TDCAT_DEBUG_SPANS").is_some() {
        for s in &sorted {
            eprintln!(
                "span obj={} x={:.1}-{:.1} y={:.1}-{:.1} base={:.1} size={:.2} b={} i={} font={} {:?}",
                s.obj, s.x0, s.x1, s.y0, s.y1, s.base_y, s.size, s.bold, s.italic, s.font, s.text
            );
        }
    }
    // 1) rows: spans on (almost) the same baseline, or overlapping vertically by ≥ 50 % of the
    //    smaller height (superscripts, mixed sizes)
    sorted.sort_by(|a, b| a.base_y.partial_cmp(&b.base_y).unwrap().then(a.x0.partial_cmp(&b.x0).unwrap()));
    let mut rows: Vec<Vec<Span>> = vec![];
    for s in sorted {
        let sh = s.y1 - s.y0;
        let mut placed = false;
        for r in rows.iter_mut().rev().take(4) {
            let (ry0, ry1) = r.iter().fold((f32::MAX, f32::MIN), |acc, x| (acc.0.min(x.y0), acc.1.max(x.y1)));
            let rbase = r[0].base_y;
            let same_base = (s.base_y - rbase).abs() < 0.35 * s.size.max(1.0);
            let v = overlap(ry0, ry1, s.y0, s.y1);
            if same_base || v >= 0.5 * sh.min(ry1 - ry0) {
                r.push(s.clone());
                placed = true;
                break;
            }
        }
        if !placed {
            rows.push(vec![s]);
        }
    }
    // 2) lines: split each row left to right at gaps wider than the font size (columns)
    let mut lines: Vec<RawLine> = vec![];
    for mut r in rows {
        r.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap());
        let mut cur = RawLine::default();
        let mut right = f32::MIN;
        for s in r {
            if !cur.spans.is_empty() && s.x0 - right > s.size.max(1.0) * 1.0 {
                lines.push(std::mem::take(&mut cur));
                right = f32::MIN;
            }
            right = right.max(s.x1);
            cur.spans.push(s);
        }
        if !cur.spans.is_empty() {
            lines.push(cur);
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
            None => blocks.push(RawBlock { cell: None, lines: vec![l], kind: BlockKind::Paragraph, translate: Translate::Yes, why: None }),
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

/// A ruled table found from vector lines: row and column boundaries (pt, top-left origin).
#[derive(Clone, Debug)]
pub struct RuledTable {
    pub rows: Vec<f32>,
    pub cols: Vec<f32>,
}

impl RuledTable {
    pub fn bbox(&self) -> [f32; 4] {
        [self.cols[0], self.rows[0], *self.cols.last().unwrap(), *self.rows.last().unwrap()]
    }
    fn cell_at(&self, x: f32, y: f32) -> Option<(u32, u32)> {
        let r = self.rows.windows(2).position(|w| y >= w[0] && y <= w[1])?;
        let c = self.cols.windows(2).position(|w| x >= w[0] && x <= w[1])?;
        Some((r as u32, c as u32))
    }
}

fn cluster(mut v: Vec<f32>, tol: f32) -> Vec<f32> {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut out: Vec<f32> = vec![];
    for x in v {
        match out.last_mut() {
            Some(l) if (x - *l).abs() <= tol => *l = (*l + x) / 2.0,
            _ => out.push(x),
        }
    }
    out
}

/// Detect ruled tables: connected sets of thin horizontal and vertical lines forming ≥ 2 rows
/// and ≥ 2 columns (cell borders drawn as separate rules, the usual output of Word, LaTeX and
/// report generators).
pub fn detect_tables(graphics: &[[f32; 4]]) -> Vec<RuledTable> {
    let hs: Vec<[f32; 4]> = graphics.iter().filter(|g| g[3] - g[1] <= 2.5 && g[2] - g[0] >= 15.0).copied().collect();
    let vs: Vec<[f32; 4]> = graphics.iter().filter(|g| g[2] - g[0] <= 2.5 && g[3] - g[1] >= 6.0).copied().collect();
    if hs.len() < 2 || vs.len() < 2 {
        return vec![];
    }
    // union-find over all segments, joined when a horizontal touches a vertical
    let segs: Vec<[f32; 4]> = hs.iter().chain(vs.iter()).copied().collect();
    let mut parent: Vec<usize> = (0..segs.len()).collect();
    fn find(p: &mut [usize], i: usize) -> usize {
        let mut i = i;
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let tol = 2.0;
    for (i, h) in hs.iter().enumerate() {
        for (j, v) in vs.iter().enumerate() {
            let touch = v[0] >= h[0] - tol && v[2] <= h[2] + tol && h[1] >= v[1] - tol && h[3] <= v[3] + tol;
            if touch {
                let (a, b) = (find(&mut parent, i), find(&mut parent, hs.len() + j));
                parent[a] = b;
            }
        }
    }
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..segs.len() {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    let mut out = vec![];
    for (_, idx) in groups {
        let rows = cluster(idx.iter().filter(|&&i| i < hs.len()).map(|&i| (segs[i][1] + segs[i][3]) / 2.0).collect(), 1.5);
        let cols = cluster(idx.iter().filter(|&&i| i >= hs.len()).map(|&i| (segs[i][0] + segs[i][2]) / 2.0).collect(), 1.5);
        if rows.len() >= 2 && cols.len() >= 2 && (rows.len() - 1) * (cols.len() - 1) >= 2 {
            out.push(RuledTable { rows, cols });
        }
    }
    out.sort_by(|a, b| a.rows[0].partial_cmp(&b.rows[0]).unwrap());
    out
}

/// Group spans into blocks; spans inside ruled table cells are grouped per cell and the
/// blocks carry their `[table, row, column]`.
fn group_with_tables(spans: &[Span], graphics: &[[f32; 4]]) -> Vec<RawBlock> {
    let tables = detect_tables(graphics);
    if tables.is_empty() {
        return group_blocks(spans);
    }
    let mut free = vec![];
    let mut cells: std::collections::BTreeMap<(u32, u32, u32), Vec<Span>> = Default::default();
    for s in spans {
        let (cx, cy) = ((s.x0 + s.x1) / 2.0, (s.y0 + s.y1) / 2.0);
        match tables.iter().enumerate().find_map(|(ti, t)| t.cell_at(cx, cy).map(|(r, c)| (ti as u32 + 1, r, c))) {
            Some(k) => cells.entry(k).or_default().push(s.clone()),
            None => free.push(s.clone()),
        }
    }
    let mut blocks = group_blocks(&free);
    for ((t, r, c), sp) in cells {
        for mut b in group_blocks(&sp) {
            b.cell = Some([t, r, c]);
            b.kind = BlockKind::TableCell;
            blocks.push(b);
        }
    }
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
        && compact.is_ascii()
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

/// Patterns that are never prose: IBAN, ЄДРПОУ/РНОКПП codes, standards, page numbering,
/// e-mail, URLs, coordinates, dates and times.
static NON_PROSE: std::sync::LazyLock<Vec<(regex::Regex, &'static str)>> = std::sync::LazyLock::new(|| {
    [
        (r"^[A-Z]{2}\d{2}(?:\s?[A-Z0-9]{4}){3,8}\s?[A-Z0-9]{0,4}$", "IBAN"),
        (r"(?i)^(?:код\s+)?(?:єдрпоу|edrpou)[:\s]*\d{8}$|^\d{8}$|^\d{10}$", "ЄДРПОУ/РНОКПП code"),
        (r"(?i)^(?:page|стор\.?|сторінка|с\.)\s*\d+(?:\s*(?:of|з|із)\s*\d+)?$|^\d+\s*/\s*\d+$|^[-–—]\s*\d+\s*[-–—]$", "page number"),
        (r"^(?:ДСТУ|ISO|EN|IEC|ГОСТ|DIN|BS)\s?[A-Z]*\s?[\d:.\-–]+(?:\s?:\s?\d{4})?$", "standard reference"),
        (r"^[\w.+-]+@[\w-]+\.[\w.]+$", "e-mail"),
        (r"(?i)^(?:https?://|www\.)\S+$", "URL"),
        (r"^-?\d{1,3}[.,]\d+°?\s*[NSEWПнсзд]?,?\s*-?\d{1,3}[.,]\d+°?\s*[NSEWПнсзд]?$", "coordinates"),
        (r"^\d{1,2}[./]\d{1,2}[./]\d{2,4}$|^\d{4}-\d{2}-\d{2}$|^\d{1,2}:\d{2}(?::\d{2})?$", "date/time"),
    ]
    .into_iter()
    .map(|(r, w)| (regex::Regex::new(r).unwrap(), w))
    .collect()
});

/// Classifier (concept, layer 7): every block gets a translate-probability score from
/// weighted features; ≥ 0.7 → translate, < 0.35 → keep, in between → ask the user.
/// The reasons and the score go into `why` and are shown in the block review screen.
fn classify(pages: &mut [Vec<RawBlock>], meta: &[(f32, f32, Vec<Span>, bool)]) {
    // Repeated header/footer text across pages (digits normalised), in the 7 % bands.
    let norm = |t: &str| t.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect::<String>().to_lowercase();
    let band = 0.07;
    let mut freq: HashMap<String, usize> = HashMap::new();
    for (pi, blocks) in pages.iter().enumerate() {
        let h = meta[pi].1;
        for b in blocks {
            let bb = b.bbox();
            if bb[3] < (band + 0.03) * h || bb[1] > (1.0 - band - 0.03) * h {
                *freq.entry(norm(&b.text())).or_default() += 1;
            }
        }
    }
    let n_pages = pages.len();
    // Body size: most frequent size by characters.
    let mut by_size: HashMap<i32, usize> = HashMap::new();
    for s in meta.iter().flat_map(|m| m.2.iter()) {
        *by_size.entry((s.size * 2.0).round() as i32).or_default() += s.text.chars().count();
    }
    let body = by_size.into_iter().max_by_key(|(_, n)| *n).map(|(s, _)| s as f32 / 2.0).unwrap_or(10.0);
    for (pi, blocks) in pages.iter_mut().enumerate() {
        let h = meta[pi].1;
        for b in blocks.iter_mut() {
            let t = b.text();
            let trimmed = t.trim();
            let bb = b.bbox();
            let top = bb[3] < (band + 0.03) * h;
            let bottom = bb[1] > (1.0 - band - 0.03) * h;
            let dom = b.dominant();
            let mut score: f32 = 0.8;
            let mut why: Vec<String> = vec![];
            let mut kind = b.kind;
            let mut add = |d: f32, w: &str, why: &mut Vec<String>| {
                score += d;
                why.push(w.to_string());
            };
            if b.lines.iter().flat_map(|l| l.spans.iter()).any(|s| s.rotated) {
                add(-0.6, "rotated (watermark/margin note?)", &mut why);
                kind = BlockKind::Other;
            }
            if let Some(w) = looks_like_code(trimmed) {
                add(-0.7, w, &mut why);
                if (top || bottom) && w == "number" {
                    kind = BlockKind::PageNumber;
                }
            } else if let Some((_, w)) = NON_PROSE.iter().find(|(r, _)| r.is_match(trimmed)) {
                add(-0.7, w, &mut why);
                if *w == "page number" {
                    kind = BlockKind::PageNumber;
                }
            }
            if (top || bottom) && n_pages > 1 {
                let f = freq.get(&norm(&t)).copied().unwrap_or(0) as f32 / n_pages as f32;
                if f >= 0.6 {
                    add(-0.3, "repeats on most pages", &mut why);
                    if kind != BlockKind::PageNumber {
                        kind = if top { BlockKind::PageHeader } else { BlockKind::PageFooter };
                    }
                } else {
                    add(-0.05, "page margin band", &mut why);
                }
            }
            let font = dom.font.to_lowercase();
            if ["cmmi", "cmsy", "cmex", "math", "symbol", "mtsy", "stix"].iter().any(|m| font.contains(m)) {
                add(-0.6, &format!("math font {font}"), &mut why);
                kind = BlockKind::Formula;
            }
            if font.contains("mono") || font.contains("courier") || font.contains("consol") {
                add(-0.25, "monospaced (code?)", &mut why);
                kind = BlockKind::Code;
            }
            let chars = trimmed.chars().filter(|c| !c.is_whitespace()).count().max(1);
            let letters = trimmed.chars().filter(|c| c.is_alphabetic()).count();
            if letters > 0 && (letters as f32) < 0.4 * chars as f32 {
                add(-0.3, "mostly digits/symbols", &mut why);
            }
            if dom.size < 5.0 {
                add(-0.2, "tiny text", &mut why);
            }
            let words = trimmed.split_whitespace().filter(|w| w.chars().any(|c| c.is_alphabetic())).count();
            if words >= 6 {
                score += 0.15;
            }
            if kind == BlockKind::Paragraph && b.lines.len() <= 3 && trimmed.chars().count() < 140 && (dom.bold || dom.size >= body * 1.2) && letters > 0 {
                kind = BlockKind::Heading;
            }
            let score = score.clamp(0.0, 1.0);
            b.kind = kind;
            b.translate = if score >= 0.7 {
                Translate::Yes
            } else if score < 0.35 {
                Translate::No
            } else {
                Translate::Ask
            };
            b.why = if why.is_empty() { None } else { Some(format!("{} · score {score:.2}", why.join("; "))) };
        }
    }
}

#[cfg(test)]
mod tests;

// ----------------------------------------------------------------------------------------
// Scans: OCR text as blocks (concept, layer 4 "скани")
// ----------------------------------------------------------------------------------------

/// A line recognised by OCR, in page points (top-left origin).
#[derive(Clone, Debug)]
pub struct OcrText {
    pub text: String,
    pub bbox: [f32; 4],
    pub conf: f32,
}

fn median(v: &mut [u8]) -> u8 {
    if v.is_empty() {
        return 255;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

/// Background (around the box) and ink (inside, farthest from the background) colours.
fn sample_colours(img: &image::RgbaImage, px: [u32; 4]) -> ([u8; 3], [u8; 3]) {
    let (w, h) = img.dimensions();
    let [x0, y0, x1, y1] = [px[0].min(w - 1), px[1].min(h - 1), px[2].min(w - 1), px[3].min(h - 1)];
    let mut ch: [Vec<u8>; 3] = [vec![], vec![], vec![]];
    let mut push = |x: u32, y: u32| {
        let p = img.get_pixel(x.min(w - 1), y.min(h - 1));
        for c in 0..3 {
            ch[c].push(p[c]);
        }
    };
    let (ex0, ey0, ex1, ey1) = (x0.saturating_sub(3), y0.saturating_sub(3), (x1 + 3).min(w - 1), (y1 + 3).min(h - 1));
    for x in (ex0..=ex1).step_by(2) {
        push(x, ey0);
        push(x, ey1);
    }
    for y in (ey0..=ey1).step_by(2) {
        push(ex0, y);
        push(ex1, y);
    }
    let bg = [median(&mut ch[0]), median(&mut ch[1]), median(&mut ch[2])];
    let mut inside: Vec<(u32, [u8; 3])> = vec![];
    for y in (y0..=y1).step_by(1) {
        for x in (x0..=x1).step_by(2) {
            let p = img.get_pixel(x, y);
            let d = (0..3).map(|c| (p[c] as i32 - bg[c] as i32).unsigned_abs()).sum::<u32>();
            inside.push((d, [p[0], p[1], p[2]]));
        }
    }
    inside.sort_by(|a, b| b.0.cmp(&a.0));
    let n = (inside.len() / 10).max(1).min(inside.len());
    let ink = if n == 0 {
        [0, 0, 0]
    } else {
        let s = inside[..n].iter().fold([0u32; 3], |a, (_, p)| [a[0] + p[0] as u32, a[1] + p[1] as u32, a[2] + p[2] as u32]);
        [(s[0] / n as u32) as u8, (s[1] / n as u32) as u8, (s[2] / n as u32) as u8]
    };
    (bg, ink)
}

/// Add OCR lines of a scanned page as translatable blocks. Their locator `ocr:RRGGBB` carries
/// the background colour the overlay paints over the scanned text before typesetting.
/// Returns the number of blocks added.
pub fn add_ocr_blocks(doc: &mut Document, page: usize, lines: &[OcrText], img: &image::RgbaImage, dpi: f32, engine: &str) -> usize {
    let name = format!("page:{page}");
    let Some(pi) = doc.parts.iter().position(|p| p.name == name) else { return 0 };
    let k = dpi / 72.0;
    let spans: Vec<Span> = lines
        .iter()
        .filter(|l| l.text.chars().any(|c| c.is_alphanumeric()))
        .map(|l| {
            let h = (l.bbox[3] - l.bbox[1]).max(1.0);
            let px = [(l.bbox[0] * k) as u32, (l.bbox[1] * k) as u32, (l.bbox[2] * k) as u32, (l.bbox[3] * k) as u32];
            let (_, ink) = sample_colours(img, px);
            Span {
                obj: usize::MAX,
                text: l.text.clone(),
                x0: l.bbox[0],
                x1: l.bbox[2],
                y0: l.bbox[1],
                y1: l.bbox[3],
                // OCR line boxes span ascenders to descenders: ≈ 1.05 × the font size
                size: (h * 0.95).max(4.0),
                base_y: l.bbox[3] - h * 0.2,
                rotated: false,
                font: "OCR".into(),
                bold: false,
                italic: false,
                color: Color::Rgb(ink[0], ink[1], ink[2]),
            }
        })
        .collect();
    if spans.is_empty() {
        return 0;
    }
    let mut sizes: Vec<f32> = spans.iter().map(|s| s.size).collect();
    sizes.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let body = sizes[sizes.len() / 2];
    // OCR box heights vary with ascenders/descenders: snap near-body sizes to the body size
    // so lines of one paragraph stay one block.
    let mut spans = spans;
    for sp in spans.iter_mut() {
        if (sp.size - body).abs() < body * 0.22 {
            sp.size = body;
        }
    }
    let conf = lines.iter().map(|l| l.conf).sum::<f32>() / lines.len().max(1) as f32;
    let raw = group_blocks(&spans);
    let start = doc.parts[pi].blocks.len();
    let mut out = vec![];
    for (bi, rb) in raw.into_iter().enumerate() {
        let dom = rb.dominant();
        let bb = rb.bbox();
        let px = [(bb[0] * k) as u32, (bb[1] * k) as u32, (bb[2] * k) as u32, (bb[3] * k) as u32];
        let (bg, _) = sample_colours(img, px);
        let style_id = doc.intern_style(Style {
            font_family: Some(if dom.size > body * 1.3 { "OCR-Bold".into() } else { "OCR".into() }),
            size_pt: Some((dom.size * 10.0).round() / 10.0),
            bold: dom.size > body * 1.3,
            color: Some(dom.color.clone()),
            ..Default::default()
        });
        let text = rb.text();
        let anchor = format!("{name}#ocr:{bi}");
        let segments = seg::split_sentences(&seg::escape(&text))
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
        let has_letters = text.chars().filter(|c| c.is_alphabetic()).count() >= 2;
        out.push(Block {
            id: short_hash(&anchor),
            kind: if dom.size > body * 1.3 && rb.lines.len() <= 2 { BlockKind::Heading } else { BlockKind::Paragraph },
            ord: (start + bi) as u32,
            bbox: Some(bb),
            z: u32::MAX,
            translate: if has_letters { Translate::Yes } else { Translate::No },
            why: Some(format!("OCR ({engine}, confidence {:.0} %)", conf * 100.0)),
            lock_hash: None,
            style: Some(style_id.clone()),
            tags: vec![],
            segments,
            lines: rb.lines.iter().map(|l| Line { bbox: l.bbox(), baseline: l.baseline(), text: l.text(), style: style_id.clone() }).collect(),
            locator: format!("ocr:{:02X}{:02X}{:02X}", bg[0], bg[1], bg[2]),
            joiner: " ".into(),
            cell: None,
            level: None,
        });
    }
    let n = out.len();
    // Pictures on the scan (not covered by text) become graphics regions, so the rebuild
    // (mode A) keeps them as figures.
    let text_boxes: Vec<[f32; 4]> = out.iter().filter_map(|b| b.bbox).collect();
    let figs = detect_image_regions(img, dpi, &text_boxes);
    doc.parts[pi].graphics.extend(figs);
    doc.parts[pi].blocks.extend(out);
    doc.meta.insert(format!("page:{page}:ocr"), engine.into());
    n
}

/// Regions of a page image with "ink" that no text box covers: photos, charts, logos.
/// Grid of 4 pt cells → connected components → boxes (pt) larger than 40 × 30 pt.
pub fn detect_image_regions(img: &image::RgbaImage, dpi: f32, text_boxes: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let k = dpi / 72.0;
    let cell = 4.0f32;
    let (w, h) = img.dimensions();
    let (gw, gh) = (((w as f32 / k) / cell).ceil() as usize, ((h as f32 / k) / cell).ceil() as usize);
    if gw == 0 || gh == 0 {
        return vec![];
    }
    // paper colour: median of a sparse sample
    let mut ch: [Vec<u8>; 3] = [vec![], vec![], vec![]];
    for y in (0..h).step_by(17) {
        for x in (0..w).step_by(17) {
            let p = img.get_pixel(x, y);
            for c in 0..3 {
                ch[c].push(p[c]);
            }
        }
    }
    let bg = [median(&mut ch[0]), median(&mut ch[1]), median(&mut ch[2])];
    let covered = |cx: f32, cy: f32| text_boxes.iter().any(|t| cx >= t[0] - 4.0 && cx <= t[2] + 4.0 && cy >= t[1] - 4.0 && cy <= t[3] + 4.0);
    let mut ink = vec![false; gw * gh];
    for gy in 0..gh {
        for gx in 0..gw {
            let (cx, cy) = ((gx as f32 + 0.5) * cell, (gy as f32 + 0.5) * cell);
            if covered(cx, cy) {
                continue;
            }
            let (x0, y0) = ((gx as f32 * cell * k) as u32, (gy as f32 * cell * k) as u32);
            let (x1, y1) = ((((gx + 1) as f32 * cell * k) as u32).min(w), (((gy + 1) as f32 * cell * k) as u32).min(h));
            let (mut n, mut d) = (0u32, 0u32);
            for y in (y0..y1).step_by(2) {
                for x in (x0..x1).step_by(2) {
                    let p = img.get_pixel(x, y);
                    n += 1;
                    if (0..3).map(|c| (p[c] as i32 - bg[c] as i32).unsigned_abs()).sum::<u32>() > 60 {
                        d += 1;
                    }
                }
            }
            ink[gy * gw + gx] = n > 0 && d * 5 > n; // > 20 % of the cell differs from paper
        }
    }
    let mut seen = vec![false; gw * gh];
    let mut out = vec![];
    for start in 0..gw * gh {
        if !ink[start] || seen[start] {
            continue;
        }
        let mut stack = vec![start];
        seen[start] = true;
        let (mut minx, mut miny, mut maxx, mut maxy, mut count) = (usize::MAX, usize::MAX, 0, 0, 0usize);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % gw, i / gw);
            minx = minx.min(x);
            maxx = maxx.max(x);
            miny = miny.min(y);
            maxy = maxy.max(y);
            count += 1;
            let mut push = |j: usize| {
                if ink[j] && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if x > 0 {
                push(i - 1);
            }
            if x + 1 < gw {
                push(i + 1);
            }
            if y > 0 {
                push(i - gw);
            }
            if y + 1 < gh {
                push(i + gw);
            }
        }
        let bw = (maxx - minx + 1) as f32 * cell;
        let bh = (maxy - miny + 1) as f32 * cell;
        let fill = count as f32 / ((maxx - minx + 1) * (maxy - miny + 1)) as f32;
        if bw >= 40.0 && bh >= 30.0 && fill > 0.15 {
            out.push([minx as f32 * cell, miny as f32 * cell, (maxx + 1) as f32 * cell, (maxy + 1) as f32 * cell]);
        }
    }
    out
}

/// Running headers, footers and page numbers among OCR blocks: text in the top/bottom 7 %
/// that repeats on most scanned pages (digits normalised), or a bare number there.
pub fn classify_ocr_bands(doc: &mut Document) {
    let norm = |t: &str| t.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect::<String>().to_lowercase();
    let pages: Vec<usize> = doc
        .parts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.kind == PartKind::Page && p.blocks.iter().any(|b| b.locator.starts_with("ocr:")))
        .map(|(i, _)| i)
        .collect();
    let mut freq: HashMap<String, usize> = HashMap::new();
    for &pi in &pages {
        let h = doc.parts[pi].height.unwrap_or(842.0);
        for b in doc.parts[pi].blocks.iter().filter(|b| b.locator.starts_with("ocr:")) {
            if let Some(bb) = b.bbox {
                if bb[3] < 0.1 * h || bb[1] > 0.9 * h {
                    *freq.entry(norm(&seg::plain_text(&b.source()))).or_default() += 1;
                }
            }
        }
    }
    for &pi in &pages {
        let h = doc.parts[pi].height.unwrap_or(842.0);
        for b in doc.parts[pi].blocks.iter_mut().filter(|b| b.locator.starts_with("ocr:") && b.kind != BlockKind::TableCell) {
            let Some(bb) = b.bbox else { continue };
            let (top, bottom) = (bb[3] < 0.1 * h, bb[1] > 0.9 * h);
            if !(top || bottom) {
                continue;
            }
            let t = seg::plain_text(&b.source());
            if t.trim().chars().all(|c| c.is_ascii_digit() || c.is_whitespace() || "-–—/.".contains(c)) {
                b.kind = BlockKind::PageNumber;
                b.translate = Translate::No;
            } else if pages.len() > 1 && freq.get(&norm(&t)).copied().unwrap_or(0) * 10 >= pages.len() * 6 {
                b.kind = if top { BlockKind::PageHeader } else { BlockKind::PageFooter };
            }
        }
    }
}

/// A layout region from a document-parsing model (PaddleOCR-VL and similar), page points.
#[derive(Clone, Debug)]
pub struct LayoutRegion {
    /// Model label: `doc_title`, `paragraph_title`, `text`, `table`, `image`, `chart`,
    /// `formula`, `header`, `footer`, `number`, `figure_title`, `footnote`, `seal`, …
    pub label: String,
    pub text: String,
    pub bbox: [f32; 4],
    /// Table content as rows × cells (parsed from HTML/OTSL), for `table` regions.
    pub table: Option<Vec<Vec<String>>>,
}

/// Font size that lets `chars` characters fill a box (≈ 0.5 em per character, 1.2 leading).
fn size_for_box(bb: &[f32; 4], chars: usize, single_line_h: bool) -> f32 {
    let (w, h) = ((bb[2] - bb[0]).max(1.0), (bb[3] - bb[1]).max(1.0));
    if single_line_h || chars == 0 {
        return (h / 1.25).clamp(5.0, 48.0);
    }
    let s = (w * h / (0.5 * 1.2 * chars as f32)).sqrt();
    // never larger than one line filling the height
    s.min(h / 1.2).clamp(5.0, 48.0)
}

/// Blocks from layout regions of a scanned page (concept, layer 4 with a document-parsing
/// model): reading order kept, headings with levels, tables as cells, pictures and formulas as
/// graphics (kept as pixels by the overlay, cut as figures by the rebuild).
pub fn add_layout_blocks(doc: &mut Document, page: usize, regions: &[LayoutRegion], img: &image::RgbaImage, dpi: f32, engine: &str) -> usize {
    let name = format!("page:{page}");
    let Some(pi) = doc.parts.iter().position(|p| p.name == name) else { return 0 };
    let k = dpi / 72.0;
    let px = |b: &[f32; 4]| [(b[0] * k).max(0.0) as u32, (b[1] * k).max(0.0) as u32, (b[2] * k) as u32, (b[3] * k) as u32];
    let start = doc.parts[pi].blocks.len();
    let mut out: Vec<Block> = vec![];
    let mut graphics = vec![];
    let mut tables = 0u32;
    let make =
        |doc: &mut Document, out: &mut Vec<Block>, text: &str, bb: [f32; 4], kind: BlockKind, level: Option<u8>, cell: Option<[u32; 3]>, single: bool| {
            let text = text.trim();
            if text.is_empty() {
                return;
            }
            let (bg, ink) = sample_colours(img, px(&bb));
            let size = size_for_box(&bb, text.chars().count(), single);
            let bold = matches!(kind, BlockKind::Heading);
            let style_id = doc.intern_style(Style {
                font_family: Some(if bold { "OCR-Bold".into() } else { "OCR".into() }),
                size_pt: Some((size * 10.0).round() / 10.0),
                bold,
                color: Some(Color::Rgb(ink[0], ink[1], ink[2])),
                ..Default::default()
            });
            let idx = start + out.len();
            let anchor = format!("{name}#layout:{idx}");
            let letters = text.chars().filter(|c| c.is_alphabetic()).count();
            let translate = if matches!(kind, BlockKind::PageNumber) || letters < 2 { Translate::No } else { Translate::Yes };
            let segments: Vec<Segment> = seg::split_sentences(&seg::escape(text))
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    let mut sg = Segment::new(&format!("{anchor}#{i}"), s);
                    if !seg::plain_text(&sg.source).chars().any(|c| c.is_alphabetic()) {
                        sg.locked = true;
                    }
                    sg
                })
                .collect();
            // synthetic lines for the overlay: evenly spaced baselines
            let pitch = size * 1.2;
            let n = (((bb[3] - bb[1]) / pitch).round() as usize).max(1);
            let lines = (0..n)
                .map(|i| {
                    let top = bb[1] + i as f32 * pitch;
                    Line { bbox: [bb[0], top, bb[2], top + pitch], baseline: top + size * 0.95, text: String::new(), style: style_id.clone() }
                })
                .collect();
            out.push(Block {
                id: short_hash(&anchor),
                kind,
                ord: idx as u32,
                bbox: Some(bb),
                z: u32::MAX,
                translate,
                why: Some(format!("{engine} layout")),
                lock_hash: None,
                style: Some(style_id),
                tags: vec![],
                segments,
                lines,
                locator: format!("ocr:{:02X}{:02X}{:02X}", bg[0], bg[1], bg[2]),
                joiner: " ".into(),
                cell,
                level,
            });
        };
    for r in regions {
        let label = r.label.to_lowercase();
        let text = clean_markdown(&r.text);
        match label.as_str() {
            "image" | "chart" | "figure" | "seal" | "header_image" | "footer_image" | "formula" | "display_formula" | "inline_formula" | "formula_number"
            | "algorithm" => graphics.push(r.bbox),
            "table" => {
                let rows = r.table.clone().unwrap_or_default();
                if rows.is_empty() {
                    graphics.push(r.bbox);
                    continue;
                }
                tables += 1;
                let ncols = rows.iter().map(|x| x.len()).max().unwrap_or(1).max(1);
                // column widths ∝ longest text in the column, rows of equal height (estimated)
                let weights: Vec<f32> =
                    (0..ncols).map(|c| rows.iter().map(|row| row.get(c).map_or(0, |t| t.chars().count())).max().unwrap_or(0).max(3) as f32).collect();
                let total: f32 = weights.iter().sum();
                let (tw, th) = (r.bbox[2] - r.bbox[0], r.bbox[3] - r.bbox[1]);
                let rh = th / rows.len() as f32;
                let mut x = r.bbox[0];
                let mut xs = vec![x];
                for wgt in &weights {
                    x += tw * wgt / total;
                    xs.push(x);
                }
                for (ri, row) in rows.iter().enumerate() {
                    for (ci, t) in row.iter().enumerate() {
                        let cb = [xs[ci] + 2.0, r.bbox[1] + ri as f32 * rh + 2.0, xs[ci + 1] - 2.0, r.bbox[1] + (ri + 1) as f32 * rh - 2.0];
                        make(doc, &mut out, t, cb, BlockKind::TableCell, None, Some([100 + tables, ri as u32, ci as u32]), true);
                    }
                }
            }
            "doc_title" => make(doc, &mut out, &text, r.bbox, BlockKind::Heading, Some(1), None, false),
            "paragraph_title" | "title" => make(doc, &mut out, &text, r.bbox, BlockKind::Heading, Some(2), None, false),
            "header" => make(doc, &mut out, &text, r.bbox, BlockKind::PageHeader, None, None, true),
            "footer" => make(doc, &mut out, &text, r.bbox, BlockKind::PageFooter, None, None, true),
            "number" | "page_number" => make(doc, &mut out, &text, r.bbox, BlockKind::PageNumber, None, None, true),
            "figure_title" | "table_title" | "chart_title" | "caption" | "figure_caption" | "table_caption" => {
                make(doc, &mut out, &text, r.bbox, BlockKind::Caption, None, None, false)
            }
            _ => make(doc, &mut out, &text, r.bbox, BlockKind::Paragraph, None, None, false),
        }
    }
    let n = out.len();
    doc.parts[pi].graphics.extend(graphics);
    doc.parts[pi].blocks.extend(out);
    doc.meta.insert(format!("page:{page}:ocr"), engine.into());
    n
}

/// Strip Markdown a parser may emit around plain text (`# `, `**`, `__`, list markers kept).
fn clean_markdown(t: &str) -> String {
    let t = t.trim().trim_start_matches('#').trim();
    t.replace("**", "").replace("__", "").replace("<br>", " ").replace("<br/>", " ")
}

/// Replace the source text of a block (e.g. a better reading of the same region).
pub fn set_block_source(b: &mut Block, text: &str) {
    let anchor = b.segments.first().map(|s| s.id.rsplit_once('#').map(|x| x.0.to_string()).unwrap_or_default()).unwrap_or_default();
    b.segments = seg::split_sentences(&seg::escape(text.trim()))
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            let mut sg = Segment::new(&format!("{anchor}#{i}"), s);
            if !seg::plain_text(&sg.source).chars().any(|c| c.is_alphabetic()) {
                sg.locked = true;
            }
            sg
        })
        .collect();
    b.tags.clear();
}

/// Parse a recognised table: HTML (`<tr><td>…`), OTSL (`<fcel>…<nl>`) or Markdown pipes.
pub fn parse_table_text(t: &str) -> Vec<Vec<String>> {
    let strip = |s: &str| -> String {
        let mut out = String::new();
        let mut in_tag = false;
        for c in s.chars() {
            match c {
                '<' => in_tag = true,
                '>' => in_tag = false,
                _ if !in_tag => out.push(c),
                _ => {}
            }
        }
        out.replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&nbsp;", " ")
            .replace("&quot;", "\"")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    if t.to_lowercase().contains("<tr") {
        // HTML: tags are ASCII, so lower-casing keeps byte offsets
        let low = t.to_ascii_lowercase();
        let mut rows = vec![];
        let mut pos = 0;
        while let Some(r0) = low[pos..].find("<tr").map(|i| pos + i) {
            let r1 = low[r0..].find("</tr").map(|i| r0 + i).unwrap_or(low.len());
            let mut cells = vec![];
            let mut c = r0 + 3;
            while let Some(c0) = [low[c..r1].find("<td"), low[c..r1].find("<th")].into_iter().flatten().min().map(|i| c + i) {
                let open_end = low[c0..r1].find('>').map(|i| c0 + i + 1).unwrap_or(r1);
                let close = low[open_end..r1].find("</t").map(|i| open_end + i).unwrap_or(r1);
                cells.push(strip(&t[open_end..close]));
                c = close.max(open_end) + 1;
                if c >= r1 {
                    break;
                }
            }
            if !cells.is_empty() {
                rows.push(cells);
            }
            pos = r1 + 1;
            if pos >= low.len() {
                break;
            }
        }
        return rows;
    }
    if t.contains("<fcel>") || t.contains("<ecel>") || t.contains("<nl>") {
        return t
            .split("<nl>")
            .map(|row| {
                let mut cells = vec![];
                let mut rest = row;
                while let Some(pos) = rest.find('<') {
                    let tag_end = rest[pos..].find('>').map(|e| pos + e + 1).unwrap_or(rest.len());
                    let tag = &rest[pos..tag_end];
                    let next = rest[tag_end..].find('<').map(|e| tag_end + e).unwrap_or(rest.len());
                    let body = &rest[tag_end..next];
                    match tag {
                        "<fcel>" => cells.push(strip(body)),
                        "<ecel>" | "<lcel>" | "<ucel>" | "<xcel>" => cells.push(String::new()),
                        _ => {}
                    }
                    rest = &rest[next..];
                }
                cells
            })
            .filter(|r: &Vec<String>| !r.is_empty())
            .collect();
    }
    t.lines()
        .map(|l| l.trim())
        .filter(|l| l.starts_with('|') && !l.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')))
        .map(|l| l.trim_matches('|').split('|').map(|c| strip(c)).collect())
        .collect()
}

impl PdfEngine {
    /// Searchable PDF: the original pages plus an invisible text layer with the OCR text
    /// (source language), so scans can be searched and copied.
    pub fn add_invisible_text(&self, bytes: &[u8], doc: &Document, fonts: &FontSet) -> Result<Vec<u8>> {
        let mut pdf = self.pdfium.load_pdf_from_byte_slice(bytes, None)?;
        let face = fonts.pick(&Style::default());
        let token = pdf.fonts_mut().load_true_type_from_bytes(&face.bytes, true)?;
        for part in doc.parts.iter().filter(|p| p.kind == PartKind::Page) {
            let pno: usize = part.name.trim_start_matches("page:").parse().unwrap_or(0);
            let h = part.height.unwrap_or(842.0);
            let mut page = pdf.pages().get(pno as PdfPageIndex)?;
            for b in part.blocks.iter().filter(|b| b.locator.starts_with("ocr:")) {
                for l in &b.lines {
                    let size = ((l.bbox[3] - l.bbox[1]) * 0.8).max(4.0);
                    let natural = face.measure(&l.text, size).max(1.0);
                    let sx = ((l.bbox[2] - l.bbox[0]) / natural).clamp(0.2, 5.0);
                    let mut obj = page.objects_mut().create_text_object(
                        PdfPoints::new(l.bbox[0] / sx),
                        PdfPoints::new(h - l.baseline),
                        &l.text,
                        token,
                        PdfPoints::new(size),
                    )?;
                    obj.scale(sx, 1.0)?;
                    if let Some(t) = obj.as_text_object_mut() {
                        t.set_render_mode(PdfPageTextRenderMode::Invisible)?;
                    }
                }
            }
            page.regenerate_content()?;
        }
        Ok(pdf.save_to_bytes()?)
    }
}
