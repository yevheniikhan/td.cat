//! # tdcat-cat
//!
//! Exchange with CAT tools.
//!
//! | Format     | Export | Import | Notes                                                          |
//! |------------|--------|--------|----------------------------------------------------------------|
//! | XLIFF 2.0  | yes    | yes    | `<pc>`/`<ph>` for our `<g>`/`<x>`, `state` from segment status |
//! | SDLXLIFF   | yes    | yes    | Trados Studio; `sdl:seg conf/origin/percent/locked`, tag-defs  |
//! | TMX 1.4b   | yes    | yes    | TM exchange with Trados (.sdltm via TMX), memoQ, OmegaT         |
//!
//! SDLXLIFF has no public schema from RWS: the writer follows real files and third-party
//! parsers and must be validated by opening the file in Trados (see docs/cat-formats.md).

use anyhow::{anyhow, Context, Result};
use std::collections::BTreeMap;
use tdcat_ir::*;
use tdcat_ooxml::dom::{self, Elem, Node};
use tdcat_segment as seg;

fn esc_attr(s: &str) -> String {
    seg::escape(s).replace('"', "&quot;")
}

fn bcp47(lang: &str) -> String {
    match lang {
        "uk" => "uk-UA".into(),
        "en" => "en-US".into(),
        "de" => "de-DE".into(),
        "pl" => "pl-PL".into(),
        "fr" => "fr-FR".into(),
        other => other.into(),
    }
}

// ----------------------------------------------------------------------------------------
// XLIFF 2.0
// ----------------------------------------------------------------------------------------

/// Our markup → XLIFF 2.0 inline (`<pc>`, `<ph>`).
pub fn to_xliff2_inline(markup: &str) -> String {
    let mut s = String::new();
    for it in seg::parse(markup) {
        match it {
            seg::Inline::Text(t) => s.push_str(&seg::escape(&t)),
            seg::Inline::Open(id) => s.push_str(&format!("<pc id=\"{id}\">")),
            seg::Inline::Close(_) => s.push_str("</pc>"),
            seg::Inline::Empty(id) => s.push_str(&format!("<ph id=\"{id}\"/>")),
        }
    }
    s
}

/// Convert inline XML of a CAT file back into our markup. Handles XLIFF 2.0 (`pc`, `ph`,
/// `sc/ec`), XLIFF 1.2/SDLXLIFF (`g`, `x`, `bpt/ept`, `ph`, `mrk`).
fn inline_from_nodes(nodes: &[Node], idmap: &dyn Fn(&str) -> String, out: &mut String) {
    for n in nodes {
        match n {
            Node::Text(t) => out.push_str(&seg::escape(&seg::unescape(t))),
            Node::Other(o) if o.starts_with("<![CDATA[") => out.push_str(&seg::escape(&o[9..o.len() - 3])),
            Node::Other(_) => {}
            Node::Elem(e) => {
                let id = e.attr("id").unwrap_or_default();
                match e.local() {
                    "pc" | "g" => {
                        out.push_str(&format!("<g id=\"{}\">", idmap(&id)));
                        inline_from_nodes(&e.children, idmap, out);
                        out.push_str("</g>");
                    }
                    "ph" | "x" | "it" => out.push_str(&format!("<x id=\"{}\"/>", idmap(&id))),
                    "mrk" | "sm" | "em" => inline_from_nodes(&e.children, idmap, out),
                    _ => inline_from_nodes(&e.children, idmap, out),
                }
            }
        }
    }
}

