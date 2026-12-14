use super::*;

pub(crate) fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (n, c) in entries {
        zw.start_file(*n, opts).unwrap();
        zw.write_all(c.as_bytes()).unwrap();
    }
    zw.finish().unwrap().into_inner()
}

const W: &str =
    r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

/// A DOCX with the classic problems: fragmented runs (rsids, proofErr), a bold term,
/// a hyperlink, a tab, an inline image, a bookmark, a tracked insertion and deletion,
/// a table cell and a heading.
pub fn sample_docx() -> Vec<u8> {
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W}><w:body>
<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Forest cover change</w:t></w:r></w:p>
<w:p w:rsidR="001"><w:bookmarkStart w:id="0" w:name="intro"/><w:r w:rsidR="002"><w:t xml:space="preserve">Forest cover </w:t></w:r><w:proofErr w:type="spellStart"/><w:r w:rsidR="003"><w:t>change</w:t></w:r><w:proofErr w:type="spellEnd"/><w:r><w:t xml:space="preserve"> was assessed with </w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>NDVI</w:t></w:r><w:r><w:t xml:space="preserve"> &amp; EVI.</w:t></w:r><w:bookmarkEnd w:id="0"/><w:r><w:t xml:space="preserve"> See </w:t></w:r><w:hyperlink r:id="rId9"><w:r><w:rPr><w:rStyle w:val="Hyperlink"/></w:rPr><w:t>the portal</w:t></w:r></w:hyperlink><w:r><w:t>.</w:t></w:r><w:r><w:tab/></w:r><w:r><w:drawing><wp:inline xmlns:wp="x"><a:blip xmlns:a="y" r:embed="rId5"/></wp:inline></w:drawing></w:r></w:p>
<w:p><w:r><w:t xml:space="preserve">Accuracy was </w:t></w:r><w:del w:id="1" w:author="A"><w:r><w:delText>88%</w:delText></w:r></w:del><w:ins w:id="2" w:author="A"><w:r><w:t>91.4%</w:t></w:r></w:ins><w:r><w:t>. It improved.</w:t></w:r></w:p>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>Pine stands</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>2026</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
<w:p><w:r><w:rPr><w:lang w:val="en-US"/></w:rPr><w:t>He said "it's fine".</w:t></w:r></w:p>
<w:sectPr/></w:body></w:document>"#
    );
    zip_of(&[
        ("[Content_Types].xml", "<Types/>"),
        ("word/document.xml", &doc),
        ("word/header1.xml", &format!(r#"<w:hdr {W}><w:p><w:r><w:t>Annual report</w:t></w:r></w:p></w:hdr>"#)),
        ("word/media/image1.png", "PNG"),
    ])
}

pub fn sample_pptx() -> Vec<u8> {
    let slide = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree>
<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="100" y="200"/><a:ext cx="3000" cy="400"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:rPr lang="en-US" b="1"/><a:t>Sustainable forests</a:t></a:r></a:p></p:txBody></p:sp>
<p:sp><p:nvSpPr><p:cNvPr id="3" name="Body"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:pPr lvl="1"/><a:r><a:rPr lang="en-US"/><a:t>Certified area grew.</a:t></a:r><a:br><a:rPr lang="en-US"/></a:br><a:r><a:rPr lang="en-US" i="1"/><a:t>Source</a:t></a:r><a:r><a:rPr lang="en-US"/><a:t>: Green Valley</a:t></a:r><a:fld id="{X}" type="slidenum"><a:t>3</a:t></a:fld><a:endParaRPr lang="en-US"/></a:p></p:txBody></p:sp>
</p:spTree></p:cSld></p:sld>"#;
    zip_of(&[
        ("[Content_Types].xml", "<Types/>"),
        ("ppt/presentation.xml", r#"<p:presentation xmlns:p="p"><p:sldSz cx="12192000" cy="6858000"/></p:presentation>"#),
        ("ppt/slides/slide1.xml", slide),
    ])
}

fn read_part(pkg: &[u8], name: &str) -> String {
    let mut z = zip::ZipArchive::new(Cursor::new(pkg)).unwrap();
    let mut s = String::new();
    z.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}

#[test]
fn docx_extract_normalises_runs() {
    let d = parse(&sample_docx(), "t.docx", DocKind::Docx).unwrap();
    let story = &d.parts[0];
    assert_eq!(story.kind, PartKind::Story);
    assert_eq!(story.blocks[0].kind, BlockKind::Heading);
    let b = &story.blocks[1];
    // Fragmented runs merged; bookmark hoisted; proofErr dropped.
    let src = b.source();
    assert!(src.starts_with("Forest cover change was assessed with <g id=\"1\">NDVI</g> &amp; EVI."), "{src}");
    assert_eq!(b.segments.len(), 2, "{:?}", b.segments);
    assert!(src.contains("<g id=\"2\"><g id=\"3\">the portal</g></g>"), "{src}");
    assert!(src.ends_with("<x id=\"4\"/><x id=\"5\"/>"), "{src}");
    assert_eq!(b.tag("5").unwrap().label, "img");
    // Tracked changes: deletion opaque, insertion as container.
    let c = &story.blocks[2];
    assert!(c.source().contains("<x id=\"1\"/><g id=\"2\">91.4%</g>"), "{}", c.source());
    // Table cells carry [table, row, column]; a number-only cell is a locked block (kept for mode A tables).
    assert_eq!(story.blocks[3].kind, BlockKind::TableCell);
    assert_eq!(story.blocks[3].cell, Some([1, 0, 0]));
    assert_eq!(story.blocks[4].translate, Translate::No);
    assert_eq!(story.blocks[4].cell, Some([1, 0, 1]));
    assert_eq!(story.blocks.len(), 6);
    // Header part.
    assert_eq!(d.parts.iter().find(|p| p.kind == PartKind::Header).unwrap().blocks[0].kind, BlockKind::PageHeader);
}

#[test]
fn docx_roundtrip_untranslated_is_identity() {
    let pkg = sample_docx();
    let d = parse(&pkg, "t.docx", DocKind::Docx).unwrap();
    let out = write(&pkg, &d).unwrap();
    assert_eq!(read_part(&out, "word/document.xml"), read_part(&pkg, "word/document.xml"));
}

#[test]
fn docx_write_translation_keeps_tags_and_images() {
    let pkg = sample_docx();
    let mut d = parse(&pkg, "t.docx", DocKind::Docx).unwrap();
    d.quote_policy = QuotePolicy::target_uk();
    {
        let b = &mut d.parts[0].blocks[1];
        b.segments[0].target = Some("Зміну лісового покриву оцінено за <g id=\"1\">NDVI</g> та EVI.".into());
        // Provider lost the image tag x5 on purpose.
        b.segments[1].target = Some("Див. <g id=\"2\"><g id=\"3\">портал</g></g>.<x id=\"4\"/>".into());
        let e = &mut d.parts[0].blocks[5];
        e.segments[0].target = Some("Він сказав \"це нормально\".".into());
    }
    let out = write(&pkg, &d).unwrap();
    let xml = read_part(&out, "word/document.xml");
    assert!(xml.contains("<w:r><w:rPr><w:b/></w:rPr><w:t xml:space=\"preserve\">NDVI</w:t></w:r>"), "{xml}");
    assert!(xml.contains(
        "<w:hyperlink r:id=\"rId9\"><w:r><w:rPr><w:rStyle w:val=\"Hyperlink\"/></w:rPr><w:t xml:space=\"preserve\">портал</w:t></w:r></w:hyperlink>"
    ));
    assert!(xml.contains("<w:bookmarkStart w:id=\"0\" w:name=\"intro\"/>"));
    assert!(xml.contains("r:embed=\"rId5\""), "image must survive a lost tag");
    assert!(xml.contains("Він сказав «це нормально»."), "quote policy target-uk");
    assert!(xml.contains("w:val=\"uk-UA\""));
    // Re-parse: still well-formed and the translated text is there.
    let d2 = parse(&out, "t.docx", DocKind::Docx).unwrap();
    assert!(d2.parts[0].blocks[1].source().contains("портал"));
    // Untouched paragraphs are byte-identical.
    assert!(xml.contains("<w:tc><w:p><w:r><w:t>Pine stands</w:t></w:r></w:p></w:tc>"));
}

#[test]
fn pptx_extract_and_write() {
    let pkg = sample_pptx();
    let mut d = parse(&pkg, "s.pptx", DocKind::Pptx).unwrap();
    assert_eq!(d.parts.len(), 1);
    assert_eq!(d.parts[0].width, Some(12192000.0));
    let t = &d.parts[0].blocks[0];
    assert_eq!(t.kind, BlockKind::Heading);
    assert_eq!(t.bbox, Some([100.0, 200.0, 3100.0, 600.0]));
    let b = &d.parts[0].blocks[1];
    assert_eq!(b.source(), "Certified area grew.<x id=\"1\"/><g id=\"2\">Source</g>: Green Valley<x id=\"3\"/>");
    d.parts[0].blocks[0].segments[0].target = Some("Сталі ліси".into());
    let b = &mut d.parts[0].blocks[1];
    for s in b.segments.iter_mut() {
        s.target = Some(s.source.replace("Certified area grew.", "Сертифікована площа зросла.").replace(">Source<", ">Джерело<"));
    }
    let out = write(&pkg, &d).unwrap();
    let xml = read_part(&out, "ppt/slides/slide1.xml");
    assert!(xml.contains("<a:r><a:rPr lang=\"uk-UA\" b=\"1\"/><a:t>Сталі ліси</a:t></a:r>"), "{xml}");
    assert!(xml.contains("<a:br><a:rPr lang=\"en-US\"/></a:br>"));
    assert!(xml.contains("<a:rPr lang=\"uk-UA\" i=\"1\"/><a:t>Джерело</a:t>"));
    assert!(xml.contains("type=\"slidenum\""));
    assert!(xml.contains("<a:endParaRPr lang=\"en-US\"/></a:p>"));
}

#[test]
fn bilingual_table() {
    let d = parse(&sample_docx(), "t.docx", DocKind::Docx).unwrap();
    let b = bilingual_docx(&d).unwrap();
    assert!(read_part(&b, "word/document.xml").contains("{1}NDVI{/1}"));
}
