//! Verification of a rebuild: does the new PDF contain everything, in order, cleanly laid out,
//! and is it reproducible? Produces numbers, a list of problems and a visual side-by-side
//! report (original page | rebuilt page) for checking by eye.

use crate::pdf::PdfEngine;
use crate::rebuild::{self, Model};
use anyhow::Result;
use base64::Engine as _;
use pdfium_render::prelude::*;
use serde::Serialize;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Missing {
    pub kind: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RebuildCheck {
    /// `PASS` or `FAIL`
    pub status: String,
    /// Share of expected characters found in the output (0–1).
    pub coverage: f32,
    /// Share of expected items found in reading order (0–1).
    pub order: f32,
    pub expected_items: usize,
    pub missing: Vec<Missing>,
    pub out_of_order: Vec<Missing>,
    pub pages_source: usize,
    pub pages_output: usize,
    pub figures_model: usize,
    pub figures_output: usize,
    /// Text outside the page or the margins (page, text).
    pub overflow: Vec<(usize, String)>,
    /// Headings left alone at the bottom of a page.
    pub orphan_headings: Vec<(usize, String)>,
    /// Distinct font sizes used for text (pt): a clean layout has few.
    pub type_sizes: Vec<f32>,
    pub fonts: Vec<String>,
    /// Same input → identical bytes (two independent compilations compared).
    pub reproducible: bool,
    pub sha256: String,
    pub issues: Vec<String>,
}

/// Letters and digits only, lower case: survives hyphenation, line breaks and spacing.
fn norm(t: &str) -> String {
    t.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

fn page_texts(engine: &PdfEngine, pdf: &[u8]) -> Result<Vec<String>> {
    let doc = engine.pdfium().load_pdf_from_byte_slice(pdf, None)?;
    let mut out = vec![];
    for page in doc.pages().iter() {
        out.push(page.text().map(|t| t.all()).unwrap_or_default());
    }
    Ok(out)
}

/// Check a rebuilt PDF against the model it was made from.
pub fn check(engine: &PdfEngine, m: &Model, pdf: &[u8], pages_source: usize, reproducible: bool) -> Result<RebuildCheck> {
    let mut r = RebuildCheck { pages_source, reproducible, sha256: tdcat_ir::sha256_hex(pdf), ..Default::default() };
    let texts = page_texts(engine, pdf)?;
    r.pages_output = texts.len();
    let page_norm: Vec<String> = texts.iter().map(|t| norm(t)).collect();
    let all: String = page_norm.concat();
    // Expected items in reading order: found after the cursor = in order; found earlier = out of
    // order; not found = missing.
    let expected = rebuild::model::expected_texts(m);
    r.expected_items = expected.len();
    let (mut total, mut found_chars, mut in_order) = (0usize, 0usize, 0usize);
    let mut cursor = 0usize;
    for (kind, text) in &expected {
        let n = norm(text);
        if n.is_empty() {
            continue;
        }
        total += n.chars().count();
        if let Some(pos) = all[cursor..].find(&n) {
            cursor += pos + n.len();
            found_chars += n.chars().count();
            in_order += 1;
        } else if all.contains(&n) {
            found_chars += n.chars().count();
            r.out_of_order.push(Missing { kind: kind.to_string(), text: text.chars().take(120).collect() });
        } else {
            // partial: long paragraphs may lose a word at a page break with odd hyphenation;
            // count the longest found prefix so the coverage stays honest
            let chars: Vec<char> = n.chars().collect();
            let mut lo = 0;
            let mut hi = chars.len();
            while lo < hi {
                let mid = (lo + hi + 1) / 2;
                let pre: String = chars[..mid].iter().collect();
                if all.contains(&pre) {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            found_chars += lo;
            r.missing.push(Missing { kind: kind.to_string(), text: text.chars().take(120).collect() });
        }
    }
    r.coverage = if total == 0 { 1.0 } else { found_chars as f32 / total as f32 };
    r.order = if expected.is_empty() { 1.0 } else { in_order as f32 / expected.len() as f32 };

    // Page objects: figures, type sizes, fonts, overflow.
    let doc = engine.pdfium().load_pdf_from_byte_slice(pdf, None)?;
    let mut sizes = std::collections::BTreeSet::new();
    let mut fonts = std::collections::BTreeSet::new();
    for (pi, page) in doc.pages().iter().enumerate() {
        let (w, h) = (page.width().value, page.height().value);
        for obj in page.objects().iter() {
            if obj.as_image_object().is_some() {
                r.figures_output += 1;
            }
            if let Some(t) = obj.as_text_object() {
                let s = (t.scaled_font_size().value * 2.0).round() / 2.0;
                if s > 0.0 {
                    sizes.insert((s * 10.0) as i32);
                }
                let fam = t.font().family();
                fonts.insert(fam.split_once('+').map(|x| x.1.to_string()).unwrap_or(fam).replace('-', " "));
                if let Ok(b) = obj.bounds() {
                    let (l, rt, top, bot) = (b.left().value, b.right().value, b.top().value, b.bottom().value);
                    if l < -0.5 || rt > w + 0.5 || bot < -0.5 || top > h + 0.5 {
                        r.overflow.push((pi + 1, t.text().chars().take(60).collect()));
                    }
                }
            }
        }
    }
    r.type_sizes = sizes.into_iter().map(|s| s as f32 / 10.0).collect();
    r.fonts = fonts.into_iter().filter(|f| !f.is_empty()).collect();
    r.figures_model = m.items.iter().filter(|i| matches!(i, rebuild::Item::Figure { .. })).count();

    // Orphan headings: a heading that ends a page that is not the last one.
    for it in &m.items {
        if let rebuild::Item::Heading { text, .. } = it {
            let n = norm(&text.plain());
            if n.len() < 3 {
                continue;
            }
            for (pi, p) in page_norm.iter().enumerate().take(page_norm.len().saturating_sub(1)) {
                let tail = p.trim_end_matches(|c: char| c.is_ascii_digit());
                if tail.ends_with(&n) {
                    r.orphan_headings.push((pi + 1, text.plain()));
                }
            }
        }
    }

    // Verdict.
    if r.coverage < 0.995 {
        r.issues.push(format!("text coverage {:.1} %", r.coverage * 100.0));
    }
    if !r.missing.is_empty() {
        r.issues.push(format!("{} item(s) missing", r.missing.len()));
    }
    if r.order < 0.98 {
        r.issues.push(format!("reading order {:.1} %", r.order * 100.0));
    }
    if r.figures_output < r.figures_model {
        r.issues.push(format!("figures {} of {}", r.figures_output, r.figures_model));
    }
    if !r.overflow.is_empty() {
        r.issues.push(format!("{} text object(s) outside the page", r.overflow.len()));
    }
    if !r.orphan_headings.is_empty() {
        r.issues.push(format!("{} heading(s) alone at a page end", r.orphan_headings.len()));
    }
    if !r.reproducible {
        r.issues.push("two compilations differ (not reproducible)".into());
    }
    let hard = r.coverage < 0.995 || r.order < 0.98 || r.figures_output < r.figures_model || !r.overflow.is_empty() || !r.reproducible;
    r.status = if hard { "FAIL" } else { "PASS" }.into();
    Ok(r)
}

fn png_b64(img: image::RgbaImage) -> String {
    let mut c = std::io::Cursor::new(Vec::new());
    let _ = image::DynamicImage::ImageRgba8(img).write_to(&mut c, image::ImageFormat::Png);
    base64::engine::general_purpose::STANDARD.encode(c.get_ref())
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// HTML report: verdict, numbers, problems and every page side by side (original | rebuild).
pub fn report_html(engine: &PdfEngine, r: &RebuildCheck, title: &str, original: Option<&[u8]>, pdf: &[u8]) -> String {
    let mut h = format!(
        "<!doctype html><html lang=\"uk\"><meta charset=\"utf-8\"><title>td.cat · {t}</title><style>\
body{{font:14px/1.45 system-ui,sans-serif;margin:24px;color:#141414;background:#f5f3ee}}\
h1{{font-size:20px;margin:0 0 4px}}.v{{display:inline-block;padding:2px 10px;color:#fff;background:{c}}}\
table{{border-collapse:collapse;margin:12px 0}}td,th{{border:1px solid #dad6cc;padding:4px 8px;text-align:left;background:#fff}}\
.pages{{display:grid;grid-template-columns:1fr 1fr;gap:12px}}.pages figure{{margin:0;background:#fff;border:1px solid #dad6cc;padding:6px}}\
.pages img{{width:100%;display:block}}figcaption{{font-size:12px;color:#78756e}}li{{margin:2px 0}}</style>\
<h1>td.cat · {t}</h1><p><span class=\"v\">{s}</span> &nbsp; SHA-256 <code>{sha}</code></p><table>\
<tr><th>текст на місці</th><td>{cov:.2} %</td></tr><tr><th>порядок читання</th><td>{ord:.2} %</td></tr>\
<tr><th>елементів</th><td>{n}</td></tr><tr><th>сторінок</th><td>{ps} → {po}</td></tr>\
<tr><th>рисунків</th><td>{fm} → {fo}</td></tr><tr><th>розміри тексту, pt</th><td>{ts}</td></tr>\
<tr><th>шрифти</th><td>{fonts}</td></tr><tr><th>відтворюваність</th><td>{rep}</td></tr></table>",
        t = esc(title),
        c = if r.status == "PASS" { "#46463f" } else { "#8c2424" },
        s = r.status,
        sha = &r.sha256[..16.min(r.sha256.len())],
        cov = r.coverage * 100.0,
        ord = r.order * 100.0,
        n = r.expected_items,
        ps = r.pages_source,
        po = r.pages_output,
        fm = r.figures_model,
        fo = r.figures_output,
        ts = r.type_sizes.iter().map(|s| format!("{s}")).collect::<Vec<_>>().join(", "),
        fonts = esc(&r.fonts.join(", ")),
        rep = if r.reproducible { "так: дві компіляції однакові" } else { "ні" }
    );
    if !r.issues.is_empty() {
        h.push_str("<h2>Проблеми</h2><ul>");
        for i in &r.issues {
            h.push_str(&format!("<li>{}</li>", esc(i)));
        }
        for m in &r.missing {
            h.push_str(&format!("<li>немає ({}): {}</li>", esc(&m.kind), esc(&m.text)));
        }
        for m in &r.out_of_order {
            h.push_str(&format!("<li>не в порядку ({}): {}</li>", esc(&m.kind), esc(&m.text)));
        }
        for (p, t) in &r.orphan_headings {
            h.push_str(&format!("<li>заголовок наприкінці с. {p}: {}</li>", esc(t)));
        }
        h.push_str("</ul>");
    }
    h.push_str("<h2>Сторінки: оригінал | перезбірка</h2><div class=\"pages\">");
    let n = r.pages_source.max(r.pages_output);
    for i in 0..n {
        for (label, bytes) in [("оригінал", original), ("перезбірка", Some(pdf))] {
            let img = bytes.and_then(|b| engine.render_page(b, i, 700).ok());
            match img {
                Some(im) => {
                    h.push_str(&format!("<figure><img src=\"data:image/png;base64,{}\"><figcaption>{label} · с. {}</figcaption></figure>", png_b64(im), i + 1))
                }
                None => h.push_str("<figure></figure>"),
            }
        }
    }
    h.push_str("</div></html>");
    h
}
