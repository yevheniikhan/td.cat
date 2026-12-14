//! End-to-end: fixture → IR → TM → provider → assemble → QA → re-parse.

use std::path::PathBuf;
use tdcat_core::{self as core, pdf::PdfEngine, store::Store, Project, Settings, TranslateOptions};
use tdcat_ir::*;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name)
}

fn run(name: &str, provider: &str) -> Option<(Project, PathBuf, tdcat_core::qa::Report)> {
    let src = fixture(name);
    let engine = PdfEngine::load(None).ok();
    if DocKind::from_path(&src) == Some(DocKind::Pdf) && engine.is_none() {
        eprintln!("skipping {name}: no PDFium");
        return None;
    }
    let dir = tempdir();
    let work = dir.join(name);
    std::fs::copy(&src, &work).unwrap();
    let settings = Settings { provider: tdcat_providers::ProviderConfig::parse_spec(provider), ..Default::default() };
    let store = Store::open_memory().unwrap();
    let mut p = Project::open(&work, engine.as_ref(), &settings).unwrap();
    let prov = tdcat_providers::build(&settings.provider).unwrap();
    let mut opts = TranslateOptions { protect_numbers: provider != "copy", ..Default::default() };
    let st = core::translate(&mut p, prov.as_ref(), &mut opts).unwrap();
    assert_eq!(st.tag_problems, 0, "{name}: provider kept tags");
    let out = core::assemble(&p, None, engine.as_ref(), &settings).unwrap();
    let report = core::run_qa(&p, &out.layout, &[], &settings);
    p.commit(&store, "test").unwrap();
    Some((p, out.path, report))
}

fn tempdir() -> PathBuf {
    // unique per call: parallel tests may start within the same clock tick (Windows)
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "tdcat-test-{}-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn docx_pseudo_roundtrip() {
    let Some((p, out, report)) = run("forestry_report.docx", "pseudo") else { return };
    assert!(report.passed(), "{:#?}", report.issues);
    let again = tdcat_core::ooxml::parse(&std::fs::read(out).unwrap(), "x.docx", DocKind::Docx).unwrap();
    assert_eq!(again.parts.len(), p.doc.parts.len());
    let text: String = again.segments().map(|s| s.source.clone()).collect();
    assert!(text.contains("Ẃé") || text.contains("çömpütéd"), "pseudo text written back");
    assert!(text.contains("NДVI"), "{text}");
}

#[test]
fn pptx_copy_is_lossless() {
    let Some((p, out, report)) = run("forest_slides.pptx", "copy") else { return };
    assert!(report.passed());
    let again = tdcat_core::ooxml::parse(&std::fs::read(out).unwrap(), "x.pptx", DocKind::Pptx).unwrap();
    let a: Vec<String> = p.doc.segments().map(|s| s.source.clone()).collect();
    let b: Vec<String> = again.segments().map(|s| s.source.clone()).collect();
    assert_eq!(a, b, "copying the source must reproduce the same segments");
}

#[test]
fn pdf_pseudo_overlay_passes_gates() {
    let Some((_, out, report)) = run("forest_brochure.pdf", "pseudo") else { return };
    assert!(out.exists());
    for g in ["tags", "locked_blocks", "glyphs", "empty"] {
        assert_eq!(report.gates[g], "PASS", "{g}: {:#?}", report.issues);
    }
}

#[test]
fn xliff_roundtrip_with_reference() {
    let src = fixture("forestry_report.docx");
    let settings = Settings::default();
    let mut p = Project::open(&src, None, &settings).unwrap();
    let x = tdcat_core::cat::export_xliff2(&p.doc);
    // fill one target like a CAT tool would
    let first = p.doc.translatable().next().unwrap().1.clone();
    let filled = x.replacen(&format!("<segment id=\"{}\" state=\"initial\">", first.id), &format!("<segment id=\"{}\" state=\"reviewed\">", first.id), 1);
    let src_xml = format!("<source>{}</source>", tdcat_core::cat::to_xliff2_inline(&first.source));
    let filled = filled.replacen(&src_xml, &format!("{src_xml}<target>Зміна лісового покриву в Київській області</target>"), 1);
    let r = tdcat_core::cat::import_xliff2(&mut p.doc, &filled).unwrap();
    assert_eq!(r.updated, 1);
    assert_eq!(p.doc.segment_mut(&first.id).unwrap().status, SegStatus::Reviewed);
}

