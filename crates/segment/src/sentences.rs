//! Rule-based sentence segmentation (SRX-like) that never splits inside a paired tag.

use crate::{parse, serialize, Inline};

/// Abbreviations that do not end a sentence (EN + UK).
const ABBREVIATIONS: &[&str] = &[
    "e.g", "i.e", "etc", "et al", "fig", "figs", "eq", "eqs", "vs", "cf", "approx", "no", "nos", "vol", "pp", "p", "mr", "mrs", "ms", "dr", "prof", "st",
    "jan", "feb", "mar", "apr", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec", "inc", "ltd", "co", "corp", "dept", "univ", "sp", "spp", "var",
    "subsp", "ca", "рис", "табл", "див", "т.ч", "т.д", "т.п", "ст", "р", "рр", "с", "вул", "проф", "доц", "акад", "напр", "тис", "млн", "млрд", "ім", "обл",
    "р-н", "пп", "п", "т", "і т.д", "і т.п",
];

fn ends_with_abbreviation(text: &str) -> bool {
    let t = text.trim_end_matches('.');
    let last = t.rsplit(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("");
    let lower = last.to_lowercase();
    if ABBREVIATIONS.contains(&lower.as_str()) {
        return true;
    }
    // Single capital letter initials: "J. Smith"
    let mut ch = last.chars();
    matches!((ch.next(), ch.next()), (Some(c), None) if c.is_uppercase())
}

/// Split block markup into sentence segments. A split happens after `.`, `!`, `?`, `…`
/// (optionally followed by closing quotes/brackets) + whitespace + an uppercase letter,
/// digit or opening quote — but only at tag depth 0.
pub fn split_sentences(markup: &str) -> Vec<String> {
    let items = parse(markup);
    let mut segments: Vec<Vec<Inline>> = vec![vec![]];
    let mut depth = 0i32;
    // Flatten text into chars with positions so we can look ahead across items.
    for (idx, it) in items.iter().enumerate() {
        match it {
            Inline::Open(_) => {
                depth += 1;
                segments.last_mut().unwrap().push(it.clone());
            }
            Inline::Close(_) => {
                depth -= 1;
                segments.last_mut().unwrap().push(it.clone());
            }
            Inline::Empty(_) => segments.last_mut().unwrap().push(it.clone()),
            Inline::Text(t) => {
                if depth > 0 {
                    segments.last_mut().unwrap().push(it.clone());
                    continue;
                }
                let chars: Vec<char> = t.chars().collect();
                let mut cur = String::new();
                let mut i = 0;
                while i < chars.len() {
                    let c = chars[i];
                    cur.push(c);
                    if matches!(c, '.' | '!' | '?' | '…') {
                        // absorb repeated terminators and closing quotes/brackets
                        let mut j = i + 1;
                        while j < chars.len() && matches!(chars[j], '.' | '!' | '?' | '…' | '"' | '\'' | '”' | '’' | '»' | ')' | ']') {
                            cur.push(chars[j]);
                            j += 1;
                        }
                        let ws_start = j;
                        while j < chars.len() && chars[j].is_whitespace() {
                            j += 1;
                        }
                        let has_ws = j > ws_start;
                        let next = chars.get(j).copied();
                        let next_ok = match next {
                            Some(n) => n.is_uppercase() || n.is_ascii_digit() || matches!(n, '"' | '“' | '«' | '(' | '['),
                            // End of this text item: split only if more content follows at depth 0.
                            None => has_ws && idx + 1 < items.len(),
                        };
                        if has_ws && next_ok && !(c == '.' && ends_with_abbreviation(&cur)) {
                            segments.last_mut().unwrap().push(Inline::Text(std::mem::take(&mut cur)));
                            segments.push(vec![]);
                            i = j;
                            continue;
                        }
                        i = ws_start;
                        continue;
                    }
                    i += 1;
                }
                if !cur.is_empty() {
                    segments.last_mut().unwrap().push(Inline::Text(cur));
                }
            }
        }
    }
    segments.into_iter().map(|s| serialize(&s)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_respects_abbreviations() {
        let s = split_sentences("NDVI declined (see Fig. 2). Accuracy was 91.4%! Next, e.g. this. Done");
        assert_eq!(s, vec!["NDVI declined (see Fig. 2).", "Accuracy was 91.4%!", "Next, e.g. this.", "Done"]);
    }

    #[test]
    fn no_split_inside_tags() {
        let s = split_sentences("A <g id=\"1\">b. C</g> d. E");
        assert_eq!(s, vec!["A <g id=\"1\">b. C</g> d.", "E"]);
    }

    #[test]
    fn ukrainian() {
        let s = split_sentences("Див. рис. 3. Площа становить 5 тис. га. Ліси України.");
        assert_eq!(s, vec!["Див. рис. 3.", "Площа становить 5 тис. га.", "Ліси України."]);
    }
}
