//! Fitting translated text into the original bbox (concept, layer 12).

use crate::fonts::Face;
use tdcat_ir::Line;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug)]
pub struct Fit {
    /// Width actually used for wrapping (≥ the original bbox width when grown into white space).
    pub width: f32,
    pub size: f32,
    /// Line pitch as a multiple of the size.
    pub leading: f32,
    pub lines: Vec<String>,
    /// How far the text runs past the bottom of the bbox, in pt (0 = fits).
    pub overflow: f32,
}

/// Median distance between consecutive baselines.
pub fn line_pitch(lines: &[Line]) -> Option<f32> {
    if lines.len() < 2 {
        return None;
    }
    let mut d: Vec<f32> = lines.windows(2).map(|w| w[1].baseline - w[0].baseline).filter(|v| *v > 0.0).collect();
    if d.is_empty() {
        return None;
    }
    d.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Some(d[d.len() / 2])
}

/// Guess paragraph alignment from line edges.
pub fn detect_alignment(lines: &[Line], bbox: &[f32; 4]) -> Align {
    if lines.is_empty() {
        return Align::Left;
    }
    let tol = 2.0;
    let left_aligned = lines.iter().all(|l| (l.bbox[0] - bbox[0]).abs() < tol);
    if left_aligned && lines.len() > 1 {
        return Align::Left;
    }
    let cx = (bbox[0] + bbox[2]) / 2.0;
    let centred = lines.iter().all(|l| (((l.bbox[0] + l.bbox[2]) / 2.0) - cx).abs() < tol);
    let right = lines.iter().all(|l| (l.bbox[2] - bbox[2]).abs() < tol);
    if lines.len() > 1 && centred && !left_aligned {
        Align::Center
    } else if lines.len() > 1 && right && !left_aligned {
        Align::Right
    } else {
        Align::Left
    }
}

static HYPHEN_LANG: std::sync::RwLock<Option<hypher::Lang>> = std::sync::RwLock::new(None);

/// Language whose hyphenation patterns the word wrapper uses (`None` = no hyphenation).
pub fn set_hyphenation(lang: &str) {
    let code = lang.split(['-', '_']).next().unwrap_or("").as_bytes();
    let l = if code.len() == 2 { hypher::Lang::from_iso([code[0], code[1]]) } else { None };
    if let Ok(mut g) = HYPHEN_LANG.write() {
        *g = l;
    }
}

/// Try to put the head of `word` (+ hyphen) into `room` pt; returns (head-, tail).
fn hyphen_split(face: &Face, word: &str, room: f32, size: f32) -> Option<(String, String)> {
    let lang = (*HYPHEN_LANG.read().ok()?)?;
    let letters = word.chars().filter(|c| c.is_alphabetic()).count();
    if letters < 6 || word.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    // keep ≥ 2 letters on each side (Ukrainian typographic rule)
    let syl: Vec<&str> = hypher::hyphenate_bounded(word, lang, 2, 2).collect();
    if syl.len() < 2 {
        return None;
    }
    let mut best = None;
    let mut head = String::new();
    for (i, sy) in syl.iter().enumerate().take(syl.len() - 1) {
        head.push_str(sy);
        let cand = format!("{head}-");
        if face.measure(&cand, size) <= room {
            best = Some((cand, syl[i + 1..].concat()));
        } else {
            break;
        }
    }
    best
}

/// Greedy word wrap with measured widths; words are hyphenated by the patterns of the
/// language set with [`set_hyphenation`]; over-long words are broken by characters.
pub fn wrap(face: &Face, text: &str, width: f32, size: f32) -> Vec<String> {
    let mut lines = vec![];
    for para in text.split('\n') {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if face.measure(&cand, size) <= width || cur.is_empty() && face.measure(word, size) <= width {
                cur = cand;
                continue;
            }
            let mut word = word.to_string();
            if !cur.is_empty() {
                let room = width - face.measure(&format!("{cur} "), size);
                if room > size * 2.0 {
                    if let Some((head, tail)) = hyphen_split(face, &word, room, size) {
                        cur = format!("{cur} {head}");
                        word = tail;
                    }
                }
                lines.push(std::mem::take(&mut cur));
            }
            let word = word.as_str();
            if face.measure(word, size) <= width {
                cur = word.to_string();
            } else {
                // break the word
                let mut piece = String::new();
                for c in word.chars() {
                    piece.push(c);
                    if face.measure(&piece, size) > width && piece.chars().count() > 1 {
                        let last = piece.pop().unwrap();
                        lines.push(std::mem::take(&mut piece));
                        piece.push(last);
                    }
                }
                cur = piece;
            }
        }
        lines.push(cur);
    }
    while lines.len() > 1 && lines.last().map_or(false, |l| l.is_empty()) {
        lines.pop();
    }
    lines
}

fn needed_height(n: usize, size: f32, leading: f32) -> f32 {
    if n == 0 {
        0.0
    } else {
        (n as f32 - 1.0) * size * leading + size
    }
}

