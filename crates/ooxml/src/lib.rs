//! # tdcat-ooxml
//!
//! DOCX and PPTX ⇄ IR without Office, LibreOffice or Python.
//!
//! * Each paragraph (`w:p`, `a:p`) becomes one IR block, split into sentence segments.
//! * Run fragmentation is normalised: adjacent runs with identical properties are merged
//!   (Word splits text at every `rsid`, spell-check mark or edit).
//! * The dominant run style of the paragraph is the block style; deviating runs (bold word,
//!   superscript, link, tracked insertion) become paired `<g>` tags; tabs, breaks, images,
//!   fields, equations and deleted text become standalone `<x>` tags.
//! * Bookmarks and comment ranges are hoisted to the paragraph edges, proof-reading marks
//!   and `lastRenderedPageBreak` hints are dropped.
//! * Write-back rebuilds only translated paragraphs from the IR; every other byte of every
//!   part is copied unchanged. Standalone tags lost by a provider (images!) are re-appended
//!   at the end of the paragraph, so content is never silently deleted.

pub mod dom;

use anyhow::{Context, Result};
use dom::{Elem, Node};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use tdcat_ir::*;
use tdcat_segment as seg;

/// Which flavour of DrawingML/WordprocessingML a part uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flavour {
    /// WordprocessingML: `w:p`, `w:r`, `w:t`, `w:rPr`, `w:pPr`.
    Word,
    /// DrawingML (PPTX): `a:p`, `a:r`, `a:t`, `a:rPr`, `a:pPr`, `a:endParaRPr`.
    Drawing,
}

impl Flavour {
    fn p(&self) -> &'static str {
        match self {
            Flavour::Word => "w:p",
            Flavour::Drawing => "a:p",
        }
    }
    fn r(&self) -> &'static str {
        match self {
            Flavour::Word => "w:r",
            Flavour::Drawing => "a:r",
        }
    }
    fn t(&self) -> &'static str {
        match self {
            Flavour::Word => "w:t",
            Flavour::Drawing => "a:t",
        }
    }
    fn rpr(&self) -> &'static str {
        match self {
            Flavour::Word => "w:rPr",
            Flavour::Drawing => "a:rPr",
        }
    }
    fn ppr(&self) -> &'static str {
        match self {
            Flavour::Word => "w:pPr",
            Flavour::Drawing => "a:pPr",
        }
    }
}

/// Paragraph content after normalisation.
#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Text {
        rpr: String,
        text: String,
    },
    /// Standalone opaque content (raw XML) with a short label.
    X {
        raw: String,
        label: String,
    },
    /// Container start (hyperlink, tracked insertion, smart tag…).
    Open {
        raw_open: String,
        raw_close: String,
        label: String,
    },
    Close,
}

/// A paragraph split into head (pPr + hoisted markers), body tokens and tail.
#[derive(Debug, Default)]
struct Para {
    head: String,
    toks: Vec<Tok>,
    tail: String,
}

fn label_for_rpr(rpr: &str) -> String {
    let mut l = vec![];
    if rpr.contains(":b/>") || rpr.contains(":b ") || rpr.contains(" b=\"1\"") {
        l.push("b");
    }
    if rpr.contains(":i/>") || rpr.contains(":i ") || rpr.contains(" i=\"1\"") {
        l.push("i");
    }
    if rpr.contains(":u ") || rpr.contains(":u/>") || rpr.contains(" u=\"sng\"") {
        l.push("u");
    }
    if rpr.contains("superscript") || rpr.contains("baseline=\"30000\"") {
        l.push("sup");
    }
    if rpr.contains("subscript") || rpr.contains("baseline=\"-25000\"") {
        l.push("sub");
    }
    if l.is_empty() {
        "fmt".into()
    } else {
        l.join("+")
    }
}

fn run_start_tag(e: &Elem, fl: Flavour) -> String {
    // Keep run attributes only for DrawingML (`a:r` has none of interest); drop Word rsids.
    let _ = e;
    format!("<{}>", fl.r())
}

