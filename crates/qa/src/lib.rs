//! # tdcat-qa
//!
//! Local QA with hard gates and soft checks (concept, layer 16).
//!
//! **Hard gates** (any failure → report `FAIL`): inline tags (count, ids, nesting), locked
//! blocks unchanged, quotes conform to the chosen policy, no empty translations, positions
//! (no overflow of the original bbox in PDF overlay), glyph coverage of the chosen font.
//!
//! **Soft checks** (warnings): untranslated segments, numbers, glossary terms, length ratio,
//! target identical to source, Ukrainian punctuation and spacing, Latin/Cyrillic homoglyph
//! mix inside words.

use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tdcat_ir::*;
use tdcat_segment as seg;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Issue {
    pub gate: String,
    pub severity: Severity,
    pub part: String,
    pub block: String,
    pub segment: Option<String>,
    pub message: String,
}

/// Layout feedback from the PDF assembler.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LayoutInfo {
    pub block: String,
    pub page: usize,
    pub overflow_pt: f32,
    pub size_orig: f32,
    pub size_used: f32,
    pub missing_glyphs: Vec<char>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub file: String,
    pub ir_commit: String,
    pub manifest: BTreeMap<String, String>,
    pub status: String,
    pub gates: BTreeMap<String, String>,
    pub soft: BTreeMap<String, serde_json::Value>,
    pub issues: Vec<Issue>,
}

impl Report {
    /// Add issues from output verification (re-parse, pixel checks) and recompute gates.
    pub fn merge(&mut self, extra: Vec<Issue>, soft: BTreeMap<String, serde_json::Value>) {
        self.issues.extend(extra);
        self.soft.extend(soft);
        for g in HARD_GATES {
            let fail = self.issues.iter().any(|i| i.gate == *g && i.severity == Severity::Error);
            self.gates.insert(g.to_string(), if fail { "FAIL" } else { "PASS" }.to_string());
        }
        self.status = if self.gates.values().any(|v| v == "FAIL") { "FAIL" } else { "PASS" }.into();
    }
    pub fn passed(&self) -> bool {
        self.status == "PASS"
    }
    pub fn errors(&self) -> usize {
        self.issues.iter().filter(|i| i.severity == Severity::Error).count()
    }
    pub fn warnings(&self) -> usize {
        self.issues.iter().filter(|i| i.severity == Severity::Warning).count()
    }
}

pub const HARD_GATES: &[&str] = &["tags", "locked_blocks", "quotes", "empty", "positions", "glyphs", "reparse", "locked_pixels"];

static NUM: Lazy<Regex> = Lazy::new(|| Regex::new(r"\d+(?:[.,]\d+)*").unwrap());
static SPACE_BEFORE_PUNCT: Lazy<Regex> = Lazy::new(|| Regex::new(r"[^\s]\s+[,.;:!?](?:\s|$)").unwrap());
static DOUBLE_SPACE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[^\s]  +[^\s]").unwrap());
static MIXED_SCRIPT: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b\w*(?:[\p{Cyrillic}][a-zA-Z]|[a-zA-Z][\p{Cyrillic}])\w*\b").unwrap());

fn numbers(markup: &str) -> Vec<String> {
    let t = seg::plain_text(markup);
    let mut v: Vec<String> = NUM.find_iter(&t).map(|m| m.as_str().replace(',', ".").replace('\u{00A0}', "")).collect();
    v.sort();
    v
}

