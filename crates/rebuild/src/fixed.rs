//! Fixed-layout DOCX and PPTX from a PDF IR: one page = one page/slide, the text-free
//! render of the page as the background, every translated block as an absolutely
//! positioned text box (looks identical, text stays editable). Layer 15, "fixed" mode.

use crate::docx_flow::{core_xml, lang_tag, runs, x, zip_parts, NS, ROOT_RELS};
use crate::model::{block_rich, Rich};
use anyhow::{bail, Result};
use tdcat_ir::*;
use tdcat_pdf::{FontSet, PdfEngine};

struct BoxText {
    bbox: [f32; 4],
    rich: Rich,
    size: f32,
    bold: bool,
    italic: bool,
    color: Option<[u8; 3]>,
    font: String,
    center: bool,
}

fn page_boxes(doc: &Document, part: &Part, fonts: &FontSet) -> Vec<BoxText> {
    let mut out = vec![];
    for b in &part.blocks {
        let Some(bb) = b.bbox else { continue };
        let st = b.style.as_deref().and_then(|s| doc.style(s)).cloned().unwrap_or_default();
        let rich = block_rich(doc, b);
        let size0 = st.size_pt.unwrap_or(10.0);
        // Same fitting as the overlay so the boxes don't overflow.
        // Same fitting as the overlay (grow into white space, then shrink ≥ 85 %), so the boxes
        // don't overflow; the box takes the width and height the fit actually used.
        let (size, bbox) = if fonts.is_empty() {
            (size0, bb)
        } else {
            let face = fonts.pick(&st);
            let pitch = tdcat_pdf::layout::line_pitch(&b.lines).unwrap_or(size0 * 1.2);
            let free = tdcat_pdf::layout::free_box(part, b, part.width.unwrap_or(595.0), part.height.unwrap_or(842.0));
            let f = tdcat_pdf::layout::fit_with_free(face, &rich.plain(), &bb, &free, b.lines.len(), size0, pitch / size0, 0.85);
            let h = (f.lines.len().max(1) as f32 * f.size * f.leading).max(bb[3] - bb[1]);
            (f.size, [bb[0], bb[1], bb[0] + f.width.max(bb[2] - bb[0]), bb[1] + h])
        };
        let color = match &st.color {
            Some(Color::Rgb(r, g, bl)) => Some([*r, *g, *bl]),
            _ => None,
        };
        let fam = st.font_family.clone().unwrap_or_default().to_lowercase();
        let font = if ["times", "serif", "roman", "georgia"].iter().any(|k| fam.contains(k)) && !fam.contains("sans") { "Times New Roman" } else { "Arial" };
        let center = matches!(tdcat_pdf::layout::detect_alignment(&b.lines, &bb), tdcat_pdf::layout::Align::Center);
        out.push(BoxText { bbox, rich, size, bold: st.bold, italic: st.italic, color, font: font.into(), center });
    }
    out
}

fn pages(doc: &Document) -> impl Iterator<Item = &Part> {
    doc.parts.iter().filter(|p| p.kind == PartKind::Page)
}

fn png_of(img: image::RgbaImage) -> Result<Vec<u8>> {
    let mut c = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::DynamicImage::ImageRgba8(img).to_rgb8()).write_to(&mut c, image::ImageFormat::Png)?;
    Ok(c.into_inner())
}

/// Text-free page backgrounds rendered from the original PDF.
fn backgrounds(engine: &PdfEngine, original: &[u8], doc: &Document, dpi: f32) -> Result<Vec<Vec<u8>>> {
    let stripped = engine.strip_text(original)?;
    let mut v = vec![];
    for (i, p) in pages(doc).enumerate() {
        let w = p.width.unwrap_or(595.0);
        let h = p.height.unwrap_or(842.0);
        v.push(png_of(engine.render_region(&stripped, i, [0.0, 0.0, w, h], dpi)?)?);
    }
    Ok(v)
}

fn hex(c: &Option<[u8; 3]>) -> String {
    c.map(|[r, g, b]| format!("{r:02X}{g:02X}{b:02X}")).unwrap_or_else(|| "000000".into())
}

