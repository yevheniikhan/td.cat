//! Semantic model → editable DOCX ("flow" mode: Word reflows text itself).

use crate::model::*;
use anyhow::Result;
use std::io::{Cursor, Write};
use tdcat_ir::TagKind;
use tdcat_segment as seg;

pub(crate) fn x(s: &str) -> String {
    seg::escape(s).replace('"', "&quot;")
}

fn hex(c: &Option<[u8; 3]>) -> Option<String> {
    c.map(|[r, g, b]| format!("{r:02X}{g:02X}{b:02X}"))
}

/// Rich text → `w:r` runs (bold/italic/sup/sub/underline from tag labels).
pub(crate) fn runs(r: &Rich, base_rpr: &str) -> String {
    let mut out = String::new();
    let mut stack: Vec<String> = vec![];
    for it in seg::parse(&r.markup) {
        match it {
            seg::Inline::Text(t) => {
                let extra: String = stack.concat();
                let rpr = if base_rpr.is_empty() && extra.is_empty() { String::new() } else { format!("<w:rPr>{base_rpr}{extra}</w:rPr>") };
                for (i, part) in t.split('\n').enumerate() {
                    if i > 0 {
                        out.push_str("<w:r><w:br/></w:r>");
                    }
                    if !part.is_empty() {
                        out.push_str(&format!("<w:r>{rpr}<w:t xml:space=\"preserve\">{}</w:t></w:r>", x(part)));
                    }
                }
            }
            seg::Inline::Open(id) => {
                let label = r.tags.iter().find(|t| t.id == id).map(|t| t.label.clone()).unwrap_or_default();
                let mut p = String::new();
                for l in label.split('+') {
                    match l {
                        "b" => p.push_str("<w:b/>"),
                        "i" => p.push_str("<w:i/>"),
                        "u" => p.push_str("<w:u w:val=\"single\"/>"),
                        "sup" => p.push_str("<w:vertAlign w:val=\"superscript\"/>"),
                        "sub" => p.push_str("<w:vertAlign w:val=\"subscript\"/>"),
                        _ => {}
                    }
                }
                stack.push(p);
            }
            seg::Inline::Close(_) => {
                stack.pop();
            }
            seg::Inline::Empty(id) => {
                if let Some(t) = r.tags.iter().find(|t| t.id == id) {
                    if t.kind == TagKind::X && t.label == "br" {
                        out.push_str("<w:r><w:br/></w:r>");
                    } else if t.kind == TagKind::X && t.label == "tab" {
                        out.push_str("<w:r><w:tab/></w:r>");
                    }
                }
            }
        }
    }
    out
}

fn base_rpr(size: f32, body: f32, bold: bool, italic: bool, color: &Option<[u8; 3]>) -> String {
    let mut s = String::new();
    if bold {
        s.push_str("<w:b/>");
    }
    if italic {
        s.push_str("<w:i/>");
    }
    if let Some(c) = hex(color) {
        s.push_str(&format!("<w:color w:val=\"{c}\"/>"));
    }
    if (size - body).abs() > 0.4 {
        s.push_str(&format!("<w:sz w:val=\"{}\"/>", (size * 2.0).round() as i32));
    }
    s
}

pub(crate) fn lang_tag(l: &str) -> String {
    match l.split(['-', '_']).next().unwrap_or(l) {
        "uk" => "uk-UA".into(),
        "en" => "en-GB".into(),
        "de" => "de-DE".into(),
        "pl" => "pl-PL".into(),
        "fr" => "fr-FR".into(),
        "ar" => "ar-SA".into(),
        "he" => "he-IL".into(),
        o => o.into(),
    }
}