/// Flatten a run into tokens.
fn tokenize_run(run: &Elem, fl: Flavour, out: &mut Vec<Tok>) {
    let rpr = run.child(fl.rpr()).map(|e| e.raw()).unwrap_or_default();
    let open = run_start_tag(run, fl);
    let close = format!("</{}>", fl.r());
    for n in &run.children {
        let Node::Elem(c) = n else { continue };
        if c.name == fl.rpr() {
            continue;
        }
        if c.name == fl.t() {
            let text = seg::unescape(&c.inner_raw());
            if !text.is_empty() {
                out.push(Tok::Text { rpr: rpr.clone(), text });
            }
            continue;
        }
        match c.name.as_str() {
            "w:lastRenderedPageBreak" => {}
            "w:tab" | "w:ptab" => out.push(Tok::X { raw: format!("{open}{rpr}{}{close}", c.raw()), label: "tab".into() }),
            "w:br" | "w:cr" => out.push(Tok::X { raw: format!("{open}{rpr}{}{close}", c.raw()), label: "br".into() }),
            "w:noBreakHyphen" => out.push(Tok::Text { rpr: rpr.clone(), text: "\u{2011}".into() }),
            "w:softHyphen" => out.push(Tok::Text { rpr: rpr.clone(), text: "\u{00AD}".into() }),
            "w:drawing" | "w:pict" | "mc:AlternateContent" | "w:object" => {
                out.push(Tok::X { raw: format!("{open}{rpr}{}{close}", c.raw()), label: "img".into() })
            }
            "w:footnoteReference" | "w:endnoteReference" => out.push(Tok::X { raw: format!("{open}{rpr}{}{close}", c.raw()), label: "fn".into() }),
            "w:fldChar" | "w:instrText" => out.push(Tok::X { raw: format!("{open}{rpr}{}{close}", c.raw()), label: "field".into() }),
            _ => out.push(Tok::X { raw: format!("{open}{rpr}{}{close}", c.raw()), label: c.local().to_string() }),
        }
    }
}

const HOIST_HEAD: &[&str] = &["w:bookmarkStart", "w:commentRangeStart", "w:permStart", "w:moveFromRangeStart", "w:moveToRangeStart"];
const HOIST_TAIL: &[&str] = &["w:bookmarkEnd", "w:commentRangeEnd", "w:permEnd", "w:moveFromRangeEnd", "w:moveToRangeEnd"];
const CONTAINERS: &[&str] = &["w:hyperlink", "w:ins", "w:moveTo", "w:smartTag", "w:customXml", "w:fldSimple", "w:dir", "w:bdo"];

fn tokenize_children(parent: &Elem, fl: Flavour, para: &mut Para, toks: &mut Vec<Tok>, hoisted_head: &mut String, hoisted_tail: &mut String) {
    for n in &parent.children {
        let Node::Elem(c) = n else { continue };
        let name = c.name.as_str();
        if name == fl.ppr() {
            para.head.push_str(&c.raw());
        } else if name == "a:endParaRPr" {
            para.tail.push_str(&c.raw());
        } else if name == fl.r() {
            tokenize_run(c, fl, toks);
        } else if name == "w:proofErr" {
        } else if HOIST_HEAD.contains(&name) {
            hoisted_head.push_str(&c.raw());
        } else if HOIST_TAIL.contains(&name) {
            hoisted_tail.push_str(&c.raw());
        } else if CONTAINERS.contains(&name) && !c.is_empty_tag() {
            let label = match name {
                "w:hyperlink" => "link",
                "w:ins" | "w:moveTo" => "ins",
                "w:fldSimple" => "field",
                _ => "span",
            };
            toks.push(Tok::Open { raw_open: c.start.clone(), raw_close: c.end.clone(), label: label.into() });
            tokenize_children(c, fl, para, toks, hoisted_head, hoisted_tail);
            toks.push(Tok::Close);
        } else if name == "a:br" {
            toks.push(Tok::X { raw: c.raw(), label: "br".into() });
        } else if name == "a:fld" {
            toks.push(Tok::X { raw: c.raw(), label: "field".into() });
        } else if name == "m:oMath" || name == "m:oMathPara" {
            toks.push(Tok::X { raw: c.raw(), label: "math".into() });
        } else if name == "w:del" || name == "w:moveFrom" {
            toks.push(Tok::X { raw: c.raw(), label: "del".into() });
        } else {
            toks.push(Tok::X { raw: c.raw(), label: c.local().to_string() });
        }
    }
}

fn tokenize_para(p: &Elem, fl: Flavour) -> Para {
    let mut para = Para::default();
    let mut toks = vec![];
    let mut hh = String::new();
    let mut ht = String::new();
    tokenize_children(p, fl, &mut para, &mut toks, &mut hh, &mut ht);
    para.head.push_str(&hh);
    // Hoisted end markers go before a:endParaRPr / at the end.
    para.tail = format!("{ht}{}", para.tail);
    // Merge adjacent text with identical rPr.
    let mut merged: Vec<Tok> = vec![];
    for t in toks {
        if let (Some(Tok::Text { rpr: r1, text: t1 }), Tok::Text { rpr: r2, text: t2 }) = (merged.last_mut(), &t) {
            if r1 == r2 {
                t1.push_str(t2);
                continue;
            }
        }
        merged.push(t);
    }
    para.toks = merged;
    para
}

/// Dominant rPr by character count.
fn base_rpr(toks: &[Tok]) -> String {
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for t in toks {
        if let Tok::Text { rpr, text } = t {
            *count.entry(rpr.as_str()).or_default() += text.chars().count();
        }
    }
    count.into_iter().max_by_key(|(_, n)| *n).map(|(r, _)| r.to_string()).unwrap_or_default()
}

