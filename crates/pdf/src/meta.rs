//! Document-level PDF text that is not on the page canvas (concept, layer 13 "metadata"):
//! the document title, bookmark (outline) titles and annotation contents (comments, sticky
//! notes, link tooltips). Extracted into a `Meta` part of the IR and written back with
//! lopdf after the overlay, together with `/Lang` and the producer.

use anyhow::Result;
use lopdf::{Dictionary, Document as Lo, Object, ObjectId, StringFormat};
use std::collections::HashSet;

/// What the post-processor learned about the file.
#[derive(Clone, Debug, Default)]
pub struct MetaInfo {
    /// `(locator, text)`: `title`, `outline:<n>`, `annot:<page>:<k>`.
    pub texts: Vec<(String, String)>,
    /// The file carries a filled signature field: any change invalidates it.
    pub signed: bool,
    /// Tagged PDF (structure tree present).
    pub tagged: bool,
    pub lang: Option<String>,
}

/// PDF text string → Rust string (UTF-16BE with BOM, UTF-8 with BOM, else PDFDocEncoding≈Latin-1).
pub fn decode_text(b: &[u8]) -> String {
    if b.starts_with(&[0xFE, 0xFF]) {
        let u: Vec<u16> = b[2..].chunks(2).filter(|c| c.len() == 2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&b[3..]).into_owned();
    }
    b.iter().map(|&c| c as char).collect()
}

/// Rust string → PDF text string (UTF-16BE with BOM, always safe for Cyrillic).
pub fn encode_text(s: &str) -> Object {
    let mut v = vec![0xFE, 0xFF];
    for u in s.encode_utf16() {
        v.extend_from_slice(&u.to_be_bytes());
    }
    Object::String(v, StringFormat::Hexadecimal)
}

fn text_of(doc: &Lo, o: &Object) -> Option<String> {
    let (_, o) = doc.dereference(o).ok()?;
    match o {
        Object::String(b, _) => Some(decode_text(b)),
        _ => None,
    }
}

fn dict_of<'a>(doc: &'a Lo, o: &'a Object) -> Option<(Option<ObjectId>, &'a Dictionary)> {
    let (id, o) = doc.dereference(o).ok()?;
    o.as_dict().ok().map(|d| (id, d))
}

/// Outline items in depth-first order (object ids).
fn outline_items(doc: &Lo) -> Vec<ObjectId> {
    let mut out = vec![];
    let Ok(cat) = doc.catalog() else { return out };
    let Some((_, root)) = cat.get(b"Outlines").ok().and_then(|o| dict_of(doc, o)) else { return out };
    let mut stack: Vec<ObjectId> = root.get(b"First").ok().and_then(|o| o.as_reference().ok()).into_iter().collect();
    let mut seen = HashSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) || out.len() > 10_000 {
            continue;
        }
        out.push(id);
        let Ok(d) = doc.get_object(id).and_then(|o| o.as_dict()) else { continue };
        // push Next first so First (the child) is visited before the sibling
        if let Ok(n) = d.get(b"Next").and_then(|o| o.as_reference()) {
            stack.push(n);
        }
        if let Ok(c) = d.get(b"First").and_then(|o| o.as_reference()) {
            stack.push(c);
        }
    }
    out
}

/// Annotations with text: `(page index, k in /Annots, annotation object id or None, dict)`.
fn annots(doc: &Lo) -> Vec<(usize, usize, Option<ObjectId>)> {
    let mut out = vec![];
    for (pi, (_, pid)) in doc.get_pages().into_iter().enumerate() {
        let Ok(page) = doc.get_object(pid).and_then(|o| o.as_dict()) else { continue };
        let Some(arr) = page.get(b"Annots").ok().and_then(|o| doc.dereference(o).ok()).and_then(|(_, o)| o.as_array().ok()) else { continue };
        for (k, a) in arr.iter().enumerate() {
            let Some((id, d)) = dict_of(doc, a) else { continue };
            let sub = d.get(b"Subtype").and_then(|o| o.as_name()).unwrap_or(b"");
            if sub == b"Popup" {
                continue;
            }
            if d.get(b"Contents").ok().and_then(|o| text_of(doc, o)).map_or(false, |t| t.chars().any(|c| c.is_alphabetic())) {
                out.push((pi, k, id));
            }
        }
    }
    out
}

fn is_signed(doc: &Lo) -> bool {
    let Ok(cat) = doc.catalog() else { return false };
    let Some((_, af)) = cat.get(b"AcroForm").ok().and_then(|o| dict_of(doc, o)) else { return false };
    let Some(fields) = af.get(b"Fields").ok().and_then(|o| doc.dereference(o).ok()).and_then(|(_, o)| o.as_array().ok()) else { return false };
    fields.iter().filter_map(|f| dict_of(doc, f)).any(|(_, d)| d.get(b"FT").and_then(|o| o.as_name()).map_or(false, |n| n == b"Sig") && d.has(b"V"))
}

