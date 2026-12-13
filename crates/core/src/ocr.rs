//! OCR for scanned pages (concept, layer 4): Windows built-in OCR (Windows.Media.Ocr),
//! Tesseract (if installed) or a vision model of the chosen provider. Recognised lines
//! become ordinary IR blocks; the overlay paints the sampled background over the scanned
//! text and typesets the translation; `pdf-ocr` adds an invisible text layer instead.

use crate::pdf::{self, OcrText, PdfEngine};
use crate::{Project, Settings};
use anyhow::{anyhow, bail, Result};
use std::path::PathBuf;
use std::process::Command;

pub const BACKENDS: &[&str] = &["auto", "paddle", "paddle-vlm", "windows", "tesseract", "vision", "off"];

/// Backends usable on this machine, best first (PaddleOCR-VL when its server answers).
pub fn available_with(settings: &Settings) -> Vec<&'static str> {
    let mut v = vec![];
    if crate::paddle::reachable(&settings.paddle_url) {
        v.push("paddle");
    } else if crate::paddle::reachable(&settings.paddle_vlm_url) && (cfg!(windows) || tesseract_path().is_some()) {
        v.push("paddle-vlm");
    }
    v.extend(available());
    v
}

/// Local backends, best first.
pub fn available() -> Vec<&'static str> {
    let mut v = vec![];
    if cfg!(windows) {
        v.push("windows");
    }
    if tesseract_path().is_some() {
        v.push("tesseract");
    }
    v.push("vision");
    v
}

fn tesseract_path() -> Option<PathBuf> {
    let mut cands = vec![PathBuf::from("tesseract")];
    if cfg!(windows) {
        cands.push(PathBuf::from(r"C:\Program Files\Tesseract-OCR\tesseract.exe"));
        cands.push(PathBuf::from(r"C:\Program Files (x86)\Tesseract-OCR\tesseract.exe"));
    }
    cands.into_iter().find(|c| Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false))
}

fn tess_lang(code: &str) -> &'static str {
    match code.split(['-', '_']).next().unwrap_or("") {
        "uk" => "ukr",
        "en" => "eng",
        "de" => "deu",
        "pl" => "pol",
        "fr" => "fra",
        "es" => "spa",
        "it" => "ita",
        "ru" => "rus",
        _ => "eng",
    }
}