/// Build the DOCX package.
pub fn render_docx(m: &Model) -> Result<Vec<u8>> {
    let tw = |pt: f32| (pt * 20.0).round() as i64; // twips
    let emu = |pt: f32| (pt * 12700.0).round() as i64;
    let mut body = String::new();
    let mut media: Vec<(String, Vec<u8>)> = vec![];
    let mut rels = String::new();
    let rtl = is_rtl(&m.lang);
    let bidi = if rtl { "<w:bidi/>" } else { "" };
    for it in &m.items {
        match it {
            Item::Heading { level, text, color, .. } => {
                let rpr = base_rpr(0.0, 0.0, false, false, color).replace("<w:sz w:val=\"0\"/>", "");
                body.push_str(&format!("<w:p><w:pPr><w:pStyle w:val=\"Heading{}\"/>{bidi}</w:pPr>{}</w:p>", level.min(&4), runs(text, &rpr)));
            }
            Item::Para { text, size, bold, italic, color, align, .. } => {
                let jc = match align {
                    Align::Center => "<w:jc w:val=\"center\"/>",
                    Align::Right => "<w:jc w:val=\"right\"/>",
                    Align::Justify => "<w:jc w:val=\"both\"/>",
                    Align::Left => "",
                };
                body.push_str(&format!("<w:p><w:pPr>{bidi}{jc}</w:pPr>{}</w:p>", runs(text, &base_rpr(*size, m.body_size, *bold, *italic, color))));
            }
            Item::ListItem { text, ordered, level, size } => {
                body.push_str(&format!(
                    "<w:p><w:pPr><w:pStyle w:val=\"ListParagraph\"/><w:numPr><w:ilvl w:val=\"{level}\"/><w:numId w:val=\"{}\"/></w:numPr>{bidi}</w:pPr>{}</w:p>",
                    if *ordered { 2 } else { 1 },
                    runs(text, &base_rpr(*size, m.body_size, false, false, &None))
                ));
            }
            Item::Table { rows, size } => {
                let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                body.push_str("<w:tbl><w:tblPr><w:tblStyle w:val=\"TableGrid\"/><w:tblW w:w=\"5000\" w:type=\"pct\"/></w:tblPr><w:tblGrid>");
                for _ in 0..cols {
                    body.push_str("<w:gridCol/>");
                }
                body.push_str("</w:tblGrid>");
                for row in rows {
                    body.push_str("<w:tr>");
                    for c in 0..cols {
                        let paras: String = match row.get(c) {
                            Some(ps) if !ps.is_empty() => ps
                                .iter()
                                .map(|r| {
                                    format!(
                                        "<w:p><w:pPr><w:spacing w:after=\"0\"/></w:pPr>{}</w:p>",
                                        runs(r, &base_rpr(*size, m.body_size, false, false, &None))
                                    )
                                })
                                .collect(),
                            _ => "<w:p/>".into(),
                        };
                        body.push_str(&format!("<w:tc>{paras}</w:tc>"));
                    }
                    body.push_str("</w:tr>");
                }
                body.push_str("</w:tbl><w:p/>");
            }
            Item::Figure { png, width_pt, height_pt, .. } => {
                let n = media.len() + 1;
                let rid = format!("rIdImg{n}");
                media.push((format!("media/fig{n}.png"), png.clone()));
                rels.push_str(&format!("<Relationship Id=\"{rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/fig{n}.png\"/>"));
                let avail = m.page_w - m.margins[0] - m.margins[2];
                let scale = (avail / width_pt).min(1.0);
                let (cx, cy) = (emu(width_pt * scale), emu(height_pt * scale));
                body.push_str(&format!(
                    "<w:p><w:pPr><w:jc w:val=\"center\"/></w:pPr><w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:docPr id=\"{n}\" name=\"Figure {n}\"/><a:graphic xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:pic xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:nvPicPr><pic:cNvPr id=\"{n}\" name=\"fig{n}.png\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"{rid}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"
                ));
            }
            Item::Caption { text } => body.push_str(&format!(
                "<w:p><w:pPr><w:pStyle w:val=\"Caption\"/><w:jc w:val=\"center\"/></w:pPr>{}</w:p>",
                runs(text, "<w:i/><w:sz w:val=\"18\"/><w:color w:val=\"555555\"/>")
            )),
            Item::Rule => body.push_str("<w:p><w:pPr><w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"808080\"/></w:pBdr></w:pPr></w:p>"),
            Item::Verbatim { text, size } => body.push_str(&format!(
                "<w:p>{}</w:p>",
                runs(&Rich { markup: seg::escape(text), tags: vec![] }, &base_rpr(*size, m.body_size, false, false, &None))
            )),
            Item::PageBreak => body.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>"),
        }
    }
    let mut header_ref = String::new();
    let mut footer_ref = String::new();
    let mut header_xml = None;
    let mut footer_xml = None;
    if let Some(h) = &m.header {
        header_ref = "<w:headerReference w:type=\"default\" r:id=\"rIdHdr\"/>".into();
        rels.push_str(
            "<Relationship Id=\"rIdHdr\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/header\" Target=\"header1.xml\"/>",
        );
        header_xml = Some(format!(
            "<w:hdr {NS}><w:p><w:pPr><w:jc w:val=\"right\"/></w:pPr>{}</w:p></w:hdr>",
            runs(h, "<w:color w:val=\"6E6E6E\"/><w:sz w:val=\"18\"/>")
        ));
    }
    if m.page_numbers || m.footer.is_some() {
        footer_ref = "<w:footerReference w:type=\"default\" r:id=\"rIdFtr\"/>".into();
        rels.push_str(
            "<Relationship Id=\"rIdFtr\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer\" Target=\"footer1.xml\"/>",
        );
        let content = if m.page_numbers {
            "<w:r><w:fldChar w:fldCharType=\"begin\"/></w:r><w:r><w:instrText xml:space=\"preserve\"> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType=\"separate\"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType=\"end\"/></w:r>".to_string()
        } else {
            runs(m.footer.as_ref().unwrap(), "<w:sz w:val=\"18\"/>")
        };
        footer_xml = Some(format!("<w:ftr {NS}><w:p><w:pPr><w:jc w:val=\"center\"/></w:pPr>{content}</w:p></w:ftr>"));
    }
    let cols = if m.columns > 1 { format!("<w:cols w:num=\"{}\" w:space=\"425\"/>", m.columns) } else { String::new() };
    let sect = format!(
        "<w:sectPr>{header_ref}{footer_ref}<w:pgSz w:w=\"{}\" w:h=\"{}\"/><w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" w:header=\"500\" w:footer=\"500\" w:gutter=\"0\"/>{cols}</w:sectPr>",
        tw(m.page_w),
        tw(m.page_h),
        tw(m.margins[1]),
        tw(m.margins[2]),
        tw(m.margins[3]),
        tw(m.margins[0])
    );
    let document = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:document {NS}><w:body>{body}{sect}</w:body></w:document>");
    let fonts = if m.serif { ("Times New Roman", "Times New Roman") } else { ("Arial", "Arial") };
    let styles = styles_xml(fonts.0, m.body_size, &lang_tag(&m.lang), rtl);
    let mut parts: Vec<(String, Vec<u8>)> = vec![
        ("[Content_Types].xml".into(), content_types(header_xml.is_some(), footer_xml.is_some()).into_bytes()),
        ("_rels/.rels".into(), ROOT_RELS.as_bytes().to_vec()),
        ("docProps/core.xml".into(), core_xml(&m.title, &lang_tag(&m.lang)).into_bytes()),
        ("word/document.xml".into(), document.into_bytes()),
        ("word/styles.xml".into(), styles.into_bytes()),
        ("word/numbering.xml".into(), NUMBERING.as_bytes().to_vec()),
        (
            "word/_rels/document.xml.rels".into(),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rIdStyles\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/><Relationship Id=\"rIdNum\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering\" Target=\"numbering.xml\"/>{rels}</Relationships>").into_bytes(),
        ),
    ];
    if let Some(h) = header_xml {
        parts.push(("word/header1.xml".into(), h.into_bytes()));
    }
    if let Some(f) = footer_xml {
        parts.push(("word/footer1.xml".into(), f.into_bytes()));
    }
    for (n, b) in media {
        parts.push((format!("word/{n}"), b));
    }
    zip_parts(&parts)
}

