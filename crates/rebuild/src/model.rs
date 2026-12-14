//! Semantic model of a document, derived from the IR (layer 6 → mode A).

use anyhow::Result;
use tdcat_ir::*;
use tdcat_pdf::PdfEngine;
use tdcat_segment as seg;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

/// Inline content: markup with opaque tags plus the tag table that says what they mean.
#[derive(Clone, Debug, Default)]
pub struct Rich {
    pub markup: String,
    pub tags: Vec<TagDef>,
}

impl Rich {
    pub fn plain(&self) -> String {
        seg::plain_text(&self.markup)
    }
}

#[derive(Clone, Debug)]
pub enum Item {
    Heading {
        level: u8,
        text: Rich,
        size: f32,
        color: Option<[u8; 3]>,
    },
    Para {
        text: Rich,
        size: f32,
        bold: bool,
        italic: bool,
        color: Option<[u8; 3]>,
        align: Align,
        dir_rtl: bool,
    },
    ListItem {
        text: Rich,
        ordered: bool,
        level: u8,
        size: f32,
    },
    /// rows × columns × paragraphs in the cell
    Table {
        rows: Vec<Vec<Vec<Rich>>>,
        size: f32,
    },
    Figure {
        png: Vec<u8>,
        width_pt: f32,
        height_pt: f32,
        page: usize,
        bbox: [f32; 4],
    },
    /// Figure or table caption: joined to the neighbouring figure in the rebuild.
    Caption {
        text: Rich,
    },
    Rule,
    /// A block kept exactly as in the source (codes, formulas…).
    Verbatim {
        text: String,
        size: f32,
    },
    PageBreak,
}

#[derive(Clone, Debug)]
pub struct Model {
    pub title: String,
    pub lang: String,
    pub page_w: f32,
    pub page_h: f32,
    /// left, top, right, bottom (pt)
    pub margins: [f32; 4],
    pub body_size: f32,
    pub serif: bool,
    pub font_hint: String,
    pub justify: bool,
    pub columns: u8,
    pub header: Option<Rich>,
    pub footer: Option<Rich>,
    pub page_numbers: bool,
    pub items: Vec<Item>,
}

/// Target text of a block (falls back to the source), with the quote policy applied.
pub fn block_rich(doc: &Document, b: &Block) -> Rich {
    let mut markup = if b.translate == Translate::Yes { b.target() } else { b.source() };
    let q = &doc.quote_policy;
    if q.name != "preserve" && b.translate == Translate::Yes {
        markup = seg::apply_quotes(&markup, q.open, q.close, q.inner_open, q.inner_close, q.apostrophe);
    }
    Rich { markup, tags: b.tags.clone() }
}

fn style_of<'a>(doc: &'a Document, b: &Block) -> Option<&'a Style> {
    b.style.as_deref().and_then(|s| doc.style(s))
}

fn rgb(c: &Option<Color>) -> Option<[u8; 3]> {
    match c {
        Some(Color::Rgb(r, g, b)) if (*r, *g, *b) != (0, 0, 0) => Some([*r, *g, *b]),
        Some(Color::Cmyk(c, m, y, k)) => {
            let f = |v: u16| 1.0 - (v as f32 / 1000.0).min(1.0);
            let kk = f(*k);
            Some([(255.0 * f(*c) * kk) as u8, (255.0 * f(*m) * kk) as u8, (255.0 * f(*y) * kk) as u8])
        }
        _ => None,
    }
}

fn overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> f32 {
    (a1.min(b1) - a0.max(b0)).max(0.0)
}