/// Tesseract TSV → lines (pixels).
fn tesseract(png: &[u8], lang: &str) -> Result<Vec<OcrText>> {
    let exe = tesseract_path().ok_or_else(|| anyhow!("tesseract not found"))?;
    let installed = Command::new(&exe).arg("--list-langs").output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    let mut langs: Vec<&str> = vec![tess_lang(lang)];
    if tess_lang(lang) != "eng" {
        langs.push("eng");
    }
    langs.retain(|l| installed.lines().any(|x| x.trim() == *l));
    if langs.is_empty() {
        langs.push("eng");
    }
    let tmp = std::env::temp_dir().join(format!("tdcat-ocr-{}-{}.png", std::process::id(), sha_short(png)));
    std::fs::write(&tmp, png)?;
    let out = Command::new(&exe).arg(&tmp).arg("stdout").args(["-l", &langs.join("+"), "--psm", "3", "tsv"]).output()?;
    let _ = std::fs::remove_file(&tmp);
    if !out.status.success() {
        bail!("tesseract: {}", String::from_utf8_lossy(&out.stderr));
    }
    // level page_num block_num par_num line_num word_num left top width height conf text
    let mut lines: std::collections::BTreeMap<(u32, u32, u32), Vec<(String, [f32; 4], f32)>> = Default::default();
    for row in String::from_utf8_lossy(&out.stdout).lines().skip(1) {
        let c: Vec<&str> = row.split('\t').collect();
        if c.len() < 12 || c[0] != "5" {
            continue;
        }
        let text = c[11].trim();
        let conf: f32 = c[10].parse().unwrap_or(-1.0);
        if text.is_empty() || conf < 0.0 {
            continue;
        }
        let n = |i: usize| c[i].parse::<f32>().unwrap_or(0.0);
        let (l, t, w, h) = (n(6), n(7), n(8), n(9));
        let key = (c[2].parse().unwrap_or(0), c[3].parse().unwrap_or(0), c[4].parse().unwrap_or(0));
        lines.entry(key).or_default().push((text.to_string(), [l, t, l + w, t + h], conf / 100.0));
    }
    // Tesseract sometimes joins neighbouring columns into one line: split at wide gaps.
    let mut out_lines = vec![];
    for mut words in lines.into_values() {
        words.sort_by(|a, b| a.1[0].partial_cmp(&b.1[0]).unwrap());
        let height = words.iter().map(|w| w.1[3] - w.1[1]).fold(0.0, f32::max).max(1.0);
        let mut cur: Vec<(String, [f32; 4], f32)> = vec![];
        let flush = |cur: &mut Vec<(String, [f32; 4], f32)>, out: &mut Vec<OcrText>| {
            if cur.is_empty() {
                return;
            }
            let text = cur.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(" ");
            let bbox =
                cur.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, w| [b[0].min(w.1[0]), b[1].min(w.1[1]), b[2].max(w.1[2]), b[3].max(w.1[3])]);
            let conf = cur.iter().map(|w| w.2).sum::<f32>() / cur.len() as f32;
            out.push(OcrText { text, bbox, conf });
            cur.clear();
        };
        for w in words {
            if let Some(last) = cur.last() {
                if w.1[0] - last.1[2] > height * 0.9 {
                    flush(&mut cur, &mut out_lines);
                }
            }
            cur.push(w);
        }
        flush(&mut cur, &mut out_lines);
    }
    Ok(out_lines)
}

fn sha_short(b: &[u8]) -> String {
    tdcat_ir::sha256_hex(b)[..12].to_string()
}

#[cfg(windows)]
fn windows_ocr(png: &[u8], lang: &str) -> Result<Vec<OcrText>> {
    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::{FileAccessMode, StorageFile};

    let tmp = std::env::temp_dir().join(format!("tdcat-ocr-{}-{}.png", std::process::id(), sha_short(png)));
    std::fs::write(&tmp, png)?;
    let run = || -> windows::core::Result<Vec<OcrText>> {
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(tmp.to_string_lossy().as_ref()))?.get()?;
        let stream = file.OpenAsync(FileAccessMode::Read)?.get()?;
        let decoder = BitmapDecoder::CreateAsync(&stream)?.get()?;
        let bitmap = decoder.GetSoftwareBitmapAsync()?.get()?;
        let tag = match lang.split(['-', '_']).next().unwrap_or("") {
            "uk" => "uk-UA",
            "en" => "en-US",
            "de" => "de-DE",
            "pl" => "pl-PL",
            "fr" => "fr-FR",
            _ => "en-US",
        };
        let by_lang = Language::CreateLanguage(&HSTRING::from(tag))
            .ok()
            .filter(|l| OcrEngine::IsLanguageSupported(l).unwrap_or(false))
            .and_then(|l| OcrEngine::TryCreateFromLanguage(&l).ok());
        let engine = match by_lang {
            Some(e) => e,
            None => OcrEngine::TryCreateFromUserProfileLanguages()?,
        };
        let result = engine.RecognizeAsync(&bitmap)?.get()?;
        let mut out = vec![];
        let lines = result.Lines()?;
        for i in 0..lines.Size()? {
            let line = lines.GetAt(i)?;
            let words = line.Words()?;
            let mut bbox = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
            for j in 0..words.Size()? {
                let r = words.GetAt(j)?.BoundingRect()?;
                bbox = [bbox[0].min(r.X), bbox[1].min(r.Y), bbox[2].max(r.X + r.Width), bbox[3].max(r.Y + r.Height)];
            }
            let text = line.Text()?.to_string_lossy();
            if !text.trim().is_empty() && bbox[0] < f32::MAX {
                out.push(OcrText { text, bbox, conf: 0.9 });
            }
        }
        Ok(out)
    };
    let r = run();
    let _ = std::fs::remove_file(&tmp);
    r.map_err(|e| anyhow!("Windows OCR: {e} (install the OCR language pack: Settings → Time & language → Language)"))
}