/// Paragraph → (markup, tag table, base rPr).
fn para_to_markup(para: &Para) -> (String, Vec<TagDef>, String) {
    let base = base_rpr(&para.toks);
    let mut tags: Vec<TagDef> = vec![];
    let mut out = String::new();
    let mut open_stack: Vec<String> = vec![];
    let mut next_id = 1;
    for t in &para.toks {
        match t {
            Tok::Text { rpr, text } => {
                if *rpr == base {
                    out.push_str(&seg::escape(text));
                } else {
                    let id = next_id.to_string();
                    next_id += 1;
                    tags.push(TagDef {
                        id: id.clone(),
                        kind: TagKind::G,
                        label: label_for_rpr(rpr),
                        style: None,
                        raw_open: Some(rpr.clone()),
                        raw_close: None,
                    });
                    out.push_str(&format!("<g id=\"{id}\">{}</g>", seg::escape(text)));
                }
            }
            Tok::X { raw, label } => {
                let id = next_id.to_string();
                next_id += 1;
                tags.push(TagDef { id: id.clone(), kind: TagKind::X, label: label.clone(), style: None, raw_open: Some(raw.clone()), raw_close: None });
                out.push_str(&format!("<x id=\"{id}\"/>"));
            }
            Tok::Open { raw_open, raw_close, label } => {
                let id = next_id.to_string();
                next_id += 1;
                // Container tags are marked with style = "container".
                tags.push(TagDef {
                    id: id.clone(),
                    kind: TagKind::G,
                    label: label.clone(),
                    style: Some("container".into()),
                    raw_open: Some(raw_open.clone()),
                    raw_close: Some(raw_close.clone()),
                });
                open_stack.push(id.clone());
                out.push_str(&format!("<g id=\"{id}\">"));
            }
            Tok::Close => {
                open_stack.pop();
                out.push_str("</g>");
            }
        }
    }
    // Same-format runs next to each other get separate g tags: merge `</g><g id=N>` when both
    // tags carry the identical rPr (keeps segments readable for MT).
    (out, tags, base)
}

fn xml_text(fl: Flavour, rpr: &str, text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    match fl {
        Flavour::Word => {
            let mut s = String::new();
            // Split on tabs/newlines into proper Word elements.
            let mut buf = String::new();
            let flush = |buf: &mut String, s: &mut String| {
                if !buf.is_empty() {
                    s.push_str(&format!("<w:r>{rpr}<w:t xml:space=\"preserve\">{}</w:t></w:r>", seg::escape(buf)));
                    buf.clear();
                }
            };
            for c in text.chars() {
                match c {
                    '\t' => {
                        flush(&mut buf, &mut s);
                        s.push_str(&format!("<w:r>{rpr}<w:tab/></w:r>"));
                    }
                    '\n' => {
                        flush(&mut buf, &mut s);
                        s.push_str(&format!("<w:r>{rpr}<w:br/></w:r>"));
                    }
                    _ => buf.push(c),
                }
            }
            flush(&mut buf, &mut s);
            s
        }
        Flavour::Drawing => {
            let rpr = if rpr.is_empty() { "<a:rPr lang=\"uk-UA\" dirty=\"0\"/>".to_string() } else { set_lang(rpr) };
            text.split('\n')
                .enumerate()
                .map(|(i, part)| {
                    let br = if i > 0 { "<a:br/>" } else { "" };
                    if part.is_empty() {
                        br.to_string()
                    } else {
                        format!("{br}<a:r>{rpr}<a:t>{}</a:t></a:r>", seg::escape(part))
                    }
                })
                .collect()
        }
    }
}

/// Mark DrawingML run properties with the target language (spell-check in PowerPoint).
fn set_lang(rpr: &str) -> String {
    if let Some(i) = rpr.find(" lang=\"") {
        let rest = &rpr[i + 7..];
        if let Some(j) = rest.find('"') {
            return format!("{} lang=\"uk-UA\"{}", &rpr[..i], &rest[j + 1..]);
        }
    }
    rpr.to_string()
}

/// Rebuild the paragraph body from target markup.
fn markup_to_body(markup: &str, tags: &[TagDef], base: &str, fl: Flavour) -> String {
    let find = |id: &str| tags.iter().find(|t| t.id == id);
    let mut out = String::new();
    let mut stack: Vec<&TagDef> = vec![];
    let mut used_x: Vec<String> = vec![];
    for it in seg::parse(markup) {
        match it {
            seg::Inline::Text(t) => {
                let rpr =
                    stack.iter().rev().find(|d| d.style.as_deref() != Some("container")).and_then(|d| d.raw_open.clone()).unwrap_or_else(|| base.to_string());
                out.push_str(&xml_text(fl, &rpr, &t));
            }
            seg::Inline::Open(id) => {
                if let Some(d) = find(&id) {
                    if d.style.as_deref() == Some("container") {
                        out.push_str(d.raw_open.as_deref().unwrap_or(""));
                    }
                    stack.push(d);
                }
            }
            seg::Inline::Close(_) => {
                if let Some(d) = stack.pop() {
                    if d.style.as_deref() == Some("container") {
                        out.push_str(d.raw_close.as_deref().unwrap_or(""));
                    }
                }
            }
            seg::Inline::Empty(id) => {
                if let Some(d) = find(&id) {
                    if d.kind == TagKind::X && !used_x.contains(&id) {
                        out.push_str(d.raw_open.as_deref().unwrap_or(""));
                        used_x.push(id);
                    }
                }
            }
        }
    }
    // Close containers left open by a sloppy provider.
    while let Some(d) = stack.pop() {
        if d.style.as_deref() == Some("container") {
            out.push_str(d.raw_close.as_deref().unwrap_or(""));
        }
    }
    // Never lose images, fields or footnote references: re-append missing standalone tags.
    for d in tags.iter().filter(|d| d.kind == TagKind::X && !used_x.contains(&d.id)) {
        out.push_str(d.raw_open.as_deref().unwrap_or(""));
    }
    out
}

