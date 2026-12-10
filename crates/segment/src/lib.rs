//! # tdcat-segment
//!
//! Inline markup of segments, tag validation, protection of untranslatable fragments,
//! quote policy and sentence segmentation.
//!
//! Segment markup is escaped XML text plus two opaque tags that carry only an ID:
//! `<g id="1">…</g>` (paired: bold, link, tracked insertion…) and `<x id="2"/>`
//! (standalone: tab, image, field, protected number…). That is all a provider ever sees.

use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::BTreeMap;

pub mod sentences;
pub use sentences::split_sentences;

/// One piece of inline markup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Open(String),
    Close(String),
    Empty(String),
}

static TAG_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"<(/?)([gx])(?:\s+id\s*=\s*["']([^"']*)["'])?\s*(/?)>"#).unwrap());

/// Escape text for inclusion in segment markup.
pub fn escape(text: &str) -> String {
    let mut s = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => s.push_str("&amp;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            _ => s.push(c),
        }
    }
    s
}

/// Unescape the five XML entities and numeric references.
pub fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.find(';').filter(|&e| e <= 10);
        let Some(end) = end else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let rep = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match rep {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Parse segment markup into inline pieces. Unknown `<…>` sequences are kept as text.
pub fn parse(markup: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut last = 0;
    for m in TAG_RE.captures_iter(markup) {
        let whole = m.get(0).unwrap();
        if whole.start() > last {
            out.push(Inline::Text(unescape(&markup[last..whole.start()])));
        }
        let closing = !m[1].is_empty();
        let kind = &m[2];
        let id = m.get(3).map(|x| x.as_str().to_string()).unwrap_or_default();
        let selfclose = !m[4].is_empty();
        out.push(if closing {
            Inline::Close(id)
        } else if selfclose || kind == "x" {
            Inline::Empty(id)
        } else {
            Inline::Open(id)
        });
        last = whole.end();
    }
    if last < markup.len() {
        out.push(Inline::Text(unescape(&markup[last..])));
    }
    // Closing tags written as `</g>` carry no id: resolve them against the open stack.
    let mut stack: Vec<String> = vec![];
    for it in out.iter_mut() {
        match it {
            Inline::Open(id) => stack.push(id.clone()),
            Inline::Close(id) => {
                let top = stack.pop().unwrap_or_default();
                if id.is_empty() {
                    *id = top;
                }
            }
            _ => {}
        }
    }
    out
}

/// Serialise inline pieces back to markup.
pub fn serialize(items: &[Inline]) -> String {
    let mut s = String::new();
    for it in items {
        match it {
            Inline::Text(t) => s.push_str(&escape(t)),
            Inline::Open(id) => s.push_str(&format!("<g id=\"{id}\">")),
            Inline::Close(_) => s.push_str("</g>"),
            Inline::Empty(id) => s.push_str(&format!("<x id=\"{id}\"/>")),
        }
    }
    s
}

/// Plain text (tags removed, entities decoded).
pub fn plain_text(markup: &str) -> String {
    parse(markup).into_iter().filter_map(|i| if let Inline::Text(t) = i { Some(t) } else { None }).collect()
}

/// Tag signature: the ordered list of tag tokens, e.g. `["g1", "/g1", "x2"]`.
pub fn tag_signature(markup: &str) -> Vec<String> {
    parse(markup)
        .into_iter()
        .filter_map(|i| match i {
            Inline::Open(id) => Some(format!("g{id}")),
            Inline::Close(id) => Some(format!("/g{id}")),
            Inline::Empty(id) => Some(format!("x{id}")),
            Inline::Text(_) => None,
        })
        .collect()
}

/// Result of comparing source and target tags.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagCheck {
    pub missing: Vec<String>,
    pub extra: Vec<String>,
    pub reordered: bool,
    pub bad_nesting: bool,
}

impl TagCheck {
    /// Hard failure: tags lost, invented or badly nested. Re-ordering is only a warning.
    pub fn is_ok(&self) -> bool {
        self.missing.is_empty() && self.extra.is_empty() && !self.bad_nesting
    }
}