/// Read title, bookmarks and annotation texts.
pub fn extract(bytes: &[u8]) -> Result<MetaInfo> {
    let doc = Lo::load_mem(bytes)?;
    let mut info = MetaInfo { signed: is_signed(&doc), ..Default::default() };
    if let Ok(cat) = doc.catalog() {
        info.tagged = cat.has(b"StructTreeRoot");
        info.lang = cat.get(b"Lang").ok().and_then(|o| text_of(&doc, o));
    }
    if let Some((_, d)) = doc.trailer.get(b"Info").ok().and_then(|o| dict_of(&doc, o)) {
        let generic = |t: &str| {
            let l = t.trim().to_lowercase();
            ["untitled", "anonymous", "(anonymous)", "unknown", "title", "document"].contains(&l.as_str())
                || [".pdf", ".doc", ".docx", ".indd", ".ppt", ".pptx"].iter().any(|e| l.ends_with(e))
                || l.starts_with("microsoft word -")
        };
        if let Some(t) = d.get(b"Title").ok().and_then(|o| text_of(&doc, o)).filter(|t| t.chars().any(|c| c.is_alphabetic()) && !generic(t)) {
            info.texts.push(("title".into(), t));
        }
    }
    for (n, id) in outline_items(&doc).into_iter().enumerate() {
        if let Some(t) = doc.get_object(id).ok().and_then(|o| o.as_dict().ok()).and_then(|d| d.get(b"Title").ok()).and_then(|o| text_of(&doc, o)) {
            if t.chars().any(|c| c.is_alphabetic()) {
                info.texts.push((format!("outline:{n}"), t));
            }
        }
    }
    for (pi, k, _) in annots(&doc) {
        let pid = doc.get_pages().into_values().nth(pi).unwrap();
        let page = doc.get_object(pid)?.as_dict()?;
        let arr = doc.dereference(page.get(b"Annots")?)?.1.as_array()?;
        if let Some((_, d)) = dict_of(&doc, &arr[k]) {
            if let Some(t) = d.get(b"Contents").ok().and_then(|o| text_of(&doc, o)) {
                info.texts.push((format!("annot:{pi}:{k}"), t));
            }
        }
    }
    Ok(info)
}

/// Write translations back: title, bookmarks, annotation contents, `/Lang`, producer.
/// `texts` maps locators to translated plain text.
pub fn apply(bytes: &[u8], texts: &[(String, String)], lang: &str) -> Result<Vec<u8>> {
    let mut doc = Lo::load_mem(bytes)?;
    if doc.is_encrypted() {
        return Ok(bytes.to_vec());
    }
    let outline = outline_items(&doc);
    let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
    for (loc, text) in texts {
        let mut it = loc.split(':');
        match it.next() {
            Some("outline") => {
                if let Some(id) = it.next().and_then(|n| n.parse::<usize>().ok()).and_then(|n| outline.get(n).copied()) {
                    if let Ok(d) = doc.get_object_mut(id).and_then(|o| o.as_dict_mut()) {
                        d.set("Title", encode_text(text));
                    }
                }
            }
            Some("annot") => {
                let pi: usize = it.next().and_then(|v| v.parse().ok()).unwrap_or(usize::MAX);
                let k: usize = it.next().and_then(|v| v.parse().ok()).unwrap_or(usize::MAX);
                let Some(&pid) = pages.get(pi) else { continue };
                let target = {
                    let Ok(page) = doc.get_object(pid).and_then(|o| o.as_dict()) else { continue };
                    let Ok(a) = page.get(b"Annots") else { continue };
                    let Ok((_, arr)) = doc.dereference(a) else { continue };
                    arr.as_array().ok().and_then(|arr| arr.get(k)).and_then(|o| o.as_reference().ok())
                };
                if let Some(id) = target {
                    if let Ok(d) = doc.get_object_mut(id).and_then(|o| o.as_dict_mut()) {
                        d.set("Contents", encode_text(text));
                    }
                }
            }
            _ => {}
        }
    }
    // Document information dictionary.
    let title = texts.iter().find(|(l, _)| l == "title").map(|(_, t)| t.clone());
    let info_id = match doc.trailer.get(b"Info").and_then(|o| o.as_reference()) {
        Ok(id) => id,
        Err(_) => {
            let id = doc.add_object(Dictionary::new());
            doc.trailer.set("Info", Object::Reference(id));
            id
        }
    };
    if let Ok(d) = doc.get_object_mut(info_id).and_then(|o| o.as_dict_mut()) {
        if let Some(t) = title {
            d.set("Title", encode_text(&t));
        }
        d.set("Producer", encode_text(&format!("td.cat {}", env!("CARGO_PKG_VERSION"))));
    }
    if let Ok(cat) = doc.catalog_mut() {
        cat.set("Lang", encode_text(lang));
    }
    let mut out = vec![];
    doc.save_to(&mut out)?;
    Ok(out)
}