/// Fixed DOCX: each page is a section of the original size with a background image and
/// anchored text boxes.
pub fn render_docx_fixed(doc: &Document, engine: &PdfEngine, original: &[u8], fonts: &FontSet) -> Result<Vec<u8>> {
    if doc.kind != DocKind::Pdf {
        bail!("fixed DOCX is built from a PDF IR");
    }
    let emu = |pt: f32| (pt * 12700.0).round() as i64;
    let tw = |pt: f32| (pt * 20.0).round() as i64;
    let bgs = backgrounds(engine, original, doc, 150.0)?;
    let mut body = String::new();
    let mut rels = String::new();
    let mut media = vec![];
    let mut id = 1;
    for (pi, part) in pages(doc).enumerate() {
        let (w, h) = (part.width.unwrap_or(595.0), part.height.unwrap_or(842.0));
        let rid = format!("rIdBg{pi}");
        rels.push_str(&format!(
            "<Relationship Id=\"{rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/page{pi}.png\"/>"
        ));
        media.push((format!("word/media/page{pi}.png"), bgs[pi].clone()));
        let mut anchors = format!(
            "<w:r><w:drawing><wp:anchor distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\" simplePos=\"0\" relativeHeight=\"1\" behindDoc=\"1\" locked=\"1\" layoutInCell=\"1\" allowOverlap=\"1\"><wp:simplePos x=\"0\" y=\"0\"/><wp:positionH relativeFrom=\"page\"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom=\"page\"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/><wp:wrapNone/><wp:docPr id=\"{id}\" name=\"Page {n}\"/><wp:cNvGraphicFramePr/><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:pic><pic:nvPicPr><pic:cNvPr id=\"{id}\" name=\"page{pi}.png\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"{rid}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>",
            cx = emu(w),
            cy = emu(h),
            n = pi + 1
        );
        id += 1;
        for (k, bx) in page_boxes(doc, part, fonts).into_iter().enumerate() {
            let [x0, y0, x1, y1] = bx.bbox;
            let grow = 1.04;
            let (bw, bh) = (emu(x1 - x0 + 4.0), emu((y1 - y0) * grow + 4.0));
            let mut rpr = format!(
                "<w:rFonts w:ascii=\"{0}\" w:hAnsi=\"{0}\" w:cs=\"{0}\"/><w:color w:val=\"{1}\"/><w:sz w:val=\"{2}\"/>",
                bx.font,
                hex(&bx.color),
                (bx.size * 2.0).round() as i32
            );
            if bx.bold {
                rpr.insert_str(0, "<w:b/>");
            }
            if bx.italic {
                rpr.insert_str(0, "<w:i/>");
            }
            let jc = if bx.center { "<w:jc w:val=\"center\"/>" } else { "" };
            anchors.push_str(&format!(
                "<w:r><w:drawing><wp:anchor distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\" simplePos=\"0\" relativeHeight=\"{rh}\" behindDoc=\"0\" locked=\"0\" layoutInCell=\"1\" allowOverlap=\"1\"><wp:simplePos x=\"0\" y=\"0\"/><wp:positionH relativeFrom=\"page\"><wp:posOffset>{px}</wp:posOffset></wp:positionH><wp:positionV relativeFrom=\"page\"><wp:posOffset>{py}</wp:posOffset></wp:positionV><wp:extent cx=\"{bw}\" cy=\"{bh}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/><wp:wrapNone/><wp:docPr id=\"{id}\" name=\"Text {pi}.{k}\"/><wp:cNvGraphicFramePr/><a:graphic><a:graphicData uri=\"http://schemas.microsoft.com/office/word/2010/wordprocessingShape\"><wps:wsp><wps:cNvSpPr txBox=\"1\"/><wps:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{bw}\" cy=\"{bh}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/><a:ln><a:noFill/></a:ln></wps:spPr><wps:txbx><w:txbxContent><w:p><w:pPr><w:spacing w:after=\"0\" w:line=\"{line}\" w:lineRule=\"auto\"/>{jc}</w:pPr>{runs}</w:p></w:txbxContent></wps:txbx><wps:bodyPr rot=\"0\" vert=\"horz\" wrap=\"square\" lIns=\"0\" tIns=\"0\" rIns=\"0\" bIns=\"0\" anchor=\"t\"><a:noAutofit/></wps:bodyPr></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>",
                rh = 10 + k,
                px = emu(x0 - 2.0),
                py = emu(y0 - 2.0),
                line = 240,
                runs = runs(&bx.rich, &rpr)
            ));
            id += 1;
        }
        let last = pi + 1 == pages(doc).count();
        let sect = format!(
            "<w:sectPr><w:pgSz w:w=\"{}\" w:h=\"{}\"/><w:pgMar w:top=\"0\" w:right=\"0\" w:bottom=\"0\" w:left=\"0\" w:header=\"0\" w:footer=\"0\" w:gutter=\"0\"/></w:sectPr>",
            tw(w),
            tw(h)
        );
        if last {
            body.push_str(&format!("<w:p>{anchors}</w:p>{sect}"));
        } else {
            body.push_str(&format!("<w:p><w:pPr>{sect}</w:pPr>{anchors}</w:p>"));
        }
    }
    let document = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:document {NS}><w:body>{body}</w:body></w:document>");
    let lang = lang_tag(&doc.tgt_lang);
    let mut parts: Vec<(String, Vec<u8>)> = vec![
        ("[Content_Types].xml".into(), crate::docx_flow::content_types(false, false).into_bytes()),
        ("_rels/.rels".into(), ROOT_RELS.as_bytes().to_vec()),
        ("docProps/core.xml".into(), core_xml(&doc.src, &lang).into_bytes()),
        ("word/document.xml".into(), document.into_bytes()),
        ("word/styles.xml".into(), crate::docx_flow::styles_xml("Arial", 10.0, &lang, false).into_bytes()),
        ("word/numbering.xml".into(), b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><w:numbering xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"/>".to_vec()),
        (
            "word/_rels/document.xml.rels".into(),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rIdStyles\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/><Relationship Id=\"rIdNum\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering\" Target=\"numbering.xml\"/>{rels}</Relationships>").into_bytes(),
        ),
    ];
    parts.extend(media);
    zip_parts(&parts)
}