/// Context while walking a part.
struct Walk<'a> {
    fl: Flavour,
    /// Alt-text counter (`alt:N` locators).
    alt_counter: u32,
    /// Chart string-cache values (series names, categories): `cv:N` locators.
    cv_counter: u32,
    in_str_cache: bool,
    part_name: String,
    counter: u32,
    blocks: Vec<Block>,
    doc: &'a mut Document,
    /// Replacement mode: locator → (target markup, tags, base rPr).
    replace: Option<&'a BTreeMap<String, (String, Vec<TagDef>, String)>>,
    in_cell: u32,
    /// Table tracking: (table no., rows seen, cells seen in the current row).
    tables: u32,
    cell_stack: Vec<(u32, u32, u32)>,
    title_shape: bool,
    shape_bbox: Option<[f32; 4]>,
}

fn kind_for(p: &Elem, para: &Para, w: &Walk) -> BlockKind {
    if w.title_shape {
        return BlockKind::Heading;
    }
    if w.in_cell > 0 {
        return BlockKind::TableCell;
    }
    if let Some(ppr) = p.child(w.fl.ppr()) {
        if let Some(ps) = ppr.find("w:pStyle") {
            let v = ps.attr("w:val").unwrap_or_default().to_lowercase();
            if v.starts_with("heading") || v.starts_with("title") || v.contains("заголов") {
                return BlockKind::Heading;
            }
            if v.contains("caption") {
                return BlockKind::Caption;
            }
            if v.starts_with("list") || v.contains("bullet") || v.contains("number") || v.contains("список") {
                return BlockKind::ListItem;
            }
        }
        if ppr.contains("w:numPr") {
            return BlockKind::ListItem;
        }
    }
    let _ = para;
    match w.fl {
        Flavour::Drawing => BlockKind::Shape,
        Flavour::Word => BlockKind::Paragraph,
    }
}

fn xfrm_bbox(sp: &Elem) -> Option<[f32; 4]> {
    let x = sp.find("a:xfrm")?;
    let off = x.child("a:off")?;
    let ext = x.child("a:ext")?;
    let ox: f32 = off.attr("x")?.parse().ok()?;
    let oy: f32 = off.attr("y")?.parse().ok()?;
    let cx: f32 = ext.attr("cx")?.parse().ok()?;
    let cy: f32 = ext.attr("cy")?.parse().ok()?;
    Some([ox, oy, ox + cx, oy + cy])
}