#[cfg(not(windows))]
fn windows_ocr(_png: &[u8], _lang: &str) -> Result<Vec<OcrText>> {
    bail!("Windows OCR is available on Windows only")
}

/// Recognise one page image. Returns lines in pixels and the backend used.
pub fn recognize(png: &[u8], w: u32, h: u32, lang: &str, backend: &str, settings: &Settings) -> Result<(Vec<OcrText>, &'static str)> {
    let order: Vec<&'static str> = match backend {
        "auto" | "" => available(),
        "windows" => vec!["windows"],
        "tesseract" => vec!["tesseract"],
        "vision" => vec!["vision"],
        other => bail!("unknown OCR backend {other}; one of {}", BACKENDS.join(", ")),
    };
    let mut last = anyhow!("no OCR backend available");
    for b in order {
        let r = match b {
            "windows" => windows_ocr(png, lang),
            "tesseract" => tesseract(png, lang),
            _ => tdcat_providers::vision_ocr(&settings.provider, png, w, h, lang)
                .map(|v| v.into_iter().map(|l| OcrText { text: l.text, bbox: l.bbox, conf: l.conf }).collect()),
        };
        match r {
            Ok(v) if !v.is_empty() => return Ok((v, b)),
            Ok(_) => last = anyhow!("{b}: no text recognised"),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// OCR every scanned page of a PDF project (pages without a text layer and mostly image).
/// Returns `(pages, blocks)` added.
pub fn ocr_project(p: &mut Project, engine: &PdfEngine, backend: &str, settings: &Settings, mut progress: impl FnMut(usize, usize)) -> Result<(usize, usize)> {
    if backend == "off" {
        return Ok((0, 0));
    }
    let scans: Vec<usize> = p
        .doc
        .meta
        .iter()
        .filter(|(k, v)| k.ends_with(":scan") && v.as_str() == "true")
        .filter_map(|(k, _)| k.split(':').nth(1)?.parse().ok())
        .filter(|n: &usize| !p.doc.meta.contains_key(&format!("page:{n}:ocr")))
        .collect();
    let dpi = 300.0;
    let (mut pages, mut blocks) = (0, 0);
    // probe the PaddleOCR-VL servers once, not per page
    let auto_order = if matches!(backend, "auto" | "") && !scans.is_empty() { available_with(settings) } else { vec![] };
    for (i, pno) in scans.iter().enumerate() {
        progress(i, scans.len());
        let part = p.doc.parts.iter().find(|x| x.name == format!("page:{pno}")).ok_or_else(|| anyhow!("page {pno}"))?;
        let (w, h) = (part.width.unwrap_or(595.0), part.height.unwrap_or(842.0));
        let img = engine.render_region(&p.original, *pno, [0.0, 0.0, w, h], dpi)?;
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img.clone()).write_to(&mut png, image::ImageFormat::Png)?;
        let k = 72.0 / dpi;
        let order: Vec<&'static str> = match backend {
            "auto" | "" => auto_order.clone(),
            "paddle" => vec!["paddle"],
            "paddle-vlm" => vec!["paddle-vlm"],
            "windows" => vec!["windows"],
            "tesseract" => vec!["tesseract"],
            "vision" => vec!["vision"],
            other => bail!("unknown OCR backend {other}; one of {}", BACKENDS.join(", ")),
        };
        let mut done = false;
        let mut last = anyhow!("no OCR backend available");
        for b in order {
            match b {
                "paddle" => match crate::paddle::layout_parsing(&settings.paddle_url, png.get_ref()) {
                    Ok(raw) if !raw.is_empty() => {
                        let regions = crate::paddle::to_layout_regions(raw, k);
                        blocks += pdf::add_layout_blocks(&mut p.doc, *pno, &regions, &img, dpi, "PaddleOCR-VL-1.8");
                        done = true;
                    }
                    Ok(_) => last = anyhow!("PaddleOCR-VL: no regions"),
                    Err(e) => last = e,
                },
                "paddle-vlm" => {
                    // boxes from a local engine, text from PaddleOCR-VL per block
                    let local: Vec<&str> = available().into_iter().filter(|x| *x == "windows" || *x == "tesseract").collect();
                    let Some((lines, _)) = local.iter().find_map(|l| recognize(png.get_ref(), img.width(), img.height(), &p.doc.src_lang, l, settings).ok())
                    else {
                        last = anyhow!("paddle-vlm needs Windows OCR or Tesseract to find text boxes");
                        continue;
                    };
                    let pt: Vec<OcrText> = lines
                        .into_iter()
                        .map(|l| OcrText { text: l.text, bbox: [l.bbox[0] * k, l.bbox[1] * k, l.bbox[2] * k, l.bbox[3] * k], conf: l.conf })
                        .collect();
                    let part_idx = p.doc.parts.iter().position(|x| x.name == format!("page:{pno}")).unwrap();
                    let before = p.doc.parts[part_idx].blocks.len();
                    blocks += pdf::add_ocr_blocks(&mut p.doc, *pno, &pt, &img, dpi, "PaddleOCR-VL-1.8 (recogniser)");
                    for b in p.doc.parts[part_idx].blocks[before..].iter_mut() {
                        let Some(bb) = b.bbox else { continue };
                        let pad = 3.0;
                        let px = |v: f32| (v / k).max(0.0) as u32;
                        let (x0, y0) = (px(bb[0] - pad).min(img.width() - 1), px(bb[1] - pad).min(img.height() - 1));
                        let (x1, y1) = (px(bb[2] + pad).min(img.width()), px(bb[3] + pad).min(img.height()));
                        let crop = image::imageops::crop_imm(&img, x0, y0, (x1 - x0).max(1), (y1 - y0).max(1)).to_image();
                        let mut c = std::io::Cursor::new(Vec::new());
                        if image::DynamicImage::ImageRgba8(crop).write_to(&mut c, image::ImageFormat::Png).is_err() {
                            continue;
                        }
                        match crate::paddle::vlm_read(&settings.paddle_vlm_url, &settings.paddle_vlm_model, c.get_ref(), "OCR:") {
                            Ok(t) if t.chars().any(|ch| ch.is_alphanumeric()) => pdf::set_block_source(b, &t.replace('\n', " ")),
                            Ok(_) => {}
                            Err(e) => {
                                last = e;
                                break;
                            }
                        }
                    }
                    done = true;
                }
                _ => match recognize(png.get_ref(), img.width(), img.height(), &p.doc.src_lang, b, settings) {
                    Ok((lines, used)) => {
                        let pt: Vec<OcrText> = lines
                            .into_iter()
                            .map(|l| OcrText { text: l.text, bbox: [l.bbox[0] * k, l.bbox[1] * k, l.bbox[2] * k, l.bbox[3] * k], conf: l.conf })
                            .collect();
                        blocks += pdf::add_ocr_blocks(&mut p.doc, *pno, &pt, &img, dpi, used);
                        done = true;
                    }
                    Err(e) => last = e,
                },
            }
            if done {
                break;
            }
        }
        if !done {
            return Err(last);
        }
        pages += 1;
    }
    progress(scans.len(), scans.len());
    pdf::classify_ocr_bands(&mut p.doc);
    Ok((pages, blocks))
}