#[test]
fn three_outputs_from_one_ir() {
    // Mode A (Typst reflow), DOCX flow/fixed, PPTX fixed and raster pages from one translated IR.
    let Some((p, out, _)) = run("forest_brochure.pdf", "pseudo") else { return };
    let engine = PdfEngine::load(None).ok();
    let settings = Settings::default();
    let dir = out.parent().unwrap();
    for (fmt, magic) in [("pdf-a", &b"%PDF"[..]), ("docx", b"PK"), ("docx-fixed", b"PK"), ("pptx-fixed", b"PK"), ("typ", b"#set")] {
        let path = dir.join(format!("out-{fmt}.bin"));
        let files = core::export_as(&p, fmt, &path, engine.as_ref(), &settings, 72.0).unwrap();
        let bytes = std::fs::read(&files[0]).unwrap();
        assert!(bytes.starts_with(magic), "{fmt}");
    }
    // Mode A keeps every translated paragraph and reflows into a valid PDF.
    let r = core::rebuild_pdf(&p, engine.as_ref(), &settings).unwrap();
    assert!(r.pages >= 1);
    assert!(r.typst.contains("lang: \"uk\""));
    let reparsed = engine.as_ref().unwrap().parse(&r.pdf, "a.pdf").unwrap();
    let text: String = reparsed.segments().map(|s| tdcat_segment::plain_text(&s.source)).collect::<Vec<_>>().join(" ");
    assert!(text.contains("ЇЄЖ"), "translated text present: {text}");
    let pngs = core::export_as(&p, "png", &dir.join("page.png"), engine.as_ref(), &settings, 50.0).unwrap();
    assert_eq!(pngs.len(), 2);
}

#[test]
fn rebuild_without_translation() {
    // Mode A of the original text: no provider, no targets; the output keeps the English text.
    let Ok(engine) = PdfEngine::load(None) else { return };
    let dir = tempdir();
    let src = dir.join("brochure.pdf");
    std::fs::copy(fixture("forest_brochure.pdf"), &src).unwrap();
    let settings = Settings::default();
    let p = Project::open(&src, Some(&engine), &settings).unwrap();
    assert!(p.doc.segments().all(|s| s.target.is_none()));
    let out = dir.join("brochure.en.pdf");
    let files = core::export_source(&p, "pdf-a", &out, Some(&engine), &settings, 72.0).unwrap();
    let re = engine.parse(&std::fs::read(&files[0]).unwrap(), "x.pdf").unwrap();
    let text: String = re.segments().map(|s| tdcat_segment::plain_text(&s.source)).collect::<Vec<_>>().join(" ");
    assert!(text.contains("Forests and people"), "{text}");
    let docx = core::export_source(&p, "docx", &dir.join("b.docx"), Some(&engine), &settings, 72.0).unwrap();
    assert!(std::fs::read(&docx[0]).unwrap().starts_with(b"PK"));
}

#[test]
fn rebuild_is_complete_and_reproducible() {
    // The main workflow on every fixture: all text present in order, figures kept, no overflow,
    // and two independent rebuilds give byte-identical PDFs.
    let Ok(engine) = PdfEngine::load(None) else { return };
    let settings = Settings::default();
    for name in ["forest_brochure.pdf", "forestry_report.docx", "forest_slides.pptx"] {
        let dir = tempdir();
        let src = dir.join(name);
        std::fs::copy(fixture(name), &src).unwrap();
        let p = Project::open(&src, Some(&engine), &settings).unwrap();
        let a = core::rebuild_checked(&p, &engine, &settings, false).unwrap();
        let c = &a.check;
        assert_eq!(c.status, "PASS", "{name}: {:?}", c.issues);
        assert!(c.coverage > 0.999 && c.order > 0.999, "{name}: {} {}", c.coverage, c.order);
        assert!(c.reproducible, "{name}");
        assert!(c.fonts.iter().all(|f| f.starts_with("PT ") || f.contains("DejaVu") || f.contains("Computer")), "{name}: {:?}", c.fonts);
        let b = core::rebuild_checked(&Project::open(&src, Some(&engine), &settings).unwrap(), &engine, &settings, false).unwrap();
        assert_eq!(a.check.sha256, b.check.sha256, "{name}: separate runs differ");
        assert!(a.report_html.contains("PASS"));
    }
}