/// Export translatable segments as XLIFF 2.0 (one `<unit>` per block).
pub fn export_xliff2(doc: &Document) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str(&format!(
        "<xliff xmlns=\"urn:oasis:names:tc:xliff:document:2.0\" version=\"2.0\" srcLang=\"{}\" trgLang=\"{}\">\n",
        bcp47(&doc.src_lang),
        bcp47(&doc.tgt_lang)
    ));
    s.push_str(&format!(" <file id=\"f1\" original=\"{}\">\n", esc_attr(&doc.src)));
    s.push_str(&format!("  <notes><note category=\"td.cat\">ir-commit {}</note></notes>\n", doc.commit_id()));
    for p in &doc.parts {
        for b in p.blocks.iter().filter(|b| b.translate == Translate::Yes) {
            s.push_str(&format!("  <unit id=\"{}\" name=\"{}#{}\">\n", b.id, esc_attr(&p.name), esc_attr(&b.locator)));
            for sg in &b.segments {
                let state = if sg.locked { "final" } else { sg.status.xliff2_state() };
                s.push_str(&format!("   <segment id=\"{}\" state=\"{}\">\n", sg.id, state));
                s.push_str(&format!("    <source>{}</source>\n", to_xliff2_inline(&sg.source)));
                let tgt = if sg.locked { Some(sg.source.as_str()) } else { sg.target.as_deref() };
                if let Some(t) = tgt {
                    s.push_str(&format!("    <target>{}</target>\n", to_xliff2_inline(t)));
                }
                s.push_str("   </segment>\n");
            }
            s.push_str("  </unit>\n");
        }
    }
    s.push_str(" </file>\n</xliff>\n");
    s
}

fn walk_elems<'a>(nodes: &'a [Node], name: &str, out: &mut Vec<&'a Elem>) {
    for n in nodes {
        if let Node::Elem(e) = n {
            if e.local() == name {
                out.push(e);
            }
            walk_elems(&e.children, name, out);
        }
    }
}

/// Result of importing a bilingual file.
#[derive(Debug, Default, Clone)]
pub struct ImportReport {
    pub updated: usize,
    pub unknown_ids: Vec<String>,
    pub tag_errors: Vec<String>,
}

/// Import targets and states from XLIFF 2.0.
pub fn import_xliff2(doc: &mut Document, xml: &str) -> Result<ImportReport> {
    let nodes = dom::parse(xml).context("parsing XLIFF")?;
    let mut segs = vec![];
    walk_elems(&nodes, "segment", &mut segs);
    let mut rep = ImportReport::default();
    for e in segs {
        let id = e.attr("id").unwrap_or_default();
        let Some(t) = e.elems().find(|c| c.local() == "target") else { continue };
        let mut markup = String::new();
        inline_from_nodes(&t.children, &|i: &str| i.to_string(), &mut markup);
        let state = e.attr("state").unwrap_or_default();
        apply_target(doc, &id, markup, SegStatus::parse(&state), &mut rep);
    }
    Ok(rep)
}

/// XLIFF 1.2 (memoQ, Phrase, Wordfast, OmegaT; one `<trans-unit>` per segment, inline `<g>`/`<x>`).
pub fn export_xliff12(doc: &Document) -> String {
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xliff version=\"1.2\" xmlns=\"urn:oasis:names:tc:xliff:document:1.2\">\n<file original=\"{}\" source-language=\"{}\" target-language=\"{}\" datatype=\"plaintext\" tool-id=\"td.cat\">\n<header><tool tool-id=\"td.cat\" tool-name=\"td.cat\"/></header>\n<body>\n",
        esc_attr(&doc.src),
        bcp47(&doc.src_lang),
        bcp47(&doc.tgt_lang)
    );
    for part in &doc.parts {
        s.push_str(&format!("<group id=\"{}\" resname=\"{}\">\n", esc_attr(&part.name), esc_attr(&part.name)));
        for b in part.blocks.iter().filter(|b| b.translate == Translate::Yes) {
            for sg in b.segments.iter().filter(|s| !s.locked) {
                let state = match sg.status {
                    SegStatus::NotTranslated => "new",
                    SegStatus::Translated => "translated",
                    SegStatus::Reviewed => "signed-off",
                    SegStatus::Approved => "final",
                    SegStatus::Rejected => "needs-translation",
                };
                let tgt = sg.target.as_deref().map(|t| format!("\n  <target state=\"{state}\">{t}</target>")).unwrap_or_default();
                s.push_str(&format!(
                    "<trans-unit id=\"{}\" resname=\"{}\"><source>{}</source>{tgt}\n  <note from=\"td.cat\">{:?}{}</note></trans-unit>\n",
                    esc_attr(&sg.id),
                    esc_attr(&b.id),
                    sg.source,
                    b.kind,
                    b.why.as_ref().map(|w| format!(": {}", seg::escape(w))).unwrap_or_default()
                ));
            }
        }
        s.push_str("</group>\n");
    }
    s.push_str("</body>\n</file>\n</xliff>\n");
    s
}