fn inside(inner: &[f32; 4], outer: &[f32; 4]) -> bool {
    let cx = (inner[0] + inner[2]) / 2.0;
    let cy = (inner[1] + inner[3]) / 2.0;
    cx >= outer[0] && cx <= outer[2] && cy >= outer[1] && cy <= outer[3]
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn near(a: &[f32; 4], b: &[f32; 4], gap: f32) -> bool {
    a[0] - gap <= b[2] && b[0] - gap <= a[2] && a[1] - gap <= b[3] && b[1] - gap <= a[3]
}

/// Cluster graphics into figure regions; returns (figures, horizontal rules).
fn figure_regions(part: &Part, w: f32, h: f32) -> (Vec<[f32; 4]>, Vec<[f32; 4]>) {
    let mut rules = vec![];
    let mut boxes: Vec<[f32; 4]> = vec![];
    for g in &part.graphics {
        let gw = g[2] - g[0];
        let gh = g[3] - g[1];
        if gw * gh > 0.85 * w * h {
            continue;
        }
        if gh <= 3.5 && gw > 0.3 * w {
            rules.push(*g);
            continue;
        }
        if gw < 1.5 || gh < 1.5 {
            continue;
        }
        boxes.push(*g);
    }
    // union-find style merge until stable
    let mut changed = true;
    while changed {
        changed = false;
        'outer: for i in 0..boxes.len() {
            for j in i + 1..boxes.len() {
                if near(&boxes[i], &boxes[j], 6.0) {
                    let u = union(boxes[i], boxes[j]);
                    boxes[i] = u;
                    boxes.remove(j);
                    changed = true;
                    break 'outer;
                }
            }
        }
    }
    let mut figs = vec![];
    for r in boxes {
        let area = (r[2] - r[0]) * (r[3] - r[1]);
        if area < 600.0 {
            continue;
        }
        // A single box with a long paragraph inside is a callout background, not a figure.
        let paras_inside = part.blocks.iter().filter(|b| b.bbox.map_or(false, |bb| inside(&bb, &r))).filter(|b| b.lines.len() > 3).count();
        let graphics_inside = part.graphics.iter().filter(|g| inside(g, &r)).count();
        if paras_inside > 0 && graphics_inside <= 1 {
            continue;
        }
        figs.push(r);
    }
    (figs, rules)
}

#[derive(Clone, Debug)]
enum Flow {
    Block(usize),
    Figure([f32; 4]),
    Rule([f32; 4]),
}

fn flow_bbox(part: &Part, f: &Flow) -> [f32; 4] {
    match f {
        Flow::Block(i) => part.blocks[*i].bbox.unwrap_or([0.0; 4]),
        Flow::Figure(r) | Flow::Rule(r) => *r,
    }
}

/// Column-aware reading order: full-width elements split the page into bands; inside a
/// band the left column is read before the right one.
fn reading_order(part: &Part, flows: Vec<Flow>, w: f32) -> Vec<Flow> {
    let mid = w / 2.0;
    let is_full = |b: &[f32; 4]| b[0] < mid - 20.0 && b[2] > mid + 20.0;
    let mut sorted = flows;
    sorted.sort_by(|a, b| flow_bbox(part, a)[1].partial_cmp(&flow_bbox(part, b)[1]).unwrap());
    let mut out = vec![];
    let mut band: Vec<Flow> = vec![];
    let flush = |band: &mut Vec<Flow>, out: &mut Vec<Flow>| {
        let (mut left, mut right): (Vec<Flow>, Vec<Flow>) = band.drain(..).partition(|f| {
            let b = flow_bbox(part, f);
            (b[0] + b[2]) / 2.0 < mid
        });
        left.sort_by(|a, b| flow_bbox(part, a)[1].partial_cmp(&flow_bbox(part, b)[1]).unwrap());
        right.sort_by(|a, b| flow_bbox(part, a)[1].partial_cmp(&flow_bbox(part, b)[1]).unwrap());
        out.extend(left);
        out.extend(right);
    };
    for f in sorted {
        let b = flow_bbox(part, &f);
        if is_full(&b) {
            flush(&mut band, &mut out);
            out.push(f);
        } else {
            band.push(f);
        }
    }
    flush(&mut band, &mut out);
    out
}

fn list_marker(text: &str) -> Option<(bool, usize)> {
    let t = text.trim_start();
    let lead = text.len() - t.len();
    for m in ["• ", "· ", "– ", "— ", "- ", "▪ ", "● ", "◦ ", "■ ", "□ ", "* "] {
        if t.starts_with(m) {
            return Some((false, lead + m.len()));
        }
    }
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() && digits.len() <= 3 {
        let rest = &t[digits.len()..];
        if rest.starts_with(". ") || rest.starts_with(") ") {
            return Some((true, lead + digits.len() + 2));
        }
    }
    None
}

