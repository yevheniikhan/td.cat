//! Offline providers for testing layout and round-trips.

use crate::*;
use tdcat_segment::{parse, serialize, Inline};

/// Pseudo-translation: accents Latin letters, maps a few to Cyrillic look-alikes and
/// lengthens the text by `expand` (default 30 %, the typical EN→European growth) so overflow
/// handling can be tested without any API. Tags are kept as they are.
pub struct Pseudo {
    pub expand: f32,
}

fn accent(c: char) -> char {
    match c {
        'a' => 'á',
        'e' => 'é',
        'i' => 'í',
        'o' => 'ö',
        'u' => 'ü',
        'c' => 'ç',
        'n' => 'ñ',
        's' => 'ş',
        'y' => 'ý',
        'A' => 'Å',
        'E' => 'É',
        'O' => 'Ø',
        'U' => 'Ü',
        'B' => 'Б',
        'D' => 'Д',
        'G' => 'Г',
        'L' => 'Л',
        'P' => 'П',
        'F' => 'Ф',
        other => other,
    }
}

impl Provider for Pseudo {
    fn name(&self) -> String {
        "pseudo".into()
    }
    fn caps(&self) -> Caps {
        Caps { glossary: false, xml_tags: true, context: false, formality: false, offline: true }
    }
    fn translate(&self, segs: &[Seg], _src: &str, _tgt: &str, _g: &[Term]) -> Result<Vec<Translated>> {
        Ok(segs
            .iter()
            .map(|s| {
                let mut items = parse(&s.text);
                let mut letters = 0usize;
                for it in items.iter_mut() {
                    if let Inline::Text(t) = it {
                        letters += t.chars().filter(|c| c.is_alphabetic()).count();
                        *t = t.chars().map(accent).collect();
                    }
                }
                let pad = ((letters as f32) * self.expand).round() as usize;
                if pad > 0 {
                    // Pad inside the last text item so trailing tags stay last.
                    let filler: String = "~ЇЄЖ".chars().cycle().take(pad).collect();
                    match items.iter_mut().rev().find(|i| matches!(i, Inline::Text(_))) {
                        Some(Inline::Text(t)) => {
                            let trimmed = t.trim_end_matches(|c: char| ".!?:;".contains(c)).len();
                            let tail = t[trimmed..].to_string();
                            t.truncate(trimmed);
                            t.push_str(&format!(" [{filler}]{tail}"));
                        }
                        _ => items.push(Inline::Text(format!(" [{filler}]"))),
                    }
                }
                Translated { id: s.id.clone(), text: serialize(&items) }
            })
            .collect())
    }
}

/// Copies the source (round-trip tests: output must equal input).
pub struct Copy;

impl Provider for Copy {
    fn name(&self) -> String {
        "copy".into()
    }
    fn caps(&self) -> Caps {
        Caps { offline: true, xml_tags: true, ..Default::default() }
    }
    fn translate(&self, segs: &[Seg], _src: &str, _tgt: &str, _g: &[Term]) -> Result<Vec<Translated>> {
        Ok(segs.iter().map(|s| Translated { id: s.id.clone(), text: s.text.clone() }).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pseudo_keeps_tags_and_expands() {
        let p = Pseudo { expand: 0.3 };
        let s = Seg { id: "1".into(), text: "Read <g id=\"1\">the doc</g> now.<x id=\"2\"/>".into(), context_before: None, context_after: None };
        let t = &p.translate(&[s.clone()], "en", "uk", &[]).unwrap()[0];
        assert_eq!(tdcat_segment::tag_signature(&t.text), tdcat_segment::tag_signature(&s.text));
        assert!(t.text.chars().count() > s.text.chars().count());
        assert!(t.text.contains("Ŗ") || t.text.contains("áď") || t.text.contains("ñöw") || t.text.contains("ñ"));
    }
}