/// Import XLIFF 1.2 / memoQ MQXLIFF targets (`mq:status` or `state` decides the status).
pub fn import_xliff12(doc: &mut Document, xml: &str) -> Result<ImportReport> {
    let nodes = dom::parse(xml).context("parsing XLIFF 1.2")?;
    let mut units = vec![];
    walk_elems(&nodes, "trans-unit", &mut units);
    let mut rep = ImportReport::default();
    for u in units {
        let id = u.attr("id").unwrap_or_default();
        let Some(t) = u.elems().find(|c| c.local() == "target") else { continue };
        let mut markup = String::new();
        // memoQ wraps segments in <mrk mtype="seg">; inline_from_nodes descends into mrk
        inline_from_nodes(&t.children, &|i: &str| i.to_string(), &mut markup);
        let mq = u.attr("mq:status").unwrap_or_default();
        let st = match mq.as_str() {
            "ManuallyConfirmed" | "Confirmed" => Some(SegStatus::Translated),
            "Reviewer1Confirmed" => Some(SegStatus::Reviewed),
            "Reviewer2Confirmed" | "Proofread" => Some(SegStatus::Approved),
            "Rejected" => Some(SegStatus::Rejected),
            "PartiallyEdited" | "Edited" | "Pretranslated" => Some(SegStatus::Translated),
            _ => match t.attr("state").unwrap_or_default().as_str() {
                "final" => Some(SegStatus::Approved),
                "signed-off" => Some(SegStatus::Reviewed),
                "translated" => Some(SegStatus::Translated),
                "needs-review-translation" | "needs-adaptation" | "needs-l10n" => Some(SegStatus::Translated),
                _ => None,
            },
        };
        apply_target(doc, &id, markup, st, &mut rep);
    }
    Ok(rep)
}

/// TBX (TBX-Basic / MultiTerm / memoQ export) → `(source term, target term)` pairs.
pub fn import_tbx(xml: &str, src_lang: &str, tgt_lang: &str) -> Result<Vec<(String, String)>> {
    let nodes = dom::parse(xml).context("parsing TBX")?;
    let mut entries = vec![];
    walk_elems(&nodes, "termEntry", &mut entries);
    if entries.is_empty() {
        walk_elems(&nodes, "conceptEntry", &mut entries); // TBX v3
    }
    let pref = |l: &str| l.split(['-', '_']).next().unwrap_or("").to_lowercase();
    let mut out = vec![];
    for e in entries {
        let mut langs = vec![];
        walk_elems(&e.children, "langSet", &mut langs);
        walk_elems(&e.children, "langSec", &mut langs);
        let mut terms: Vec<(String, String)> = vec![];
        for l in langs {
            let lang = l.attr("xml:lang").or_else(|| l.attr("lang")).unwrap_or_default();
            let mut ts = vec![];
            walk_elems(&l.children, "term", &mut ts);
            if let Some(t) = ts.first() {
                let mut text = String::new();
                inline_from_nodes(&t.children, &|i: &str| i.to_string(), &mut text);
                terms.push((pref(&lang), seg::unescape(&seg::plain_text(&text)).trim().to_string()));
            }
        }
        let src = terms.iter().find(|(l, _)| *l == pref(src_lang)).map(|t| t.1.clone());
        let tgt = terms.iter().find(|(l, _)| *l == pref(tgt_lang)).map(|t| t.1.clone());
        if let (Some(s), Some(t)) = (src, tgt) {
            if !s.is_empty() && !t.is_empty() {
                out.push((s, t));
            }
        }
    }
    Ok(out)
}

fn apply_target(doc: &mut Document, id: &str, markup: String, status: Option<SegStatus>, rep: &mut ImportReport) {
    let Some(s) = doc.segment_mut(id) else {
        rep.unknown_ids.push(id.to_string());
        return;
    };
    if s.locked {
        return;
    }
    let chk = seg::check_tags(&s.source, &markup);
    if !chk.is_ok() {
        rep.tag_errors.push(format!("{id}: missing {:?} extra {:?}", chk.missing, chk.extra));
    }
    if markup.trim().is_empty() {
        return;
    }
    s.target = Some(markup);
    s.origin = Origin::Cat;
    s.status = match status {
        Some(SegStatus::NotTranslated) | None => SegStatus::Translated,
        Some(x) => x,
    };
    rep.updated += 1;
}