/// Check that the target keeps all source tags with valid nesting.
pub fn check_tags(source: &str, target: &str) -> TagCheck {
    let s = tag_signature(source);
    let t = tag_signature(target);
    let mut cs: BTreeMap<&str, i32> = BTreeMap::new();
    for x in &s {
        *cs.entry(x.as_str()).or_default() += 1;
    }
    for x in &t {
        *cs.entry(x.as_str()).or_default() -= 1;
    }
    let mut chk = TagCheck::default();
    for (k, v) in cs {
        if v > 0 {
            chk.missing.push(k.to_string());
        } else if v < 0 {
            chk.extra.push(k.to_string());
        }
    }
    chk.reordered = chk.missing.is_empty() && chk.extra.is_empty() && s != t;
    // Nesting: every </g> closes the most recently opened g.
    let mut stack: Vec<String> = vec![];
    for it in parse(target) {
        match it {
            Inline::Open(id) => stack.push(id),
            Inline::Close(id) => {
                if stack.pop().as_deref() != Some(id.as_str()) {
                    chk.bad_nesting = true;
                }
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        chk.bad_nesting = true;
    }
    chk
}

/// Editor view: `{1}bold{/1}` and `{2}` instead of XML tags, entities decoded.
pub fn to_display(markup: &str) -> String {
    let mut s = String::new();
    for it in parse(markup) {
        match it {
            Inline::Text(t) => s.push_str(&t.replace('{', "{{").replace('}', "}}")),
            Inline::Open(id) => s.push_str(&format!("{{{id}}}")),
            Inline::Close(id) => s.push_str(&format!("{{/{id}}}")),
            Inline::Empty(id) => s.push_str(&format!("{{{id}/}}")),
        }
    }
    s
}

static DISPLAY_TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"\{\{|\}\}|\{(/?)([A-Za-z0-9_]+)(/?)\}").unwrap());

/// Inverse of [`to_display`]. `known_empty` lists the IDs of standalone tags so that
/// `{2}` can be resolved even when the user omitted the slash.
pub fn from_display(display: &str, known_empty: &[String]) -> String {
    let mut items = vec![];
    let mut buf = String::new();
    let mut last = 0;
    for m in DISPLAY_TAG.captures_iter(display) {
        let w = m.get(0).unwrap();
        buf.push_str(&display[last..w.start()]);
        last = w.end();
        match w.as_str() {
            "{{" => buf.push('{'),
            "}}" => buf.push('}'),
            _ => {
                if !buf.is_empty() {
                    items.push(Inline::Text(std::mem::take(&mut buf)));
                }
                let id = m[2].to_string();
                if !m[1].is_empty() {
                    items.push(Inline::Close(id));
                } else if !m[3].is_empty() || known_empty.contains(&id) {
                    items.push(Inline::Empty(id));
                } else {
                    items.push(Inline::Open(id));
                }
            }
        }
    }
    buf.push_str(&display[last..]);
    if !buf.is_empty() {
        items.push(Inline::Text(buf));
    }
    serialize(&items)
}

// ---------------------------------------------------------------------------------------
// Protection of untranslatable fragments (numbers, URLs, citations, terms, species).
// ---------------------------------------------------------------------------------------

/// What a protected placeholder stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Protected {
    pub kind: &'static str,
    pub value: String,
}

static PROTECT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?x)
        (?P<URL>https?://[^\s<>()\]]+[^\s<>()\].,;:])
      | (?P<MAIL>[\w.+-]+@[\w-]+\.[\w.-]+[A-Za-z])
      | (?P<CIT>\[\d+(?:\s?[,–-]\s?\d+)*\])
      | (?P<NUM>\b\d+(?:[.,]\d+)*(?:\s?%)?)
    ",
    )
    .unwrap()
});

/// Options for [`protect`].
#[derive(Clone, Debug, Default)]
pub struct ProtectOptions {
    /// Exact strings that must stay untranslated (product names, Latin binomials…).
    pub do_not_translate: Vec<String>,
    pub numbers: bool,
}

