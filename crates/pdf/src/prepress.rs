//! Prepress (concept, layer 16): preflight report, bleed boxes, and CMYK / PDF/X conversion
//! through Ghostscript when it is installed.

use crate::PdfEngine;
use anyhow::{anyhow, bail, Result};
use lopdf::{Document as Lo, Object};
use pdfium_render::prelude::*;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Preflight {
    pub pages: usize,
    /// Page sizes in mm (rounded), deduplicated.
    pub page_sizes_mm: Vec<(u32, u32)>,
    pub fonts_embedded: Vec<String>,
    pub fonts_not_embedded: Vec<String>,
    /// `(page, effective dpi)` of images below 150 dpi.
    pub low_res_images: Vec<(usize, u32)>,
    pub colour_spaces: Vec<String>,
    pub has_trim_box: bool,
    pub has_bleed_box: bool,
    pub output_intent: bool,
    pub issues: Vec<String>,
}

fn name_of(o: &Object) -> Option<String> {
    match o {
        Object::Name(n) => Some(String::from_utf8_lossy(n).into_owned()),
        _ => None,
    }
}

/// Inspect a PDF for print readiness.
pub fn preflight(engine: &PdfEngine, bytes: &[u8]) -> Result<Preflight> {
    let lo = Lo::load_mem(bytes)?;
    let mut r = Preflight::default();
    let mut emb = std::collections::BTreeSet::new();
    let mut not = std::collections::BTreeSet::new();
    let mut cs = std::collections::BTreeSet::new();
    for (_, obj) in lo.objects.iter() {
        let Ok(d) = obj.as_dict().or_else(|_| obj.as_stream().map(|s| &s.dict)) else { continue };
        let ty = d.get(b"Type").ok().and_then(name_of).unwrap_or_default();
        if ty == "Font" {
            let sub = d.get(b"Subtype").ok().and_then(name_of).unwrap_or_default();
            if sub == "Type0" {
                continue; // descendant carries the descriptor
            }
            let base = d.get(b"BaseFont").ok().and_then(name_of).unwrap_or_else(|| "?".into());
            let desc = d.get(b"FontDescriptor").ok().and_then(|o| lo.dereference(o).ok()).and_then(|(_, o)| o.as_dict().ok());
            let embedded = desc.map_or(false, |fd| fd.has(b"FontFile") || fd.has(b"FontFile2") || fd.has(b"FontFile3"));
            if embedded {
                emb.insert(base);
            } else {
                not.insert(base);
            }
        }
        if let Ok(c) = d.get(b"ColorSpace") {
            match c {
                Object::Name(_) => {
                    cs.insert(name_of(c).unwrap());
                }
                Object::Array(a) => {
                    if let Some(n) = a.first().and_then(name_of) {
                        cs.insert(n);
                    }
                }
                _ => {}
            }
        }
    }
    if let Ok(cat) = lo.catalog() {
        r.output_intent = cat.has(b"OutputIntents");
    }
    let pdf = engine.pdfium().load_pdf_from_byte_slice(bytes, None)?;
    r.pages = pdf.pages().len() as usize;
    let mut sizes = std::collections::BTreeSet::new();
    for (pi, page) in pdf.pages().iter().enumerate() {
        let mm = |p: f32| (p * 25.4 / 72.0).round() as u32;
        sizes.insert((mm(page.width().value), mm(page.height().value)));
        for obj in page.objects().iter() {
            if let Some(img) = obj.as_image_object() {
                if let (Ok(b), Ok(w)) = (obj.bounds(), img.width()) {
                    let shown_in = (b.right().value - b.left().value).abs() / 72.0;
                    if shown_in > 0.2 {
                        let dpi = (w as f32 / shown_in) as u32;
                        if dpi < 150 {
                            r.low_res_images.push((pi, dpi));
                        }
                    }
                }
            }
        }
    }
    for (_, pid) in lo.get_pages() {
        if let Ok(p) = lo.get_object(pid).and_then(|o| o.as_dict()) {
            r.has_trim_box |= p.has(b"TrimBox");
            r.has_bleed_box |= p.has(b"BleedBox");
        }
    }
    r.page_sizes_mm = sizes.into_iter().collect();
    r.fonts_embedded = emb.into_iter().collect();
    r.fonts_not_embedded = not.into_iter().collect();
    r.colour_spaces = cs.into_iter().collect();
    if !r.fonts_not_embedded.is_empty() {
        r.issues.push(format!("fonts not embedded: {}", r.fonts_not_embedded.join(", ")));
    }
    if !r.low_res_images.is_empty() {
        r.issues.push(format!("{} image(s) below 150 dpi", r.low_res_images.len()));
    }
    if r.colour_spaces.iter().any(|c| c == "DeviceRGB" || c == "ICCBased") && !r.colour_spaces.iter().any(|c| c == "DeviceCMYK") {
        r.issues.push("RGB colour only: convert to CMYK for offset print (pdf-x)".into());
    }
    if !r.has_bleed_box {
        r.issues.push("no bleed box (add bleed for print with --bleed)".into());
    }
    Ok(r)
}