// ----------------------------------------------------------------------------------------
// SDLXLIFF (Trados Studio)
// ----------------------------------------------------------------------------------------

/// Global tag IDs for SDLXLIFF (tag ids must be unique per file): `{block ord}_{tag}`.
fn sdl_tag_id(block_index: usize, id: &str) -> String {
    format!("t{block_index}_{id}")
}

fn to_sdl_inline(markup: &str, bi: usize) -> String {
    let mut s = String::new();
    for it in seg::parse(markup) {
        match it {
            seg::Inline::Text(t) => s.push_str(&seg::escape(&t)),
            seg::Inline::Open(id) => s.push_str(&format!("<g id=\"{}\">", sdl_tag_id(bi, &id))),
            seg::Inline::Close(_) => s.push_str("</g>"),
            seg::Inline::Empty(id) => s.push_str(&format!("<x id=\"{}\"/>", sdl_tag_id(bi, &id))),
        }
    }
    s
}

/// Export SDLXLIFF for Trados Studio. TM matches already applied by td.cat are passed as
/// `conf`/`origin`/`percent`; 100 % and context matches can be locked.
pub fn export_sdlxliff(doc: &Document, lock_100: bool) -> String {
    let mut tagdefs = String::new();
    let mut body = String::new();
    let mut bi = 0usize;
    for p in &doc.parts {
        for b in p.blocks.iter().filter(|b| b.translate == Translate::Yes) {
            for t in &b.tags {
                let gid = sdl_tag_id(bi, &t.id);
                let name = esc_attr(&t.label);
                match t.kind {
                    TagKind::G => tagdefs.push_str(&format!(
                        "<tag id=\"{gid}\"><bpt name=\"{name}\" word-end=\"false\">&lt;{name}&gt;</bpt><ept name=\"{name}\" word-end=\"false\">&lt;/{name}&gt;</ept><fmt id=\"{gid}\"/></tag>"
                    )),
                    TagKind::X => tagdefs.push_str(&format!("<tag id=\"{gid}\"><ph name=\"{name}\" word-end=\"false\">&lt;{name}/&gt;</ph></tag>")),
                }
            }
            let src_all: Vec<String> = b.segments.iter().map(|s| to_sdl_inline(&s.source, bi)).collect();
            let seg_src: String = b
                .segments
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    format!("<mrk mtype=\"seg\" mid=\"{}\">{}</mrk>{}", s.id, to_sdl_inline(&s.source, bi), if i + 1 < b.segments.len() { " " } else { "" })
                })
                .collect();
            let tgt: String = b
                .segments
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let t = if s.locked { Some(s.source.as_str()) } else { s.target.as_deref() };
                    format!(
                        "<mrk mtype=\"seg\" mid=\"{}\">{}</mrk>{}",
                        s.id,
                        t.map(|t| to_sdl_inline(t, bi)).unwrap_or_default(),
                        if i + 1 < b.segments.len() { " " } else { "" }
                    )
                })
                .collect();
            let defs: String = b
                .segments
                .iter()
                .map(|s| {
                    let mut a = String::new();
                    if s.target.is_some() || s.locked {
                        a.push_str(&format!(" conf=\"{}\"", if s.locked { "ApprovedSignOff" } else { s.status.sdl_conf() }));
                    }
                    let origin = match s.origin {
                        Origin::Tm => Some("tm"),
                        Origin::Mt => Some("mt"),
                        Origin::Human | Origin::Cat => Some("interactive"),
                        Origin::DocumentMatch => Some("document-match"),
                        Origin::None => None,
                    };
                    if let Some(o) = origin {
                        a.push_str(&format!(" origin=\"{o}\""));
                        if let Some(p) = &s.provider {
                            a.push_str(&format!(" origin-system=\"{}\"", esc_attr(p)));
                        }
                    }
                    if let Some(pc) = s.match_score {
                        a.push_str(&format!(" percent=\"{}\"", pc.min(100)));
                        if pc > 100 {
                            a.push_str(" text-match=\"SourceAndTarget\"");
                        }
                    }
                    let lock = s.locked || (lock_100 && s.match_score.map_or(false, |m| m >= 100));
                    if lock {
                        a.push_str(" locked=\"true\"");
                    }
                    format!("<sdl:seg id=\"{}\"{a}/>", s.id)
                })
                .collect();
            body.push_str(&format!(
                "<trans-unit id=\"{}\"><source>{}</source><seg-source>{}</seg-source><target>{}</target><sdl:seg-defs>{}</sdl:seg-defs></trans-unit>\n",
                b.id,
                src_all.join(" "),
                seg_src,
                tgt,
                defs
            ));
            bi += 1;
        }
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<xliff xmlns:sdl=\"http://sdl.com/FileTypes/SdlXliff/1.0\" xmlns=\"urn:oasis:names:tc:xliff:document:1.2\" version=\"1.2\" sdl:version=\"1.0\">\n<file original=\"{}\" datatype=\"x-sdlfilterframework2\" source-language=\"{}\" target-language=\"{}\">\n<header><file-info xmlns=\"http://sdl.com/FileTypes/SdlXliff/1.0\"><value key=\"SDL:FileId\">{}</value><value key=\"SDL:CreationDate\">{}</value><value key=\"SDL:OriginalFilePath\">{}</value><value key=\"tdcat:ir-commit\">{}</value></file-info><sniff-info xmlns=\"http://sdl.com/FileTypes/SdlXliff/1.0\"><detected-source-lang detection-level=\"Guess\" lang=\"{}\"/></sniff-info><tag-defs xmlns=\"http://sdl.com/FileTypes/SdlXliff/1.0\">{}</tag-defs></header>\n<body>\n{}</body>\n</file>\n</xliff>\n",
        esc_attr(&doc.src),
        bcp47(&doc.src_lang),
        bcp47(&doc.tgt_lang),
        &doc.sha256[..32.min(doc.sha256.len())],
        chrono::Local::now().format("%m/%d/%Y %H:%M:%S"),
        esc_attr(&doc.src),
        doc.commit_id(),
        bcp47(&doc.src_lang),
        tagdefs,
        body
    )
}