/// Largest size in `[size0·min_ratio, size0]` at which `text` fits `width × height`.
/// Binary search, 12 iterations. If nothing fits, the minimum size is used and the overflow
/// is reported (QA turns it into a FAIL or an "ask" status).
pub fn fit(face: &Face, text: &str, width: f32, height: f32, size0: f32, leading: f32, min_ratio: f32) -> Fit {
    let leading = if leading.is_finite() && leading > 0.8 && leading < 3.0 { leading } else { 1.2 };
    let width = width.max(1.0) + 0.5; // tolerance for measurement rounding
    let tol = size0 * 0.25;
    let try_size = |s: f32| {
        let lines = wrap(face, text, width, s);
        let h = needed_height(lines.len(), s, leading);
        (lines, h)
    };
    let (l0, h0) = try_size(size0);
    if h0 <= height + tol {
        return Fit { width, size: size0, leading, lines: l0, overflow: 0.0 };
    }
    let (mut lo, mut hi) = (size0 * min_ratio, size0);
    let mut best: Option<(f32, Vec<String>)> = None;
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        let (l, h) = try_size(mid);
        if h <= height + tol {
            best = Some((mid, l));
            lo = mid;
        } else {
            hi = mid;
        }
    }
    match best {
        Some((s, l)) => Fit { width, size: s, leading, lines: l, overflow: 0.0 },
        None => {
            let s = size0 * min_ratio;
            let (l, h) = try_size(s);
            Fit { width, size: s, leading, overflow: (h - height - tol).max(0.0), lines: l }
        }
    }
}

/// White space around a block that the translation may grow into (concept, layer 12:
/// "розширення в білий простір"): to the right up to the text area edge or the nearest
/// obstacle, and down up to the next block or graphic. Graphics that contain the block
/// (backgrounds, boxes) are not obstacles.
pub fn free_box(part: &tdcat_ir::Part, b: &tdcat_ir::Block, page_w: f32, page_h: f32) -> [f32; 4] {
    let bb = b.bbox.unwrap_or([0.0, 0.0, 0.0, 0.0]);
    let contains = |o: &[f32; 4]| o[0] <= bb[0] + 1.0 && o[1] <= bb[1] + 1.0 && o[2] >= bb[2] - 1.0 && o[3] >= bb[3] - 1.0;
    let mut obstacles: Vec<[f32; 4]> = part.graphics.iter().filter(|g| !contains(g)).copied().collect();
    obstacles.extend(part.blocks.iter().filter(|o| o.id != b.id).filter_map(|o| o.bbox));
    // Text area: union of all text blocks, or page minus 1.5 cm margins.
    let text_right = part.blocks.iter().filter_map(|o| o.bbox).map(|o| o[2]).fold(page_w - 42.0, f32::max).min(page_w - 20.0);
    let text_bottom = part.blocks.iter().filter_map(|o| o.bbox).map(|o| o[3]).fold(page_h - 42.0, f32::max).min(page_h - 20.0);
    // If the block sits inside a box (graphic containing it), stay inside that box.
    let container =
        part.graphics.iter().filter(|g| contains(g)).min_by(|a, c| ((a[2] - a[0]) * (a[3] - a[1])).partial_cmp(&((c[2] - c[0]) * (c[3] - c[1]))).unwrap());
    let (mut right, mut bottom) = match container {
        Some(c) => (c[2] - 6.0, c[3] - 4.0),
        None => (text_right, text_bottom),
    };
    right = right.max(bb[2]);
    for o in &obstacles {
        let v_overlap = o[1] < bb[3] && o[3] > bb[1];
        if v_overlap && o[0] >= bb[2] - 1.0 {
            right = right.min(o[0] - 9.0);
        }
    }
    right = right.max(bb[2]);
    for o in &obstacles {
        let h_overlap = o[0] < right && o[2] > bb[0];
        if h_overlap && o[1] >= bb[3] - 1.0 {
            bottom = bottom.min(o[1] - 4.0);
        }
    }
    bottom = bottom.max(bb[3]);
    [bb[0], bb[1], right, bottom]
}

/// Fit strategy: original box at original size → grown box at original size → shrink
/// (≥ `min_ratio`) inside the grown box. Single-line blocks grow sideways only.
#[allow(clippy::too_many_arguments)]
pub fn fit_with_free(face: &Face, text: &str, bbox: &[f32; 4], free: &[f32; 4], n_lines: usize, size0: f32, leading: f32, min_ratio: f32) -> Fit {
    let (w0, h0) = (bbox[2] - bbox[0], bbox[3] - bbox[1]);
    let first = fit(face, text, w0, h0, size0, leading, 1.0);
    if first.overflow <= 0.0 && first.size >= size0 - 0.01 {
        return first;
    }
    let (wf, hf) = (free[2] - free[0], free[3] - free[1]);
    let grown_h = if n_lines <= 1 { h0 } else { hf };
    let grown = fit(face, text, wf, grown_h, size0, leading, 1.0);
    if grown.overflow <= 0.0 && grown.size >= size0 - 0.01 {
        return grown;
    }
    // Shrinking: try the original width first (keeps column geometry), then the grown box.
    let in_place = fit(face, text, w0, if n_lines <= 1 { h0 } else { hf.max(h0) }, size0, leading, min_ratio);
    if in_place.overflow <= 0.0 {
        return in_place;
    }
    fit(face, text, wf, hf.max(h0), size0, leading, min_ratio)
}