/// Add bleed: enlarge every page by `mm` on each side; TrimBox = the former page, BleedBox = the new one.
pub fn add_bleed(bytes: &[u8], mm: f32) -> Result<Vec<u8>> {
    let mut lo = Lo::load_mem(bytes)?;
    let d = mm * 72.0 / 25.4;
    let pages: Vec<_> = lo.get_pages().into_values().collect();
    for pid in pages {
        let mb: Vec<f32> = {
            let page = lo.get_object(pid)?.as_dict()?;
            let mb = page.get(b"MediaBox").ok().and_then(|o| lo.dereference(o).ok()).and_then(|(_, o)| o.as_array().ok().cloned()).unwrap_or_default();
            mb.iter().filter_map(|o| o.as_float().ok().map(|f| f as f32).or_else(|| o.as_i64().ok().map(|i| i as f32))).collect()
        };
        if mb.len() != 4 {
            continue;
        }
        let arr = |v: [f32; 4]| Object::Array(v.iter().map(|x| Object::Real(*x as f64)).collect());
        let trim = [mb[0], mb[1], mb[2], mb[3]];
        let bleed = [mb[0] - d, mb[1] - d, mb[2] + d, mb[3] + d];
        let page = lo.get_object_mut(pid)?.as_dict_mut()?;
        page.set("TrimBox", arr(trim));
        page.set("BleedBox", arr(bleed));
        page.set("MediaBox", arr(bleed));
    }
    let mut out = vec![];
    lo.save_to(&mut out)?;
    Ok(out)
}

/// Ghostscript executable, if installed.
pub fn ghostscript() -> Option<PathBuf> {
    let mut c: Vec<PathBuf> = vec!["gs".into(), "gswin64c".into(), "gswin32c".into()];
    if cfg!(windows) {
        if let Ok(rd) = std::fs::read_dir(r"C:\Program Files\gs") {
            for e in rd.flatten() {
                c.push(e.path().join("bin").join("gswin64c.exe"));
            }
        }
    }
    c.into_iter().find(|p| Command::new(p).arg("--version").output().map(|o| o.status.success()).unwrap_or(false))
}

/// CMYK conversion with Ghostscript; `pdfx` = PDF/X-3 (needs an ICC output profile for strict
/// validation; Ghostscript's default CMYK profile is used).
pub fn to_cmyk(input: &Path, output: &Path, pdfx: bool) -> Result<()> {
    let gs = ghostscript().ok_or_else(|| anyhow!("Ghostscript not found: install it (https://ghostscript.com) for CMYK / PDF/X export"))?;
    let mut cmd = Command::new(gs);
    cmd.args([
        "-dBATCH",
        "-dNOPAUSE",
        "-dSAFER",
        "-sDEVICE=pdfwrite",
        "-dPDFSETTINGS=/prepress",
        "-sColorConversionStrategy=CMYK",
        "-sProcessColorModel=DeviceCMYK",
    ]);
    if pdfx {
        cmd.arg("-dPDFX=true");
    }
    cmd.arg(format!("-sOutputFile={}", output.display())).arg(input);
    let o = cmd.output()?;
    if !o.status.success() {
        bail!("Ghostscript: {}", String::from_utf8_lossy(&o.stderr));
    }
    Ok(())
}