/// Import targets and `conf` states from an SDLXLIFF returned by Trados.
pub fn import_sdlxliff(doc: &mut Document, xml: &str) -> Result<ImportReport> {
    let nodes = dom::parse(xml).context("parsing SDLXLIFF")?;
    // conf values by segment id
    let mut confs: BTreeMap<String, String> = BTreeMap::new();
    let mut segdefs = vec![];
    walk_elems(&nodes, "seg", &mut segdefs);
    for s in segdefs {
        if let (Some(id), Some(conf)) = (s.attr("id"), s.attr("conf")) {
            confs.insert(id, conf);
        }
    }
    let mut targets = vec![];
    walk_elems(&nodes, "target", &mut targets);
    let mut rep = ImportReport::default();
    let unmap = |i: &str| -> String { i.rsplit('_').next().unwrap_or(i).to_string() };
    for t in targets {
        let mut mrks = vec![];
        walk_elems(&t.children, "mrk", &mut mrks);
        for m in mrks {
            if m.attr("mtype").as_deref() != Some("seg") {
                continue;
            }
            let id = m.attr("mid").unwrap_or_default();
            let mut markup = String::new();
            inline_from_nodes(&m.children, &unmap, &mut markup);
            let st = confs.get(&id).and_then(|c| SegStatus::parse(c));
            apply_target(doc, &id, markup, st, &mut rep);
        }
    }
    Ok(rep)
}

// ----------------------------------------------------------------------------------------
// TMX 1.4b
// ----------------------------------------------------------------------------------------

/// A translation unit for TMX exchange.
#[derive(Clone, Debug, PartialEq)]
pub struct TmxUnit {
    pub src: String,
    pub tgt: String,
    pub src_lang: String,
    pub tgt_lang: String,
    pub created: Option<String>,
    pub note: Option<String>,
}