/// Replace protected fragments in *text pieces* of the markup with `<x id="pN"/>` in a single
/// pass (sequential replacement nested placeholders inside each other in the prototype).
pub fn protect(markup: &str, opts: &ProtectOptions) -> (String, BTreeMap<String, Protected>) {
    let mut table = BTreeMap::new();
    let mut items = vec![];
    let dnt: Vec<&String> = {
        let mut v: Vec<&String> = opts.do_not_translate.iter().filter(|s| !s.is_empty()).collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.len()));
        v
    };
    for it in parse(markup) {
        let Inline::Text(t) = it else {
            items.push(it);
            continue;
        };
        // Build a list of (start, end, kind) matches; DNT terms first, then regex.
        let mut spans: Vec<(usize, usize, &'static str)> = vec![];
        for term in &dnt {
            let mut from = 0;
            while let Some(i) = t[from..].find(term.as_str()) {
                let s = from + i;
                let e = s + term.len();
                let left_ok = t[..s].chars().last().map_or(true, |c| !c.is_alphanumeric());
                let right_ok = t[e..].chars().next().map_or(true, |c| !c.is_alphanumeric());
                if left_ok && right_ok && !spans.iter().any(|&(a, b, _)| s < b && a < e) {
                    spans.push((s, e, "TERM"));
                }
                from = e;
            }
        }
        for c in PROTECT_RE.captures_iter(&t) {
            for kind in ["URL", "MAIL", "CIT", "NUM"] {
                if let Some(m) = c.name(kind) {
                    if kind == "NUM" && !opts.numbers {
                        continue;
                    }
                    let (s, e) = (m.start(), m.end());
                    if !spans.iter().any(|&(a, b, _)| s < b && a < e) {
                        let k: &'static str = match kind {
                            "URL" => "URL",
                            "MAIL" => "MAIL",
                            "CIT" => "CIT",
                            _ => "NUM",
                        };
                        spans.push((s, e, k));
                    }
                }
            }
        }
        spans.sort();
        let mut last = 0;
        for (s, e, kind) in spans {
            if s > last {
                items.push(Inline::Text(t[last..s].to_string()));
            }
            let id = format!("p{}", table.len());
            table.insert(id.clone(), Protected { kind, value: t[s..e].to_string() });
            items.push(Inline::Empty(id));
            last = e;
        }
        if last < t.len() {
            items.push(Inline::Text(t[last..].to_string()));
        }
    }
    (serialize(&items), table)
}

/// Locale conventions applied when restoring protected numbers.
#[derive(Clone, Copy, Debug, Default)]
pub struct NumberStyle {
    /// `91.4` → `91,4`.
    pub decimal_comma: bool,
    /// `5%` → `5 %` with NBSP (Ukrainian typographic norm).
    pub nbsp_percent: bool,
}

impl NumberStyle {
    pub fn for_lang(lang: &str) -> Self {
        match lang.split(['-', '_']).next().unwrap_or("") {
            "uk" | "ru" | "pl" | "de" | "fr" | "cs" | "sk" | "es" | "it" | "pt" => NumberStyle { decimal_comma: true, nbsp_percent: true },
            _ => NumberStyle::default(),
        }
    }
}

static DEC_POINT: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(\d{1,3})\.(\d+)$|^(\d+)\.(\d+)(\s?%)?$").unwrap());

fn localise_number(v: &str, ns: NumberStyle) -> String {
    let mut out = v.to_string();
    if ns.decimal_comma {
        // Only a single decimal point (not 1.000.000, not dates like 1.2.3).
        if out.matches('.').count() == 1 && !out.contains(',') && DEC_POINT.is_match(out.trim_end_matches('%').trim()) {
            out = out.replacen('.', ",", 1);
        }
    }
    if ns.nbsp_percent && out.ends_with('%') {
        let num = out.trim_end_matches('%').trim_end();
        out = format!("{num}\u{00A0}%");
    }
    out
}

/// Put protected values back. Returns the restored markup plus missing and extra placeholder
/// IDs (a provider that drops or invents placeholders must not pass QA).
pub fn restore(markup: &str, table: &BTreeMap<String, Protected>, ns: NumberStyle) -> (String, Vec<String>, Vec<String>) {
    let mut seen = vec![];
    let mut extra = vec![];
    let mut items = vec![];
    for it in parse(markup) {
        match it {
            Inline::Empty(id) if id.starts_with('p') => {
                if let Some(p) = table.get(&id) {
                    seen.push(id.clone());
                    let v = if p.kind == "NUM" { localise_number(&p.value, ns) } else { p.value.clone() };
                    items.push(Inline::Text(v));
                } else {
                    extra.push(id);
                }
            }
            other => items.push(other),
        }
    }
    // Merge adjacent text items.
    let mut merged: Vec<Inline> = vec![];
    for it in items {
        if let (Some(Inline::Text(a)), Inline::Text(b)) = (merged.last_mut(), &it) {
            a.push_str(b);
            continue;
        }
        merged.push(it);
    }
    let missing = table.keys().filter(|k| !seen.contains(k)).cloned().collect();
    (serialize(&merged), missing, extra)
}

// ---------------------------------------------------------------------------------------
// Quote policy.
// ---------------------------------------------------------------------------------------