/// Strip a list marker from the beginning of markup (the marker is plain text there).
fn strip_prefix_markup(markup: &str, n_plain_chars: usize) -> String {
    let items = seg::parse(markup);
    let mut left = n_plain_chars;
    let mut out = vec![];
    for it in items {
        if left > 0 {
            if let seg::Inline::Text(t) = &it {
                let len = t.len();
                if len <= left {
                    left -= len;
                    continue;
                }
                out.push(seg::Inline::Text(t[left..].to_string()));
                left = 0;
                continue;
            }
        }
        out.push(it);
    }
    seg::serialize(&out)
}

fn is_justified(b: &Block) -> bool {
    if b.lines.len() < 3 {
        return false;
    }
    let bb = b.bbox.unwrap_or([0.0; 4]);
    let full = b.lines[..b.lines.len() - 1].iter().filter(|l| (l.bbox[2] - bb[2]).abs() < 2.5).count();
    full as f32 >= 0.8 * (b.lines.len() - 1) as f32
}

/// Build the semantic model. `figure_source` is the PDF to cut figures from (the
/// overlay-translated PDF when available); `engine` is needed for PDF documents.
pub fn build_model(doc: &Document, engine: Option<&PdfEngine>, figure_source: Option<&[u8]>) -> Result<Model> {
    let first = doc.parts.first();
    let (pw, ph) = match (doc.kind, first) {
        (DocKind::Pdf, Some(p)) => (p.width.unwrap_or(595.28), p.height.unwrap_or(841.89)),
        (DocKind::Pptx, Some(p)) => (p.width.map(|w| w / 12700.0).unwrap_or(960.0), p.height.map(|h| h / 12700.0).unwrap_or(540.0)),
        _ => (595.28, 841.89),
    };
    // Body size and font class: weighted by characters of paragraph blocks.
    let mut sizes: std::collections::BTreeMap<i32, usize> = Default::default();
    let mut serif_chars = 0usize;
    let mut all_chars = 0usize;
    let mut fam_count: std::collections::BTreeMap<String, usize> = Default::default();
    for (_, b) in doc.blocks() {
        if matches!(b.kind, BlockKind::Paragraph | BlockKind::ListItem | BlockKind::TableCell | BlockKind::Shape) {
            if let Some(st) = style_of(doc, b) {
                let n = seg::plain_text(&b.source()).chars().count();
                if let Some(sz) = st.size_pt {
                    *sizes.entry((sz * 10.0).round() as i32).or_default() += n;
                }
                let fam = st.font_family.clone().unwrap_or_default();
                let l = fam.to_lowercase();
                if ["times", "serif", "roman", "georgia", "cambria", "garamond", "minion", "book"].iter().any(|k| l.contains(k)) && !l.contains("sans") {
                    serif_chars += n;
                }
                all_chars += n;
                *fam_count.entry(fam.split('+').last().unwrap_or("").to_string()).or_default() += n;
            }
        }
    }
    let body = sizes.iter().max_by_key(|(_, n)| **n).map(|(s, _)| *s as f32 / 10.0).unwrap_or(11.0).clamp(7.0, 16.0);
    let font_hint = fam_count.into_iter().max_by_key(|(_, n)| *n).map(|(f, _)| f).unwrap_or_default();

    // Margins from the body text area.
    let mut area = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    // DOCX headers/footers live in their own parts: first non-empty one is the running text.
    let part_text = |k: PartKind| {
        doc.parts
            .iter()
            .filter(|p| p.kind == k)
            .flat_map(|p| p.blocks.iter())
            .find(|b| b.translate != Translate::No || b.segments.iter().any(|s| !s.source.is_empty()))
            .map(|b| block_rich(doc, b))
    };
    let mut header = if doc.kind == DocKind::Docx { part_text(PartKind::Header) } else { None };
    let mut footer = if doc.kind == DocKind::Docx { part_text(PartKind::Footer) } else { None };
    let mut page_numbers = false;
    let mut justified = (0usize, 0usize);
    for (_, b) in doc.blocks() {
        match b.kind {
            BlockKind::PageHeader => {
                header.get_or_insert_with(|| block_rich(doc, b));
                continue;
            }
            BlockKind::PageFooter => {
                footer.get_or_insert_with(|| block_rich(doc, b));
                continue;
            }
            BlockKind::PageNumber => {
                page_numbers = true;
                continue;
            }
            _ => {}
        }
        if b.lines.len() >= 3 {
            justified.1 += 1;
            if is_justified(b) {
                justified.0 += 1;
            }
        }
        if doc.kind == DocKind::Pdf {
            if let Some(bb) = b.bbox {
                area = [area[0].min(bb[0]), area[1].min(bb[1]), area[2].max(bb[2]), area[3].max(bb[3])];
            }
        }
    }
    let margins = if area[0] < f32::MAX {
        [area[0].clamp(36.0, 100.0), area[1].clamp(36.0, 110.0), (pw - area[2]).clamp(36.0, 100.0), (ph - area[3]).clamp(42.0, 110.0)]
    } else {
        [64.0, 64.0, 64.0, 64.0]
    };

    let mut items = vec![];
    // Heading levels by size rank.
    let mut head_sizes: Vec<i32> = doc
        .blocks()
        .filter(|(_, b)| b.kind == BlockKind::Heading)
        .filter_map(|(_, b)| style_of(doc, b).and_then(|s| s.size_pt))
        .map(|s| (s * 10.0).round() as i32)
        .collect();
    head_sizes.sort_unstable_by(|a, b| b.cmp(a));
    head_sizes.dedup();
    let level_of = |sz: Option<f32>| -> u8 {
        let s = sz.map(|v| (v * 10.0).round() as i32).unwrap_or(0);
        (head_sizes.iter().position(|x| *x == s).unwrap_or(0) as u8 + 1).min(4)
    };

    let mut table_at: std::collections::HashMap<(usize, u32), usize> = Default::default();
    for (pi, part) in doc.parts.iter().enumerate() {
        if matches!(part.kind, PartKind::Header | PartKind::Footer | PartKind::Comments | PartKind::Meta | PartKind::Notes)
            || part.name.contains("/charts/")
            || part.name.contains("/diagrams/")
        {
            continue;
        }
        let w = part.width.unwrap_or(pw);
        let h = part.height.unwrap_or(ph);
        // Ruled tables are rebuilt as tables: their rules are not figures.
        let table_boxes: Vec<[f32; 4]> = {
            let mut m: std::collections::BTreeMap<u32, [f32; 4]> = Default::default();
            for b in part.blocks.iter().filter(|b| b.cell.is_some()) {
                if let (Some([t, ..]), Some(bb)) = (b.cell, b.bbox) {
                    let e = m.entry(t).or_insert(bb);
                    *e = union(*e, bb);
                }
            }
            m.into_values().map(|r| [r[0] - 14.0, r[1] - 14.0, r[2] + 14.0, r[3] + 14.0]).collect()
        };
        let mut part_ng = part.clone();
        part_ng.graphics.retain(|g| {
            let (cx, cy) = ((g[0] + g[2]) / 2.0, (g[1] + g[3]) / 2.0);
            !table_boxes.iter().any(|t| cx >= t[0] && cy >= t[1] && cx <= t[2] && cy <= t[3])
        });
        let (figs, rules) = if doc.kind == DocKind::Pdf { figure_regions(&part_ng, w, h) } else { (vec![], vec![]) };
        let mut flows: Vec<Flow> = vec![];
        for (bi, b) in part.blocks.iter().enumerate() {
            if matches!(b.kind, BlockKind::PageHeader | BlockKind::PageFooter | BlockKind::PageNumber) || b.locator.starts_with("alt:") {
                continue;
            }
            if let Some(bb) = b.bbox {
                if figs.iter().any(|f| inside(&bb, f)) {
                    continue; // labels travel inside the figure image
                }
            }
            flows.push(Flow::Block(bi));
        }
        flows.extend(figs.iter().map(|f| Flow::Figure(*f)));
        flows.extend(rules.iter().map(|r| Flow::Rule(*r)));
        let ordered = if doc.kind == DocKind::Pdf { reading_order(part, flows, w) } else { flows };

        // Table detection for OOXML: consecutive TableCell blocks are already grouped by Word;
        // we keep them as paragraphs inside a table only when coming from DOCX tables (not tracked
        // in the IR yet), so cells flow as paragraphs.
        let items_before = items.len();
        for f in ordered {
            match f {
                Flow::Rule(_) => items.push(Item::Rule),
                Flow::Figure(r) => {
                    let src = figure_source;
                    if let (Some(e), Some(bytes)) = (engine, src) {
                        let pad = 2.0;
                        let region = [r[0] - pad, r[1] - pad, r[2] + pad, r[3] + pad];
                        if let Ok(img) = e.render_region(bytes, pi, region, 200.0) {
                            let mut png = std::io::Cursor::new(Vec::new());
                            if image::DynamicImage::ImageRgba8(img).write_to(&mut png, image::ImageFormat::Png).is_ok() {
                                items.push(Item::Figure {
                                    png: png.into_inner(),
                                    width_pt: region[2] - region[0],
                                    height_pt: region[3] - region[1],
                                    page: pi,
                                    bbox: r,
                                });
                            }
                        }
                    }
                }
                Flow::Block(bi) => {
                    let b = &part.blocks[bi];
                    let st = style_of(doc, b).cloned().unwrap_or_default();
                    let size = st.size_pt.unwrap_or(body);
                    let rich = block_rich(doc, b);
                    if rich.plain().trim().is_empty() {
                        continue;
                    }
                    if let Some([t, r, c]) = b.cell {
                        // Table cells are collected into one table item (consecutive cells of the same table).
                        let (r, c) = (r as usize, c as usize);
                        let idx = match table_at.get(&(pi, t)) {
                            Some(i) => *i,
                            None => {
                                items.push(Item::Table { rows: vec![], size: size.min(body) });
                                table_at.insert((pi, t), items.len() - 1);
                                items.len() - 1
                            }
                        };
                        if let Some(Item::Table { rows, .. }) = items.get_mut(idx) {
                            while rows.len() <= r {
                                rows.push(vec![]);
                            }
                            while rows[r].len() <= c {
                                rows[r].push(vec![]);
                            }
                            rows[r][c].push(rich);
                        }
                        continue;
                    }
                    if b.translate == Translate::No {
                        items.push(Item::Verbatim { text: seg::plain_text(&b.source()), size });
                        continue;
                    }
                    let is_heading = b.kind == BlockKind::Heading || (size >= body * 1.25 && b.lines.len() <= 3 && rich.plain().len() < 160);
                    if is_heading {
                        let level = b.level.unwrap_or_else(|| level_of(st.size_pt)).clamp(1, 4);
                        // Headings styled like body text (DOCX styles, slide titles) get a size by level.
                        let size = if size <= body * 1.08 { body * [1.6, 1.35, 1.15, 1.05][level as usize - 1] } else { size };
                        items.push(Item::Heading { level, text: rich, size, color: rgb(&st.color) });
                        continue;
                    }
                    let plain = rich.plain();
                    if let Some((ordered, cut)) = list_marker(&plain) {
                        let markup = strip_prefix_markup(&rich.markup, cut);
                        items.push(Item::ListItem { text: Rich { markup, tags: rich.tags }, ordered, level: 0, size });
                        continue;
                    }
                    if b.kind == BlockKind::ListItem {
                        items.push(Item::ListItem { text: rich, ordered: false, level: 0, size });
                        continue;
                    }
                    if b.kind == BlockKind::Caption || is_caption_text(&b.source()) {
                        items.push(Item::Caption { text: rich });
                        continue;
                    }
                    let align = if is_justified(b) {
                        Align::Justify
                    } else {
                        match tdcat_pdf::layout::detect_alignment(&b.lines, &b.bbox.unwrap_or([0.0; 4])) {
                            tdcat_pdf::layout::Align::Center => Align::Center,
                            tdcat_pdf::layout::Align::Right => Align::Right,
                            tdcat_pdf::layout::Align::Left => Align::Left,
                        }
                    };
                    let rtl = is_rtl(&doc.tgt_lang);
                    items.push(Item::Para { text: rich, size, bold: st.bold, italic: st.italic, color: rgb(&st.color), align, dir_rtl: rtl });
                }
            }
        }
        // Source page boundaries are soft in mode A, except a page that opens with a top-level
        // heading: that is a chapter start, so it starts a new page in the rebuild too.
        if pi > 0 && doc.kind == DocKind::Pptx && items.len() > items_before {
            items.insert(items_before, Item::PageBreak); // one slide = one page
        } else if pi > 0 && items.len() > items_before {
            let first = items[items_before..].iter().position(|it| !matches!(it, Item::Rule)).map(|k| items_before + k);
            if let Some(k) = first {
                if matches!(items[k], Item::Heading { level: 1, .. }) {
                    items.insert(items_before, Item::PageBreak);
                }
            }
        }
    }
    // Two-column documents: most pages have blocks on both halves.
    let mut two_col_pages = 0;
    let n_pages = doc.parts.iter().filter(|p| p.kind == PartKind::Page).count();
    for part in doc.parts.iter().filter(|p| p.kind == PartKind::Page) {
        let w = part.width.unwrap_or(pw);
        let l = part.blocks.iter().filter(|b| b.bbox.map_or(false, |bb| bb[2] < w * 0.55 && b.lines.len() >= 3)).count();
        let r = part.blocks.iter().filter(|b| b.bbox.map_or(false, |bb| bb[0] > w * 0.45 && b.lines.len() >= 3)).count();
        if l >= 1 && r >= 1 && overlap(0.0, 1.0, 0.0, 1.0) > 0.0 {
            two_col_pages += 1;
        }
    }
    let columns = if doc.kind == DocKind::Pdf && two_col_pages * 2 > n_pages && n_pages > 1 { 2 } else { 1 };
    let title = doc
        .parts
        .iter()
        .filter(|p| p.kind == PartKind::Meta)
        .flat_map(|p| p.blocks.iter())
        .find(|b| b.locator == "title")
        .map(|b| block_rich(doc, b).plain())
        .unwrap_or_else(|| doc.src.clone());
    Ok(Model {
        title,
        lang: doc.tgt_lang.clone(),
        page_w: pw,
        page_h: ph,
        margins,
        body_size: body,
        serif: all_chars > 0 && serif_chars * 2 > all_chars,
        font_hint,
        justify: justified.1 > 0 && justified.0 * 2 >= justified.1,
        columns,
        header,
        footer,
        page_numbers,
        items,
    })
}