fn tmx_inline(markup: &str) -> String {
    // TMX: paired tags as <bpt>/<ept> with i, standalone as <ph>.
    let mut s = String::new();
    for it in seg::parse(markup) {
        match it {
            seg::Inline::Text(t) => s.push_str(&seg::escape(&t)),
            seg::Inline::Open(id) => s.push_str(&format!("<bpt i=\"{id}\">&lt;g{id}&gt;</bpt>")),
            seg::Inline::Close(id) => s.push_str(&format!("<ept i=\"{id}\">&lt;/g{id}&gt;</ept>")),
            seg::Inline::Empty(id) => s.push_str(&format!("<ph x=\"{id}\">&lt;x{id}/&gt;</ph>")),
        }
    }
    s
}

pub fn export_tmx(units: &[TmxUnit], src_lang: &str) -> String {
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<tmx version=\"1.4\">\n <header creationtool=\"td.cat\" creationtoolversion=\"{}\" segtype=\"sentence\" o-tmf=\"td.cat\" adminlang=\"en-US\" srclang=\"{}\" datatype=\"xml\"/>\n <body>\n",
        env!("CARGO_PKG_VERSION"),
        bcp47(src_lang)
    );
    for u in units {
        let date = u
            .created
            .as_deref()
            .map(|d| format!(" creationdate=\"{}\"", d.replace(['-', ':'], "").replace(' ', "T") + if d.ends_with('Z') { "" } else { "Z" }))
            .unwrap_or_default();
        s.push_str(&format!("  <tu{date}>"));
        if let Some(n) = &u.note {
            s.push_str(&format!("<note>{}</note>", seg::escape(n)));
        }
        s.push_str(&format!(
            "<tuv xml:lang=\"{}\"><seg>{}</seg></tuv><tuv xml:lang=\"{}\"><seg>{}</seg></tuv></tu>\n",
            bcp47(&u.src_lang),
            tmx_inline(&u.src),
            bcp47(&u.tgt_lang),
            tmx_inline(&u.tgt)
        ));
    }
    s.push_str(" </body>\n</tmx>\n");
    s
}

fn tmx_seg_to_markup(e: &Elem) -> String {
    let mut s = String::new();
    for n in &e.children {
        match n {
            Node::Text(t) => s.push_str(&seg::escape(&seg::unescape(t))),
            Node::Elem(c) => match c.local() {
                "bpt" => s.push_str(&format!("<g id=\"{}\">", c.attr("i").unwrap_or_default())),
                "ept" => s.push_str("</g>"),
                "ph" | "it" | "hi" => s.push_str(&format!("<x id=\"{}\"/>", c.attr("x").or_else(|| c.attr("i")).unwrap_or_else(|| "1".into()))),
                _ => s.push_str(&seg::escape(&seg::unescape(&c.inner_raw()))),
            },
            Node::Other(_) => {}
        }
    }
    s
}

