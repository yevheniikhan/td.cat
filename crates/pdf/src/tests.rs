use super::*;

fn engine() -> Option<PdfEngine> {
    match PdfEngine::load(None) {
        Ok(e) => Some(e),
        Err(e) => {
            eprintln!("skipping PDF test: {e}");
            None
        }
    }
}

/// Two A4 pages: running header, bold title, a wrapped paragraph in the left column,
/// a short paragraph in the right column and a page number.
pub fn sample_pdf(e: &PdfEngine) -> Vec<u8> {
    let p = e.pdfium();
    let mut doc = p.create_new_pdf().unwrap();
    let helv = doc.fonts_mut().helvetica();
    let helv_b = doc.fonts_mut().helvetica_bold();
    for pno in 0..2 {
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4()).unwrap();
        let h = page.height().value;
        let mut put = |x: f32, top: f32, text: &str, bold: bool, size: f32| {
            page.objects_mut()
                .create_text_object(PdfPoints::new(x), PdfPoints::new(h - top), text, if bold { helv_b } else { helv }, PdfPoints::new(size))
                .unwrap();
        };
        put(56.0, 40.0, "Annual Forest Report", false, 9.0);
        if pno == 0 {
            put(56.0, 100.0, "Forest cover change", true, 16.0);
            let lines = ["We computed NDVI from Sentinel-2 imagery", "for all forest districts of the region.", "Overall accuracy reached 91.4% in 2026."];
            for (i, l) in lines.iter().enumerate() {
                put(56.0, 140.0 + i as f32 * 13.0, l, false, 10.5);
            }
            put(320.0, 140.0, "Pine stands dominate.", false, 10.5);
        } else {
            put(56.0, 140.0, "Methods are described below.", false, 10.5);
        }
        put(290.0, 810.0, &format!("{}", pno + 1), false, 9.0);
    }
    doc.save_to_bytes().unwrap()
}

#[test]
fn parse_classify_and_overlay() {
    let Some(e) = engine() else { return };
    let bytes = sample_pdf(&e);
    let mut d = e.parse(&bytes, "sample.pdf").unwrap();
    assert_eq!(d.parts.len(), 2);
    let p0 = &d.parts[0];
    let texts: Vec<(String, Translate, BlockKind)> = p0.blocks.iter().map(|b| (b.source(), b.translate, b.kind)).collect();
    eprintln!("{texts:#?}");
    let header = p0.blocks.iter().find(|b| b.source() == "Annual Forest Report").expect("header");
    assert_eq!(header.translate, Translate::Ask, "repeating header → ask");
    let num = p0.blocks.iter().find(|b| b.source() == "1").expect("page number");
    assert_eq!(num.kind, BlockKind::PageNumber);
    assert_eq!(num.translate, Translate::No);
    let title = p0.blocks.iter().find(|b| b.source() == "Forest cover change").unwrap();
    assert_eq!(title.kind, BlockKind::Heading);
    let para = p0.blocks.iter().find(|b| b.source().starts_with("We computed")).unwrap();
    assert_eq!(para.lines.len(), 3, "three lines → one block");
    assert_eq!(para.segments.len(), 2);
    assert!(p0.blocks.iter().any(|b| b.source() == "Pine stands dominate."), "right column is its own block");

    // Translate and assemble.
    let fonts = FontSet::discover(None);
    if fonts.is_empty() {
        eprintln!("no fonts found; skipping overlay");
        return;
    }
    let ids: Vec<(String, String)> =
        d.parts[0].blocks.iter().filter(|b| b.translate == Translate::Yes).flat_map(|b| b.segments.iter().map(|s| (s.id.clone(), s.source.clone()))).collect();
    for (id, src) in ids {
        let t = match src.as_str() {
            "Forest cover change" => "Зміна лісового покриву".to_string(),
            "Pine stands dominate." => "Переважають соснові насадження.".to_string(),
            s if s.starts_with("We computed") => "Ми обчислили NDVI за знімками Sentinel-2 для всіх лісництв регіону.".to_string(),
            _ => "Загальна точність досягла 91,4 % у 2026 році.".to_string(),
        };
        d.segment_mut(&id).unwrap().target = Some(t);
    }
    let (out, rep) = e.assemble_overlay(&bytes, &d, &fonts).unwrap();
    assert!(rep.iter().all(|r| r.missing_glyphs.is_empty()), "{rep:?}");
    assert!(rep.iter().all(|r| r.size_used >= r.size_orig * 0.85 - 0.01));
    let d2 = e.parse(&out, "out.pdf").unwrap();
    let all: Vec<String> = d2.parts[0].blocks.iter().map(|b| b.source()).collect();
    eprintln!("{all:#?}");
    assert!(all.iter().any(|t| t.contains("Зміна лісового покриву")));
    assert!(all.iter().any(|t| t.contains("Переважають соснові")));
    assert!(all.iter().any(|t| t == "Annual Forest Report"), "untranslated header untouched");
    assert!(!all.iter().any(|t| t.contains("We computed")), "source text removed");
    // Page 2 untouched.
    assert_eq!(d2.parts[1].blocks.len(), d.parts[1].blocks.len());
}

#[test]
fn layout_shrinks_but_not_below_min() {
    let fonts = FontSet::discover(None);
    if fonts.is_empty() {
        return;
    }
    let f = fonts.pick(&Style::default());
    let fit = layout::fit(f, "Ми обчислили NDVI за знімками Sentinel-2 для всіх лісництв регіону", 200.0, 23.0, 10.5, 1.24, 0.85);
    assert!(fit.size <= 10.5 && fit.size >= 10.5 * 0.85 - 0.01);
    let tiny = layout::fit(f, &"дуже довгий текст ".repeat(40), 100.0, 20.0, 10.0, 1.2, 0.85);
    assert!(tiny.overflow > 0.0);
}

#[test]
#[ignore]
fn debug_objects() {
    let Some(e) = engine() else { return };
    let path = std::env::var("PDF").unwrap();
    let bytes = std::fs::read(path).unwrap();
    let doc = e.pdfium().load_pdf_from_byte_slice(&bytes, None).unwrap();
    let page = doc.pages().get(0).unwrap();
    for (i, o) in page.objects().iter().enumerate() {
        let b = o.bounds().map(|q| (q.left().value, q.bottom().value, q.right().value, q.top().value));
        let fill = o.fill_color().map(|c| (c.red(), c.green(), c.blue())).ok();
        eprintln!("{i} {:?} {:?} fill={:?} {}", o.object_type(), b, fill, o.as_text_object().map(|t| t.text()).unwrap_or_default());
    }
}