/// Run all checks.
pub fn check(doc: &Document, layout: &[LayoutInfo], glossary: &[(String, String)], manifest: BTreeMap<String, String>) -> Report {
    let mut issues: Vec<Issue> = vec![];
    let mut untranslated = 0usize;
    let mut terms_lost = 0usize;
    let mut punct = 0usize;
    let mut num_mismatch = 0usize;
    let mut ratio_warn = 0usize;
    let mut same = 0usize;
    let q = &doc.quote_policy;
    let allowed_quotes: Vec<char> = vec![q.open, q.close, q.inner_open, q.inner_close];

    for p in &doc.parts {
        for b in &p.blocks {
            for s in &b.segments {
                let mut push = |gate: &str, sev: Severity, msg: String| {
                    issues.push(Issue {
                        gate: gate.into(),
                        severity: sev,
                        part: p.name.clone(),
                        block: b.id.clone(),
                        segment: Some(s.id.clone()),
                        message: msg,
                    })
                };
                // Locked / non-translatable content must not change.
                if b.translate != Translate::Yes || s.locked {
                    if let Some(t) = &s.target {
                        if t != &s.source {
                            push("locked_blocks", Severity::Error, format!("locked content changed: «{}»", seg::plain_text(t)));
                        }
                    }
                    continue;
                }
                let Some(t) = &s.target else {
                    untranslated += 1;
                    continue;
                };
                if seg::plain_text(t).trim().is_empty() && !seg::plain_text(&s.source).trim().is_empty() {
                    push("empty", Severity::Error, "empty translation".into());
                    continue;
                }
                let chk = seg::check_tags(&s.source, t);
                if !chk.is_ok() {
                    push(
                        "tags",
                        Severity::Error,
                        format!("tags: missing {:?}, extra {:?}{}", chk.missing, chk.extra, if chk.bad_nesting { ", bad nesting" } else { "" }),
                    );
                } else if chk.reordered {
                    push("tags", Severity::Warning, "tags re-ordered".into());
                }
                // Quotes: preserve → only quote chars present in source; target-* → policy chars.
                let tq = seg::quote_chars(t);
                if q.name == "preserve" {
                    let sq = seg::quote_chars(&s.source);
                    if let Some(c) = tq.iter().find(|c| !sq.contains(c)) {
                        push("quotes", Severity::Error, format!("quote {c:?} not in source (policy preserve)"));
                    }
                } else if let Some(c) = tq.iter().find(|c| !allowed_quotes.contains(c) && **c != '"') {
                    push("quotes", Severity::Error, format!("quote {c:?} violates policy {}", q.name));
                }
                // Soft checks
                let (ns, nt) = (numbers(&s.source), numbers(t));
                if ns != nt {
                    num_mismatch += 1;
                    push("numbers", Severity::Warning, format!("numbers differ: {ns:?} → {nt:?}"));
                }
                let sp = seg::plain_text(&s.source);
                let tp = seg::plain_text(t);
                let (ls, lt) = (sp.chars().count().max(1) as f32, tp.chars().count() as f32);
                if ls > 20.0 && (lt / ls > 1.8 || lt / ls < 0.4) {
                    ratio_warn += 1;
                    push("length", Severity::Warning, format!("length ratio {:.2}", lt / ls));
                }
                if sp == tp && sp.chars().filter(|c| c.is_alphabetic()).count() > 3 && doc.src_lang != doc.tgt_lang {
                    same += 1;
                    push("identical", Severity::Warning, "target identical to source".into());
                }
                let sl = sp.to_lowercase();
                let tl = tp.to_lowercase();
                for (gs, gt) in glossary {
                    if gs.is_empty() || gt.is_empty() {
                        continue;
                    }
                    let gsl = gs.to_lowercase();
                    let present = sl
                        .split(|c: char| !c.is_alphanumeric() && c != '-')
                        .collect::<Vec<_>>()
                        .windows(gsl.split_whitespace().count().max(1))
                        .any(|w| w.join(" ") == gsl)
                        || (gsl.contains(' ') && sl.contains(&gsl));
                    if present {
                        // Ukrainian inflection: compare by stem (first 70 % of each word, min 4 chars).
                        let ok = gt.to_lowercase().split_whitespace().all(|w| {
                            let n = ((w.chars().count() as f32) * 0.7).ceil().max(4.0) as usize;
                            let stem: String = w.chars().take(n.min(w.chars().count())).collect();
                            tl.contains(&stem)
                        });
                        if !ok {
                            terms_lost += 1;
                            push("terms", Severity::Warning, format!("term «{gs}» → «{gt}» not found"));
                        }
                    }
                }
                if doc.tgt_lang.starts_with("uk") {
                    if SPACE_BEFORE_PUNCT.is_match(&tp) {
                        punct += 1;
                        push("punctuation", Severity::Warning, "space before punctuation".into());
                    }
                    if DOUBLE_SPACE.is_match(&tp) {
                        punct += 1;
                        push("punctuation", Severity::Warning, "double space".into());
                    }
                    if let Some(m) = MIXED_SCRIPT.find(&tp) {
                        push("homoglyphs", Severity::Warning, format!("Latin/Cyrillic mix in «{}»", m.as_str()));
                    }
                }
            }
        }
    }
    if doc.meta.get("pdf:signed").map_or(false, |v| v == "true") {
        issues.push(Issue {
            gate: "signature".into(),
            severity: Severity::Warning,
            part: String::new(),
            block: String::new(),
            segment: None,
            message: "the source PDF is digitally signed: the translated file carries no valid signature (re-sign it if needed)".into(),
        });
    }
    for l in layout {
        let block = l.block.clone();
        let part = format!("page:{}", l.page);
        if l.overflow_pt > 0.5 {
            issues.push(Issue {
                gate: "positions".into(),
                severity: Severity::Error,
                part: part.clone(),
                block: block.clone(),
                segment: None,
                message: format!("text overflows bbox by {:.1} pt at {:.2} pt (min 85 %)", l.overflow_pt, l.size_used),
            });
        }
        if !l.missing_glyphs.is_empty() {
            issues.push(Issue {
                gate: "glyphs".into(),
                severity: Severity::Error,
                part,
                block,
                segment: None,
                message: format!("font lacks glyphs {:?}", l.missing_glyphs),
            });
        }
    }
    let mut gates = BTreeMap::new();
    for g in HARD_GATES {
        let fail = issues.iter().any(|i| i.gate == *g && i.severity == Severity::Error);
        gates.insert(g.to_string(), if fail { "FAIL" } else { "PASS" }.to_string());
    }
    let status = if gates.values().any(|v| v == "FAIL") { "FAIL" } else { "PASS" };
    let mut soft = BTreeMap::new();
    soft.insert("untranslated".into(), serde_json::json!(untranslated));
    soft.insert("terms_lost".into(), serde_json::json!(terms_lost));
    soft.insert("punct_warnings".into(), serde_json::json!(punct));
    soft.insert("number_mismatches".into(), serde_json::json!(num_mismatch));
    soft.insert("length_warnings".into(), serde_json::json!(ratio_warn));
    soft.insert("identical_to_source".into(), serde_json::json!(same));
    if !layout.is_empty() {
        let min = layout.iter().map(|l| l.size_used / l.size_orig.max(0.1)).fold(1.0f32, f32::min);
        soft.insert("min_font_scale".into(), serde_json::json!((min * 1000.0).round() / 1000.0));
    }
    Report { file: doc.src.clone(), ir_commit: doc.commit_id(), manifest, status: status.into(), gates, soft, issues }
}