fn walk_nodes(nodes: &mut [Node], w: &mut Walk) {
    for n in nodes.iter_mut() {
        let Node::Elem(e) = n else { continue };
        if e.name == w.fl.p() {
            let idx = w.counter;
            w.counter += 1;
            let locator = format!("p:{idx}");
            let para = tokenize_para(e, w.fl);
            if let Some(map) = w.replace {
                if let Some((markup, tags, base)) = map.get(&locator) {
                    let body = markup_to_body(markup, tags, base, w.fl);
                    let inner = format!("{}{}{}", para.head, body, para.tail);
                    let rebuilt = format!("{}{}{}", e.start, inner, if e.end.is_empty() { String::new() } else { e.end.clone() });
                    if let Ok(mut parsed) = dom::parse(&rebuilt) {
                        if let Some(Node::Elem(ne)) = parsed.pop() {
                            *e = ne;
                        }
                    }
                }
                // Nested paragraphs (text boxes) live inside opaque runs: walk them too.
                walk_nodes(&mut e.children, w);
                continue;
            }
            let has_text = para.toks.iter().any(|t| matches!(t, Tok::Text { text, .. } if text.chars().any(|c| c.is_alphabetic())));
            // Number-only table cells are kept as locked blocks: mode A rebuilds tables from the IR.
            let numeric_cell = !has_text && w.in_cell > 0 && para.toks.iter().any(|t| matches!(t, Tok::Text { text, .. } if !text.trim().is_empty()));
            if has_text || numeric_cell {
                let (markup, tags, base) = para_to_markup(&para);
                let kind = kind_for(e, &para, w);
                let anchor = format!("{}#{}", w.part_name, locator);
                let style_id = w.doc.intern_style(style_from_rpr(&base, w.fl));
                let sents = seg::split_sentences(&markup);
                let segments = sents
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
                w.blocks.push(Block {
                    id: short_hash(&anchor),
                    kind,
                    ord: idx,
                    bbox: if w.fl == Flavour::Drawing { w.shape_bbox } else { None },
                    z: 0,
                    translate: if numeric_cell { Translate::No } else { Translate::Yes },
                    why: if numeric_cell { Some("numbers only".into()) } else { None },
                    lock_hash: None,
                    style: Some(style_id),
                    tags,
                    segments,
                    lines: vec![],
                    locator,
                    joiner: " ".into(),
                    cell: w.cell_stack.last().map(|c| [c.0, c.1.saturating_sub(1), c.2.saturating_sub(1)]).filter(|_| w.in_cell > 0),
                    level: heading_level(e, w),
                });
            }
            walk_nodes(&mut e.children, w);
            continue;
        }
        // Chart series names and category labels (c:strCache/c:pt/c:v).
        if e.name == "c:v" && w.in_str_cache {
            let idx = w.cv_counter;
            w.cv_counter += 1;
            let locator = format!("cv:{idx}");
            let text: String = e.children.iter().filter_map(|c| if let Node::Text(t) = c { Some(t.as_str()) } else { None }).collect();
            if let Some(map) = w.replace {
                if let Some((markup, _, _)) = map.get(&locator) {
                    e.children = vec![Node::Text(seg::escape(&seg::plain_text(markup)))];
                }
            } else if seg::unescape(&text).chars().filter(|c| c.is_alphabetic()).count() >= 2 {
                let anchor = format!("{}#{}", w.part_name, locator);
                w.blocks.push(Block {
                    id: short_hash(&anchor),
                    kind: BlockKind::Shape,
                    ord: 200_000 + idx,
                    bbox: None,
                    z: 0,
                    translate: Translate::Yes,
                    why: Some("chart series/category".into()),
                    lock_hash: None,
                    style: None,
                    tags: vec![],
                    segments: vec![Segment::new(&format!("{anchor}#0"), seg::escape(&seg::unescape(&text)))],
                    lines: vec![],
                    locator,
                    joiner: " ".into(),
                    cell: None,
                    level: None,
                });
            }
            continue;
        }
        let saved_cache = w.in_str_cache;
        if e.name == "c:strCache" {
            w.in_str_cache = true;
        }
        if e.name == "c:numCache" {
            w.in_str_cache = false;
        }
        // Alt text of pictures and shapes (wp:docPr / p:cNvPr @descr).
        if e.name == "wp:docPr" || e.name == "p:cNvPr" {
            let idx = w.alt_counter;
            w.alt_counter += 1;
            let locator = format!("alt:{idx}");
            if let Some(map) = w.replace {
                if let Some((markup, _, _)) = map.get(&locator) {
                    let new = seg::plain_text(markup).replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
                    if let Some(old) = e.attr("descr") {
                        let old_raw = old.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
                        e.start = e.start.replacen(&format!("descr=\"{old_raw}\""), &format!("descr=\"{new}\""), 1);
                    }
                }
            } else if let Some(d) = e.attr("descr").map(|d| seg::unescape(&d)).filter(|d| d.chars().filter(|c| c.is_alphabetic()).count() >= 2) {
                let anchor = format!("{}#{}", w.part_name, locator);
                w.blocks.push(Block {
                    id: short_hash(&anchor),
                    kind: BlockKind::Caption,
                    ord: 100_000 + idx,
                    bbox: None,
                    z: 0,
                    translate: Translate::Yes,
                    why: Some("alt text".into()),
                    lock_hash: None,
                    style: None,
                    tags: vec![],
                    segments: vec![Segment::new(&format!("{anchor}#0"), seg::escape(&d))],
                    lines: vec![],
                    locator,
                    joiner: " ".into(),
                    cell: None,
                    level: None,
                });
            }
        }
        // Context tracking
        let is_cell = e.name == "w:tc" || e.name == "a:tc";
        let is_tbl = e.name == "w:tbl" || e.name == "a:tbl";
        if is_tbl {
            w.tables += 1;
            w.cell_stack.push((w.tables, 0, 0));
        }
        if e.name == "w:tr" || e.name == "a:tr" {
            if let Some(t) = w.cell_stack.last_mut() {
                t.1 += 1;
                t.2 = 0;
            }
        }
        let is_sp = e.name == "p:sp";
        let saved_title = w.title_shape;
        let saved_bbox = w.shape_bbox;
        if is_cell {
            w.in_cell += 1;
            if let Some(t) = w.cell_stack.last_mut() {
                t.2 += 1;
            }
        }
        if is_sp {
            let ph = e.find("p:ph").and_then(|p| p.attr("type")).unwrap_or_default();
            w.title_shape = ph == "title" || ph == "ctrTitle";
            w.shape_bbox = xfrm_bbox(e);
        }
        walk_nodes(&mut e.children, w);
        if is_cell {
            w.in_cell -= 1;
        }
        if is_tbl {
            w.cell_stack.pop();
        }
        w.in_str_cache = saved_cache;
        if is_sp {
            w.title_shape = saved_title;
            w.shape_bbox = saved_bbox;
        }
    }
}