/// "Figure 1.", "Рис. 2", "Table 3:", "Таблиця 4 –" … at the start of a short block.
fn is_caption_text(markup: &str) -> bool {
    let t = seg::plain_text(markup);
    let t = t.trim();
    if t.chars().count() > 160 {
        return false;
    }
    let low = t.to_lowercase();
    ["figure", "fig.", "table", "chart", "рисунок", "рис.", "таблиця", "табл.", "діаграма", "abbildung", "tabelle", "rysunek", "tabela"]
        .iter()
        .any(|p| low.starts_with(p))
}

/// The texts a faithful rebuild must contain, in reading order (verification input).
pub fn expected_texts(m: &Model) -> Vec<(&'static str, String)> {
    let mut out = vec![];
    for it in &m.items {
        match it {
            Item::Heading { text, .. } => out.push(("heading", text.plain())),
            Item::Para { text, .. } => out.push(("paragraph", text.plain())),
            Item::ListItem { text, .. } => out.push(("list item", text.plain())),
            Item::Caption { text } => out.push(("caption", text.plain())),
            Item::Verbatim { text, .. } => out.push(("kept text", text.clone())),
            Item::Table { rows, .. } => {
                for r in rows {
                    for c in r {
                        for p in c {
                            out.push(("table cell", p.plain()));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out.retain(|(_, t)| t.chars().any(|c| c.is_alphanumeric()));
    out
}

pub fn is_rtl(lang: &str) -> bool {
    matches!(lang.split(['-', '_']).next().unwrap_or(""), "ar" | "he" | "fa" | "ur" | "yi" | "ps")
}