pub(crate) fn zip_parts(parts: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (n, b) in parts {
        zw.start_file(n.as_str(), opts)?;
        zw.write_all(b)?;
    }
    Ok(zw.finish()?.into_inner())
}

pub(crate) const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wp14="http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing" mc:Ignorable="wp14""#;

pub(crate) const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/></Relationships>"#;

pub(crate) fn core_xml(title: &str, lang: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><dc:title>{}</dc:title><dc:language>{lang}</dc:language><dc:creator>td.cat</dc:creator></cp:coreProperties>"#,
        x(title)
    )
}

pub(crate) fn content_types(header: bool, footer: bool) -> String {
    let mut s = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>"#,
    );
    if header {
        s.push_str(r#"<Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>"#);
    }
    if footer {
        s.push_str(r#"<Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>"#);
    }
    s.push_str("</Types>");
    s
}

pub(crate) fn styles_xml(font: &str, body: f32, lang: &str, rtl: bool) -> String {
    let sz = (body * 2.0).round() as i32;
    let bidi = if rtl { format!("<w:lang w:val=\"{lang}\" w:bidi=\"{lang}\"/><w:rtl/>") } else { format!("<w:lang w:val=\"{lang}\"/>") };
    let h = |id: u8, mult: f32| {
        format!(
            "<w:style w:type=\"paragraph\" w:styleId=\"Heading{id}\"><w:name w:val=\"heading {id}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before=\"240\" w:after=\"120\"/><w:outlineLvl w:val=\"{}\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"{}\"/></w:rPr></w:style>",
            id - 1,
            (body * mult * 2.0).round() as i32
        )
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:cs="{font}" w:eastAsia="{font}"/><w:sz w:val="{sz}"/><w:szCs w:val="{sz}"/>{bidi}</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120" w:line="264" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style>{}{}{}{}<w:style w:type="paragraph" w:styleId="ListParagraph"><w:name w:val="List Paragraph"/><w:basedOn w:val="Normal"/><w:pPr><w:spacing w:after="60"/><w:ind w:left="720"/></w:pPr></w:style><w:style w:type="table" w:styleId="TableGrid"><w:name w:val="Table Grid"/><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="4" w:color="808080"/><w:left w:val="single" w:sz="4" w:color="808080"/><w:bottom w:val="single" w:sz="4" w:color="808080"/><w:right w:val="single" w:sz="4" w:color="808080"/><w:insideH w:val="single" w:sz="4" w:color="808080"/><w:insideV w:val="single" w:sz="4" w:color="808080"/></w:tblBorders><w:tblCellMar><w:left w:w="80" w:type="dxa"/><w:right w:w="80" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style></w:styles>"#,
        h(1, 1.6),
        h(2, 1.35),
        h(3, 1.15),
        h(4, 1.05)
    )
}

const NUMBERING: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:abstractNum w:abstractNumId="0"><w:multiLevelType w:val="hybridMultilevel"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl><w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="–"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="1440" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:abstractNum w:abstractNumId="1"><w:multiLevelType w:val="hybridMultilevel"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl><w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%2)"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="1440" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num></w:numbering>"#;