/// Outline level of a heading paragraph: `Heading2` → 2, `Title` and slide titles → 1.
fn heading_level(p: &Elem, w: &Walk) -> Option<u8> {
    if w.title_shape {
        return Some(1);
    }
    let ppr = p.child(w.fl.ppr())?;
    if let Some(l) = ppr.find("w:outlineLvl").and_then(|o| o.attr("w:val")).and_then(|v| v.parse::<u8>().ok()) {
        return Some(l + 1);
    }
    let v = ppr.find("w:pStyle")?.attr("w:val")?.to_lowercase();
    if v.starts_with("title") {
        return Some(1);
    }
    if v.starts_with("heading") || v.contains("заголов") {
        let d: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
        return Some(d.parse::<u8>().unwrap_or(1).clamp(1, 6));
    }
    None
}

fn style_from_rpr(rpr: &str, fl: Flavour) -> Style {
    let mut st = Style { raw: if rpr.is_empty() { None } else { Some(rpr.to_string()) }, ..Default::default() };
    let Ok(nodes) = dom::parse(rpr) else { return st };
    let Some(Node::Elem(e)) = nodes.into_iter().next() else { return st };
    match fl {
        Flavour::Word => {
            st.bold = e.child("w:b").map_or(false, |b| b.attr("w:val").map_or(true, |v| v != "0" && v != "false"));
            st.italic = e.child("w:i").map_or(false, |b| b.attr("w:val").map_or(true, |v| v != "0" && v != "false"));
            st.underline = e.child("w:u").map_or(false, |u| u.attr("w:val").map_or(true, |v| v != "none"));
            st.size_pt = e.child("w:sz").and_then(|s| s.attr("w:val")).and_then(|v| v.parse::<f32>().ok()).map(|v| v / 2.0);
            st.font_family = e.child("w:rFonts").and_then(|f| f.attr("w:ascii").or_else(|| f.attr("w:hAnsi")));
            st.color = e.child("w:color").and_then(|c| c.attr("w:val")).and_then(|v| hex_color(&v));
        }
        Flavour::Drawing => {
            st.bold = e.attr("b").as_deref() == Some("1");
            st.italic = e.attr("i").as_deref() == Some("1");
            st.underline = e.attr("u").map_or(false, |u| u != "none");
            st.size_pt = e.attr("sz").and_then(|v| v.parse::<f32>().ok()).map(|v| v / 100.0);
            st.font_family = e.find("a:latin").and_then(|f| f.attr("typeface"));
            st.color = e.find("a:srgbClr").and_then(|c| c.attr("val")).and_then(|v| hex_color(&v));
        }
    }
    st
}

fn hex_color(v: &str) -> Option<Color> {
    if v.len() != 6 {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&v[i..i + 2], 16).ok();
    Some(Color::Rgb(p(0)?, p(2)?, p(4)?))
}

/// Parts of a package to translate, in reading order.
fn parts_of(names: &[String], kind: DocKind) -> Vec<(String, PartKind)> {
    let num = |s: &str| -> u32 { s.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0) };
    let mut out = vec![];
    match kind {
        DocKind::Docx => {
            let mut push_matching = |prefix: &str, pk: PartKind| {
                let mut v: Vec<&String> = names.iter().filter(|n| n.starts_with(prefix) && n.ends_with(".xml") && !n[prefix.len()..].contains('/')).collect();
                v.sort_by_key(|n| num(n));
                out.extend(v.into_iter().map(|n| (n.clone(), pk)));
            };
            push_matching("word/document", PartKind::Story);
            push_matching("word/footnotes", PartKind::Footnotes);
            push_matching("word/endnotes", PartKind::Endnotes);
            push_matching("word/header", PartKind::Header);
            push_matching("word/footer", PartKind::Footer);
            push_matching("word/comments", PartKind::Comments);
            out.retain(|(n, _)| !n.contains("commentsExtended") && !n.contains("commentsIds") && !n.contains("commentsExtensible"));
        }
        DocKind::Pptx => {
            let mut slides: Vec<&String> = names.iter().filter(|n| n.starts_with("ppt/slides/slide") && n.ends_with(".xml")).collect();
            slides.sort_by_key(|n| num(n));
            out.extend(slides.into_iter().map(|n| (n.clone(), PartKind::Slide)));
            let mut notes: Vec<&String> = names.iter().filter(|n| n.starts_with("ppt/notesSlides/notesSlide") && n.ends_with(".xml")).collect();
            notes.sort_by_key(|n| num(n));
            out.extend(notes.into_iter().map(|n| (n.clone(), PartKind::Notes)));
        }
        DocKind::Pdf => {}
    }
    // Charts (titles, axis and series labels) and SmartArt (data model + drawing cache).
    let mut extra: Vec<&String> = names
        .iter()
        .filter(|n| n.ends_with(".xml") && (n.contains("/charts/chart") || n.contains("/diagrams/data") || n.contains("/diagrams/drawing")))
        .collect();
    extra.sort();
    out.extend(extra.into_iter().map(|n| (n.clone(), PartKind::Story)));
    out
}

