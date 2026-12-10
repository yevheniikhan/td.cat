//! Canonical XML view of the IR (`<ir version="1" …>`), as specified in the concept.
//! JSON is the storage format of snapshots; this XML is for inspection, diffing and exchange.

use crate::*;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::Writer;
use std::io::Cursor;

fn bbox_str(b: &[f32; 4]) -> String {
    b.iter().map(|v| format!("{v:.2}")).collect::<Vec<_>>().join(",")
}

/// Render the document as canonical IR XML.
pub fn to_xml(doc: &Document) -> String {
    let mut w = Writer::new_with_indent(Cursor::new(Vec::new()), b' ', 1);
    let _ = w.write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)));
    let mut root = BytesStart::new("ir");
    let version = doc.version.to_string();
    root.push_attribute(("version", version.as_str()));
    root.push_attribute(("src", doc.src.as_str()));
    root.push_attribute(("kind", doc.kind.as_str()));
    root.push_attribute(("sha256", doc.sha256.as_str()));
    root.push_attribute(("srcLang", doc.src_lang.as_str()));
    root.push_attribute(("trgLang", doc.tgt_lang.as_str()));
    root.push_attribute(("mode", if doc.mode == Mode::A { "A" } else { "B" }));
    let _ = w.write_event(Event::Start(root));

    let _ = w.write_event(Event::Start(BytesStart::new("styles")));
    for s in &doc.styles {
        let mut e = BytesStart::new("style");
        e.push_attribute(("id", s.id.as_str()));
        if let Some(f) = &s.font_family {
            e.push_attribute(("font-family", f.as_str()));
        }
        if let Some(sz) = s.size_pt {
            e.push_attribute(("size", format!("{sz:.2}").as_str()));
        }
        e.push_attribute(("bold", if s.bold { "1" } else { "0" }));
        e.push_attribute(("italic", if s.italic { "1" } else { "0" }));
        if s.underline {
            e.push_attribute(("underline", "single"));
        }
        if let Some(c) = &s.color {
            e.push_attribute(("color", c.to_css().as_str()));
        }
        let _ = w.write_event(Event::Empty(e));
    }
    let _ = w.write_event(Event::End(BytesEnd::new("styles")));

    let mut q = BytesStart::new("quotes");
    q.push_attribute(("policy", doc.quote_policy.name.as_str()));
    for (k, c) in [
        ("open", doc.quote_policy.open),
        ("close", doc.quote_policy.close),
        ("inner-open", doc.quote_policy.inner_open),
        ("inner-close", doc.quote_policy.inner_close),
        ("apostrophe", doc.quote_policy.apostrophe),
    ] {
        q.push_attribute((k, format!("U+{:04X}", c as u32).as_str()));
    }
    let _ = w.write_event(Event::Empty(q));

    for p in &doc.parts {
        let tag = match p.kind {
            PartKind::Page => "page",
            PartKind::Slide | PartKind::Notes => "slide",
            _ => "part",
        };
        let mut e = BytesStart::new(tag);
        e.push_attribute(("name", p.name.as_str()));
        e.push_attribute(("kind", serde_json::to_value(p.kind).unwrap().as_str().unwrap_or("")));
        if let (Some(wd), Some(h)) = (p.width, p.height) {
            e.push_attribute(("w", format!("{wd:.2}").as_str()));
            e.push_attribute(("h", format!("{h:.2}").as_str()));
        }
        if !p.unit.is_empty() {
            e.push_attribute(("unit", p.unit.as_str()));
        }
        let _ = w.write_event(Event::Start(e));
        for b in &p.blocks {
            let mut be = BytesStart::new("block");
            be.push_attribute(("id", b.id.as_str()));
            be.push_attribute(("type", serde_json::to_value(b.kind).unwrap().as_str().unwrap_or("")));
            if let Some(bb) = &b.bbox {
                be.push_attribute(("bbox", bbox_str(bb).as_str()));
            }
            be.push_attribute(("z", b.z.to_string().as_str()));
            be.push_attribute((
                "translate",
                match b.translate {
                    Translate::Yes => "yes",
                    Translate::No => "no",
                    Translate::Ask => "ask",
                },
            ));
            if let Some(h) = &b.lock_hash {
                be.push_attribute(("lock-hash", h.as_str()));
            }
            if let Some(s) = &b.style {
                be.push_attribute(("style", s.as_str()));
            }
            be.push_attribute(("locator", b.locator.as_str()));
            let _ = w.write_event(Event::Start(be));
            for l in &b.lines {
                let mut le = BytesStart::new("line");
                le.push_attribute(("bbox", bbox_str(&l.bbox).as_str()));
                le.push_attribute(("baseline", format!("{:.2}", l.baseline).as_str()));
                le.push_attribute(("style", l.style.as_str()));
                let _ = w.write_event(Event::Start(le));
                let _ = w.write_event(Event::Text(BytesText::new(&l.text)));
                let _ = w.write_event(Event::End(BytesEnd::new("line")));
            }
            for s in &b.segments {
                let mut se = BytesStart::new("segment");
                se.push_attribute(("id", s.id.as_str()));
                se.push_attribute(("state", s.status.as_str()));
                se.push_attribute(("src-hash", s.src_hash.as_str()));
                if s.locked {
                    se.push_attribute(("locked", "yes"));
                }
                let _ = w.write_event(Event::Start(se));
                let _ = w.write_event(Event::Start(BytesStart::new("source")));
                // Segment markup is already escaped XML with opaque tags: write it raw.
                let _ = w.get_mut().get_mut().extend_from_slice(s.source.as_bytes());
                let _ = w.write_event(Event::End(BytesEnd::new("source")));
                if let Some(t) = &s.target {
                    let _ = w.write_event(Event::Start(BytesStart::new("target")));
                    let _ = w.get_mut().get_mut().extend_from_slice(t.as_bytes());
                    let _ = w.write_event(Event::End(BytesEnd::new("target")));
                }
                let _ = w.write_event(Event::End(BytesEnd::new("segment")));
            }
            let _ = w.write_event(Event::End(BytesEnd::new("block")));
        }
        let _ = w.write_event(Event::End(BytesEnd::new(tag)));
    }
    let _ = w.write_event(Event::End(BytesEnd::new("ir")));
    String::from_utf8(w.into_inner().into_inner()).unwrap_or_default()
}