/// Parse a TMX file. Language codes are matched by primary subtag (`en-US` ≈ `en`).
pub fn import_tmx(xml: &str, src_lang: &str, tgt_lang: &str) -> Result<Vec<TmxUnit>> {
    let nodes = dom::parse(xml.trim_start_matches('\u{feff}')).context("parsing TMX")?;
    let mut tus = vec![];
    walk_elems(&nodes, "tu", &mut tus);
    let prim = |l: &str| l.split(['-', '_']).next().unwrap_or("").to_lowercase();
    let (ps, pt) = (prim(src_lang), prim(tgt_lang));
    let mut out = vec![];
    for tu in tus {
        let mut src = None;
        let mut tgt = None;
        for tuv in tu.elems().filter(|e| e.local() == "tuv") {
            let lang = tuv.attr("xml:lang").or_else(|| tuv.attr("lang")).unwrap_or_default();
            let Some(sg) = tuv.elems().find(|e| e.local() == "seg") else { continue };
            let m = tmx_seg_to_markup(sg);
            if prim(&lang) == ps {
                src = Some(m);
            } else if prim(&lang) == pt {
                tgt = Some(m);
            }
        }
        if let (Some(s), Some(t)) = (src, tgt) {
            out.push(TmxUnit { src: s, tgt: t, src_lang: ps.clone(), tgt_lang: pt.clone(), created: tu.attr("creationdate"), note: None });
        }
    }
    if out.is_empty() {
        return Err(anyhow!("no {src_lang}→{tgt_lang} units found in TMX"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        let mut d = Document::new("r.docx", DocKind::Docx, b"x");
        let mut s1 = Segment::new("a", "We computed <g id=\"1\">NDVI</g>.<x id=\"2\"/>".into());
        s1.target = Some("Ми обчислили <g id=\"1\">NDVI</g>.<x id=\"2\"/>".into());
        s1.status = SegStatus::Translated;
        s1.origin = Origin::Tm;
        s1.match_score = Some(101);
        let s2 = Segment::new("b", "Pine &amp; oak.".into());
        d.parts.push(Part {
            name: "word/document.xml".into(),
            kind: PartKind::Story,
            width: None,
            height: None,
            unit: String::new(),
            graphics: vec![],
            blocks: vec![Block {
                id: "b1".into(),
                kind: BlockKind::Paragraph,
                ord: 0,
                bbox: None,
                z: 0,
                translate: Translate::Yes,
                why: None,
                lock_hash: None,
                style: None,
                tags: vec![
                    TagDef { id: "1".into(), kind: TagKind::G, label: "b".into(), style: None, raw_open: None, raw_close: None },
                    TagDef { id: "2".into(), kind: TagKind::X, label: "tab".into(), style: None, raw_open: None, raw_close: None },
                ],
                segments: vec![s1, s2],
                lines: vec![],
                locator: "p:0".into(),
                joiner: " ".into(),
                cell: None,
                level: None,
            }],
        });
        d
    }

    #[test]
    fn xliff2_roundtrip() {
        let d = doc();
        let x = export_xliff2(&d);
        assert!(x.contains("<source>We computed <pc id=\"1\">NDVI</pc>.<ph id=\"2\"/></source>"));
        assert!(x.contains("<source>Pine &amp;amp; oak.</source>") == false);
        assert!(x.contains("<source>Pine &amp; oak.</source>"), "{x}");
        let id2 = d.parts[0].blocks[0].segments[1].id.clone();
        let x2 = x.replace(
            &format!("<segment id=\"{id2}\" state=\"initial\">\n    <source>Pine &amp; oak.</source>\n"),
            &format!("<segment id=\"{id2}\" state=\"reviewed\">\n    <source>Pine &amp; oak.</source>\n    <target>Сосна &amp; дуб.</target>\n"),
        );
        let mut d2 = doc();
        let r = import_xliff2(&mut d2, &x2).unwrap();
        assert_eq!(r.updated, 2);
        let s = &d2.parts[0].blocks[0].segments[1];
        assert_eq!(s.target.as_deref(), Some("Сосна &amp; дуб."));
        assert_eq!(s.status, SegStatus::Reviewed);
    }

    #[test]
    fn sdlxliff_roundtrip() {
        let d = doc();
        let x = export_sdlxliff(&d, true);
        assert!(x.contains("conf=\"Translated\" origin=\"tm\" percent=\"100\" text-match=\"SourceAndTarget\" locked=\"true\""), "{x}");
        assert!(x.contains("<g id=\"t0_1\">NDVI</g>"));
        assert!(dom::parse(&x).is_ok());
        let mut d2 = doc();
        d2.parts[0].blocks[0].segments[0].target = None;
        let r = import_sdlxliff(&mut d2, &x).unwrap();
        assert_eq!(r.updated, 1, "{r:?}");
        assert_eq!(d2.parts[0].blocks[0].segments[0].target.as_deref(), Some("Ми обчислили <g id=\"1\">NDVI</g>.<x id=\"2\"/>"));
    }

    #[test]
    fn tmx_roundtrip() {
        let u = vec![TmxUnit {
            src: "We computed <g id=\"1\">NDVI</g>.".into(),
            tgt: "Ми обчислили <g id=\"1\">NDVI</g>.".into(),
            src_lang: "en".into(),
            tgt_lang: "uk".into(),
            created: Some("2026-12-10 10:00:00".into()),
            note: None,
        }];
        let x = export_tmx(&u, "en");
        let back = import_tmx(&x, "en-GB", "uk").unwrap();
        assert_eq!(back[0].src, u[0].src);
        assert_eq!(back[0].tgt, u[0].tgt);
    }
}