/// Charts and SmartArt are DrawingML even inside DOCX.
fn flavour_for(part: &str, kind: DocKind) -> Flavour {
    if kind == DocKind::Pptx || part.contains("/charts/") || part.contains("/diagrams/") {
        Flavour::Drawing
    } else {
        Flavour::Word
    }
}

fn read_zip(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).context("not a ZIP/OOXML package")?;
    let mut out = vec![];
    for i in 0..z.len() {
        let mut f = z.by_index(i)?;
        let mut buf = vec![];
        f.read_to_end(&mut buf)?;
        out.push((f.name()?.to_string(), buf));
    }
    Ok(out)
}

/// Parse a DOCX or PPTX package into the IR.
pub fn parse(bytes: &[u8], src_name: &str, kind: DocKind) -> Result<Document> {
    let files = read_zip(bytes)?;
    let names: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
    let mut doc = Document::new(src_name, kind, bytes);
    let _ = Flavour::Word;
    for (name, pk) in parts_of(&names, kind) {
        let xml_bytes = &files.iter().find(|(n, _)| *n == name).unwrap().1;
        let xml = String::from_utf8_lossy(xml_bytes).to_string();
        let mut nodes = dom::parse(&xml).with_context(|| format!("parsing {name}"))?;
        let mut w = Walk {
            fl: flavour_for(&name, kind),
            alt_counter: 0,
            cv_counter: 0,
            in_str_cache: false,
            part_name: name.clone(),
            counter: 0,
            blocks: vec![],
            doc: &mut doc,
            replace: None,
            in_cell: 0,
            tables: 0,
            cell_stack: vec![],
            title_shape: false,
            shape_bbox: None,
        };
        walk_nodes(&mut nodes, &mut w);
        let mut blocks = w.blocks;
        let special = if name.contains("/charts/") {
            Some("chart label")
        } else if name.contains("/diagrams/") {
            Some("SmartArt")
        } else {
            None
        };
        for b in blocks.iter_mut() {
            if let Some(w) = special {
                b.kind = BlockKind::Shape;
                b.why.get_or_insert_with(|| w.into());
            }
            if pk == PartKind::Comments {
                b.translate = Translate::Ask;
                b.why = Some("comment".into());
            }
            if pk == PartKind::Header || pk == PartKind::Footer {
                b.kind = if pk == PartKind::Header { BlockKind::PageHeader } else { BlockKind::PageFooter };
            }
        }
        let (width, height, unit) = if kind == DocKind::Pptx { slide_size(&files) } else { (None, None, String::new()) };
        doc.parts.push(Part { name, kind: pk, width, height, unit, blocks, graphics: vec![] });
    }
    doc.meta.insert("generator".into(), format!("td.cat {}", env!("CARGO_PKG_VERSION")));
    Ok(doc)
}

fn slide_size(files: &[(String, Vec<u8>)]) -> (Option<f32>, Option<f32>, String) {
    let Some((_, b)) = files.iter().find(|(n, _)| n == "ppt/presentation.xml") else { return (None, None, "emu".into()) };
    let xml = String::from_utf8_lossy(b);
    let Some(i) = xml.find("<p:sldSz") else { return (None, None, "emu".into()) };
    let tag = &xml[i..i + xml[i..].find('>').unwrap_or(0) + 1];
    let cx = dom::attr_of(tag, "cx").and_then(|v| v.parse().ok());
    let cy = dom::attr_of(tag, "cy").and_then(|v| v.parse().ok());
    (cx, cy, "emu".into())
}