/// Self-contained HTML version of the report.
pub fn to_html(r: &Report) -> String {
    let e = seg::escape;
    let mut rows = String::new();
    for i in &r.issues {
        rows.push_str(&format!(
            "<tr class=\"{}\"><td>{}</td><td>{}</td><td>{}</td><td><code>{}</code></td><td>{}</td></tr>",
            if i.severity == Severity::Error { "err" } else { "warn" },
            e(&i.gate),
            e(&i.part),
            e(&i.block),
            e(i.segment.as_deref().unwrap_or("")),
            e(&i.message)
        ));
    }
    let gates: String = r.gates.iter().map(|(k, v)| format!("<span class=\"gate {}\">{} {}</span>", v.to_lowercase(), e(k), v)).collect();
    let soft: String = r.soft.iter().map(|(k, v)| format!("<li>{}: <b>{}</b></li>", e(k), v)).collect();
    let man: String = r.manifest.iter().map(|(k, v)| format!("<li>{}: {}</li>", e(k), e(v))).collect();
    format!(
        r#"<!DOCTYPE html><html lang="uk"><head><meta charset="utf-8"><title>td.cat QA — {file}</title>
<style>body{{font:14px/1.45 "Segoe UI",system-ui,sans-serif;margin:24px;color:#1b2b22}}h1{{font-size:20px}}
.status{{font-weight:700;padding:2px 10px;border-radius:4px;color:#fff;background:{bg}}}
.gate{{display:inline-block;margin:2px 6px 2px 0;padding:2px 8px;border-radius:4px;font-size:12px}}
.gate.pass{{background:#dff3e4;color:#1d6b35}}.gate.fail{{background:#fde2e1;color:#9b1c1c}}
table{{border-collapse:collapse;width:100%;margin-top:12px}}td,th{{border-bottom:1px solid #e3e8e5;padding:4px 8px;text-align:left;vertical-align:top}}
tr.err td:first-child{{border-left:3px solid #c0392b}}tr.warn td:first-child{{border-left:3px solid #e1a100}}code{{font-size:12px}}</style></head>
<body><h1>QA: {file} <span class="status">{status}</span></h1><p>IR commit <code>{commit}</code></p>
<div>{gates}</div><h2>Soft checks</h2><ul>{soft}</ul><h2>Manifest</h2><ul>{man}</ul>
<h2>Issues ({n})</h2><table><tr><th>Gate</th><th>Part</th><th>Block</th><th>Segment</th><th>Message</th></tr>{rows}</table></body></html>"#,
        file = e(&r.file),
        bg = if r.passed() { "#2e7d4f" } else { "#c0392b" },
        status = r.status,
        commit = &r.ir_commit[..12.min(r.ir_commit.len())],
        n = r.issues.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_with(src: &str, tgt: &str) -> Document {
        let mut d = Document::new("t.docx", DocKind::Docx, b"x");
        let mut s = Segment::new("a", src.into());
        s.target = Some(tgt.into());
        d.parts.push(Part {
            name: "p".into(),
            kind: PartKind::Story,
            width: None,
            height: None,
            unit: String::new(),
            graphics: vec![],
            blocks: vec![Block {
                id: "b".into(),
                kind: BlockKind::Paragraph,
                ord: 0,
                bbox: None,
                z: 0,
                translate: Translate::Yes,
                why: None,
                lock_hash: None,
                style: None,
                tags: vec![],
                segments: vec![s],
                lines: vec![],
                locator: "p:0".into(),
                joiner: " ".into(),
                cell: None,
                level: None,
            }],
        });
        d
    }

    #[test]
    fn gates() {
        let d = doc_with("We computed <g id=\"1\">NDVI</g> in 2020.", "Ми обчислили NDVI у 2021 році.");
        let r = check(&d, &[], &[], BTreeMap::new());
        assert_eq!(r.status, "FAIL");
        assert_eq!(r.gates["tags"], "FAIL");
        assert_eq!(r.soft["number_mismatches"], 1);

        let mut d = doc_with("He said \"fine\".", "Він сказав «добре».");
        assert_eq!(check(&d, &[], &[], BTreeMap::new()).gates["quotes"], "FAIL", "preserve forbids «»");
        d.quote_policy = QuotePolicy::target_uk();
        let r = check(&d, &[], &[], BTreeMap::new());
        assert_eq!(r.status, "PASS", "{:?}", r.issues);

        let d = doc_with("The forest stand is old.", "Лісовий деревостану старий , дуже.");
        let r = check(&d, &[], &[("forest stand".into(), "лісовий деревостан".into())], BTreeMap::new());
        assert_eq!(r.soft["terms_lost"], 0, "inflected term accepted");
        assert_eq!(r.soft["punct_warnings"], 1);
        let html = to_html(&r);
        assert!(html.contains("PASS"));
    }

    #[test]
    fn overflow_is_a_hard_fail() {
        let d = doc_with("a", "б");
        let r = check(
            &d,
            &[LayoutInfo { block: "b".into(), page: 0, overflow_pt: 4.0, size_orig: 10.0, size_used: 8.5, missing_glyphs: vec![] }],
            &[],
            BTreeMap::new(),
        );
        assert_eq!(r.gates["positions"], "FAIL");
    }
}