/// Fixed PPTX: one slide per page, background picture + text boxes.
pub fn render_pptx_fixed(doc: &Document, engine: &PdfEngine, original: &[u8], fonts: &FontSet) -> Result<Vec<u8>> {
    if doc.kind != DocKind::Pdf {
        bail!("fixed PPTX is built from a PDF IR");
    }
    let emu = |pt: f32| (pt * 12700.0).round() as i64;
    let bgs = backgrounds(engine, original, doc, 150.0)?;
    let first = pages(doc).next();
    let (w0, h0) = (first.and_then(|p| p.width).unwrap_or(595.0), first.and_then(|p| p.height).unwrap_or(842.0));
    let lang = lang_tag(&doc.tgt_lang);
    let mut parts: Vec<(String, Vec<u8>)> = vec![];
    let mut sld_ids = String::new();
    let mut pres_rels = String::from("<Relationship Id=\"rIdMaster\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"slideMasters/slideMaster1.xml\"/><Relationship Id=\"rIdTheme\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme\" Target=\"theme/theme1.xml\"/>");
    let mut ct_slides = String::new();
    for (pi, part) in pages(doc).enumerate() {
        let n = pi + 1;
        let (w, h) = (part.width.unwrap_or(w0), part.height.unwrap_or(h0));
        let mut shapes = format!(
            "<p:pic><p:nvPicPr><p:cNvPr id=\"2\" name=\"Page\"/><p:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed=\"rIdBg\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr></p:pic>",
            emu(w),
            emu(h)
        );
        for (k, bx) in page_boxes(doc, part, fonts).into_iter().enumerate() {
            let [x0, y0, x1, y1] = bx.bbox;
            let mut text = String::new();
            for it in tdcat_segment::parse(&bx.rich.markup) {
                if let tdcat_segment::Inline::Text(t) = it {
                    text.push_str(&t);
                }
            }
            let attrs = format!(
                "lang=\"{lang}\" sz=\"{}\"{}{} dirty=\"0\"",
                (bx.size * 100.0).round() as i32,
                if bx.bold { " b=\"1\"" } else { "" },
                if bx.italic { " i=\"1\"" } else { "" }
            );
            shapes.push_str(&format!(
                "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"Text {k}\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"{}\" y=\"{}\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody><a:bodyPr wrap=\"square\" lIns=\"0\" tIns=\"0\" rIns=\"0\" bIns=\"0\"><a:normAutofit/></a:bodyPr><a:lstStyle/><a:p><a:pPr algn=\"{}\"/><a:r><a:rPr {attrs}><a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill><a:latin typeface=\"{}\"/><a:cs typeface=\"{}\"/></a:rPr><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp>",
                emu(x0 - 2.0),
                emu(y0 - 2.0),
                emu(x1 - x0 + 4.0),
                emu((y1 - y0) * 1.04 + 4.0),
                if bx.center { "ctr" } else { "l" },
                hex(&bx.color),
                bx.font,
                bx.font,
                x(&text),
                id = 10 + k
            ));
        }
        let slide = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sld {PNS}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"
        );
        parts.push((format!("ppt/slides/slide{n}.xml"), slide.into_bytes()));
        parts.push((
            format!("ppt/slides/_rels/slide{n}.xml.rels"),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rIdLayout\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/><Relationship Id=\"rIdBg\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"../media/page{n}.png\"/></Relationships>").into_bytes(),
        ));
        parts.push((format!("ppt/media/page{n}.png"), bgs[pi].clone()));
        sld_ids.push_str(&format!("<p:sldId id=\"{}\" r:id=\"rIdS{n}\"/>", 255 + n));
        pres_rels.push_str(&format!(
            "<Relationship Id=\"rIdS{n}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{n}.xml\"/>"
        ));
        ct_slides.push_str(&format!(
            "<Override PartName=\"/ppt/slides/slide{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>"
        ));
    }
    let presentation = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:presentation {PNS}><p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rIdMaster\"/></p:sldMasterIdLst><p:sldIdLst>{sld_ids}</p:sldIdLst><p:sldSz cx=\"{}\" cy=\"{}\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/></p:presentation>",
        emu(w0),
        emu(h0)
    );
    parts.push(("ppt/presentation.xml".into(), presentation.into_bytes()));
    parts.push((
        "ppt/_rels/presentation.xml.rels".into(),
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{pres_rels}</Relationships>").into_bytes(),
    ));
    parts.push(("ppt/slideMasters/slideMaster1.xml".into(), format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldMaster {PNS}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld><p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/><p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rIdL1\"/></p:sldLayoutIdLst></p:sldMaster>").into_bytes()));
    parts.push(("ppt/slideMasters/_rels/slideMaster1.xml.rels".into(), b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rIdL1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/><Relationship Id=\"rIdT\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme\" Target=\"../theme/theme1.xml\"/></Relationships>".to_vec()));
    parts.push(("ppt/slideLayouts/slideLayout1.xml".into(), format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldLayout {PNS} type=\"blank\"><p:cSld name=\"Blank\"><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>").into_bytes()));
    parts.push(("ppt/slideLayouts/_rels/slideLayout1.xml.rels".into(), b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rIdM\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/></Relationships>".to_vec()));
    parts.push(("ppt/theme/theme1.xml".into(), THEME.as_bytes().to_vec()));
    parts.push(("docProps/core.xml".into(), core_xml(&doc.src, &lang).into_bytes()));
    parts.push(("_rels/.rels".into(), b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"ppt/presentation.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>".to_vec()));
    let ct = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Default Extension=\"png\" ContentType=\"image/png\"/><Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/><Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/><Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/><Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>{ct_slides}</Types>"
    );
    parts.insert(0, ("[Content_Types].xml".into(), ct.into_bytes()));
    zip_parts(&parts)
}

const PNS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;

const THEME: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="td.cat"><a:themeElements><a:clrScheme name="td.cat"><a:dk1><a:srgbClr val="141414"/></a:dk1><a:lt1><a:srgbClr val="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="444444"/></a:dk2><a:lt2><a:srgbClr val="F5F3EE"/></a:lt2><a:accent1><a:srgbClr val="1E3A5F"/></a:accent1><a:accent2><a:srgbClr val="9E7018"/></a:accent2><a:accent3><a:srgbClr val="2E5E3E"/></a:accent3><a:accent4><a:srgbClr val="8C2424"/></a:accent4><a:accent5><a:srgbClr val="787570"/></a:accent5><a:accent6><a:srgbClr val="C9962E"/></a:accent6><a:hlink><a:srgbClr val="1E3A5F"/></a:hlink><a:folHlink><a:srgbClr val="787570"/></a:folHlink></a:clrScheme><a:fontScheme name="td.cat"><a:majorFont><a:latin typeface="Arial"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Arial"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="td.cat"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w="6350"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="12700"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#;