/// Apply a quote/apostrophe policy to the *text* of target markup.
/// `open/close` replace outer quotes, `inner_*` the nested level; ASCII `"` pairs and
/// typographic “ ” „ « » are recognised; apostrophes between letters become `apostrophe`.
pub fn apply_quotes(markup: &str, open: char, close: char, inner_open: char, inner_close: char, apostrophe: char) -> String {
    let mut items = parse(markup);
    let mut depth: i32 = 0;
    let mut prev: Option<char> = None;
    for it in items.iter_mut() {
        let Inline::Text(t) = it else { continue };
        let chars: Vec<char> = t.chars().collect();
        let mut out = String::with_capacity(t.len());
        for (i, &c) in chars.iter().enumerate() {
            let next = chars.get(i + 1).copied();
            let is_open_ctx = prev.map_or(true, |p| p.is_whitespace() || "([{—–-/«„“\u{00A0}".contains(p));
            match c {
                '"' | '\u{201C}' | '\u{201D}' | '\u{201E}' | '«' | '»' => {
                    let opening = match c {
                        '«' | '\u{201E}' => true,
                        '»' => false,
                        '\u{201C}' => is_open_ctx || depth == 0,
                        _ => is_open_ctx,
                    };
                    if opening {
                        out.push(if depth == 0 { open } else { inner_open });
                        depth += 1;
                    } else {
                        depth = (depth - 1).max(0);
                        out.push(if depth == 0 { close } else { inner_close });
                    }
                }
                '\'' | '\u{2019}' | '\u{02BC}' if prev.map_or(false, |p| p.is_alphabetic()) && next.map_or(false, |n| n.is_alphabetic()) => {
                    out.push(apostrophe)
                }
                _ => out.push(c),
            }
            prev = Some(c);
        }
        *t = out;
    }
    serialize(&items)
}

/// Quote characters present in the text (for the QA quote gate).
pub fn quote_chars(markup: &str) -> Vec<char> {
    plain_text(markup).chars().filter(|c| matches!(c, '"' | '\u{201C}' | '\u{201D}' | '\u{201E}' | '«' | '»' | '\u{2018}' | '\u{201A}')).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_roundtrip() {
        let m = "We computed <g id=\"1\">NDVI</g> &amp; EVI<x id=\"2\"/> &lt;ok&gt;";
        assert_eq!(serialize(&parse(m)), m);
        assert_eq!(plain_text(m), "We computed NDVI & EVI <ok>".replace("EVI ", "EVI "));
        assert_eq!(tag_signature(m), vec!["g1", "/g1", "x2"]);
    }

    #[test]
    fn tag_check() {
        let s = "a <g id=\"1\">b</g> <x id=\"2\"/>";
        assert!(check_tags(s, "<x id=\"2\"/> а <g id=\"1\">б</g>").is_ok());
        assert!(check_tags(s, "<x id=\"2\"/> а <g id=\"1\">б</g>").reordered);
        let bad = check_tags(s, "а б <x id=\"3\"/>");
        assert_eq!(bad.missing, vec!["/g1", "g1", "x2"]);
        assert_eq!(bad.extra, vec!["x3"]);
        assert!(check_tags("<g id=\"1\"><g id=\"2\">x</g></g>", "<g id=\"1\"><g id=\"2\">x</g></g>").is_ok());
    }

    #[test]
    fn display_roundtrip() {
        let m = "Fig. {a} <g id=\"1\">bold</g><x id=\"2\"/>";
        let d = to_display(m);
        assert_eq!(d, "Fig. {{a}} {1}bold{/1}{2/}");
        assert_eq!(from_display(&d, &[]), m);
        assert_eq!(from_display("x {2} y", &["2".into()]), "x <x id=\"2\"/> y");
    }

    #[test]
    fn protect_single_pass() {
        let opts = ProtectOptions { do_not_translate: vec!["Pinus sylvestris".into(), "Sentinel-2".into()], numbers: true };
        let (p, t) = protect("Pinus sylvestris cover was 91.4% [3, 4] in Sentinel-2 data, see https://x.org/a.", &opts);
        assert_eq!(t.len(), 5, "{p} {t:?}");
        assert!(!p.contains("91.4"));
        let back = restore(&p, &t, NumberStyle::for_lang("uk"));
        assert_eq!(back.0, "Pinus sylvestris cover was 91,4\u{00A0}% [3, 4] in Sentinel-2 data, see https://x.org/a.");
        assert!(back.1.is_empty() && back.2.is_empty());
        let (lost, missing, _) = restore("nothing", &t, NumberStyle::default());
        assert_eq!(lost, "nothing");
        assert_eq!(missing.len(), 5);
    }

    #[test]
    fn quotes_uk() {
        let out = apply_quotes("He said \"it's <g id=\"1\">“fine”</g>\".", '«', '»', '„', '“', '\u{2019}');
        assert_eq!(out, "He said «it\u{2019}s <g id=\"1\">„fine“</g>».");
    }
}