/// Write the translated package: only translated paragraphs are rebuilt, all other bytes of
/// all parts are copied unchanged. The document language is switched to the target language.
pub fn write(original: &[u8], doc: &Document) -> Result<Vec<u8>> {
    let files = read_zip(original)?;
    let fl = if doc.kind == DocKind::Pptx { Flavour::Drawing } else { Flavour::Word };
    let rtl = matches!(doc.tgt_lang.split(['-', '_']).next().unwrap_or(""), "ar" | "he" | "fa" | "ur" | "yi" | "ps");
    let mut replaced: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for part in &doc.parts {
        let mut map: BTreeMap<String, (String, Vec<TagDef>, String)> = BTreeMap::new();
        for b in &part.blocks {
            if b.translate != Translate::Yes || !b.segments.iter().any(|s| s.target.is_some()) {
                continue;
            }
            let base = b.style.as_deref().and_then(|id| doc.style(id)).and_then(|s| s.raw.clone()).unwrap_or_default();
            let mut target = b.target();
            if doc.quote_policy.name != "preserve" {
                let q = &doc.quote_policy;
                target = seg::apply_quotes(&target, q.open, q.close, q.inner_open, q.inner_close, q.apostrophe);
            }
            map.insert(b.locator.clone(), (target, b.tags.clone(), base));
        }
        if map.is_empty() {
            continue;
        }
        let Some((_, bytes)) = files.iter().find(|(n, _)| *n == part.name) else { continue };
        let xml = String::from_utf8_lossy(bytes).to_string();
        let mut nodes = dom::parse(&xml)?;
        let mut scratch = Document::new("", doc.kind, b"");
        let mut w = Walk {
            fl: flavour_for(&part.name, doc.kind),
            alt_counter: 0,
            cv_counter: 0,
            in_str_cache: false,
            part_name: part.name.clone(),
            counter: 0,
            blocks: vec![],
            doc: &mut scratch,
            replace: Some(&map),
            in_cell: 0,
            tables: 0,
            cell_stack: vec![],
            title_shape: false,
            shape_bbox: None,
        };
        walk_nodes(&mut nodes, &mut w);
        let mut out = dom::serialize(&nodes);
        if flavour_for(&part.name, doc.kind) == Flavour::Word {
            out = retag_word_lang(&out, &doc.tgt_lang);
            if rtl {
                // right-to-left target: paragraph direction and complex-script runs
                out = out.replace("<w:pPr>", "<w:pPr><w:bidi/>").replace("<w:rPr>", "<w:rPr><w:rtl/>");
            }
        } else if rtl {
            out = out.replace("<a:pPr>", "<a:pPr rtl=\"1\">").replace("<a:pPr ", "<a:pPr rtl=\"1\" ").replace("rtl=\"1\" rtl=\"1\"", "rtl=\"1\"");
        }
        replaced.insert(part.name.clone(), out.into_bytes());
    }
    // Language of the document defaults (spell-checking in Word).
    if fl == Flavour::Word {
        if let Some((n, b)) = files.iter().find(|(n, _)| n == "word/styles.xml") {
            let s = String::from_utf8_lossy(b).to_string();
            replaced.insert(n.clone(), retag_word_lang(&s, &doc.tgt_lang).into_bytes());
        }
    }
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in &files {
        zw.start_file(name.as_str(), opts)?;
        zw.write_all(replaced.get(name).unwrap_or(bytes))?;
    }
    Ok(zw.finish()?.into_inner())
}

/// Switch `w:lang w:val="en-US"` to the target language (keeps eastAsia/bidi values).
fn retag_word_lang(xml: &str, tgt: &str) -> String {
    let tag = match tgt {
        "uk" => "uk-UA",
        "en" => "en-GB",
        "de" => "de-DE",
        "pl" => "pl-PL",
        "fr" => "fr-FR",
        other => other,
    };
    let re = regex::Regex::new(r#"(<w:lang\b[^>]*?\bw:val=")[^"]*(")"#).unwrap();
    re.replace_all(xml, format!("${{1}}{tag}${{2}}").as_str()).to_string()
}

/// Bilingual DOCX table (source | target | status) for review outside td.cat.
pub fn bilingual_docx(doc: &Document) -> Result<Vec<u8>> {
    let mut rows = String::new();
    let cell = |t: &str, w: u32| {
        format!("<w:tc><w:tcPr><w:tcW w:w=\"{w}\" w:type=\"dxa\"/></w:tcPr><w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:tc>", seg::escape(t))
    };
    rows.push_str(&format!("<w:tr>{}{}{}{}</w:tr>", cell("ID", 1200), cell(&doc.src_lang, 4000), cell(&doc.tgt_lang, 4000), cell("Status", 1200)));
    for s in doc.segments() {
        rows.push_str(&format!(
            "<w:tr>{}{}{}{}</w:tr>",
            cell(&s.id, 1200),
            cell(&seg::to_display(&s.source), 4000),
            cell(&s.target.as_deref().map(seg::to_display).unwrap_or_default(), 4000),
            cell(s.status.as_str(), 1200)
        ));
    }
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{}</w:t></w:r></w:p><w:tbl><w:tblPr><w:tblStyle w:val="TableGrid"/><w:tblW w:w="0" w:type="auto"/><w:tblBorders><w:top w:val="single" w:sz="4"/><w:left w:val="single" w:sz="4"/><w:bottom w:val="single" w:sz="4"/><w:right w:val="single" w:sz="4"/><w:insideH w:val="single" w:sz="4"/><w:insideV w:val="single" w:sz="4"/></w:tblBorders></w:tblPr>{rows}</w:tbl><w:sectPr><w:pgSz w:w="16838" w:h="11906" w:orient="landscape"/><w:pgMar w:top="720" w:right="720" w:bottom="720" w:left="720"/></w:sectPr></w:body></w:document>"#,
        seg::escape(&format!("td.cat bilingual review — {}", doc.src))
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (n, c) in [("[Content_Types].xml", content_types), ("_rels/.rels", rels), ("word/document.xml", document.as_str())] {
        zw.start_file(n, opts)?;
        zw.write_all(c.as_bytes())?;
    }
    Ok(zw.finish()?.into_inner())
}

#[cfg(test)]
mod tests;
