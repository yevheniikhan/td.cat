//! # tdcat-ir
//!
//! The intermediate representation (IR) shared by every td.cat format reader and writer.
//!
//! One IR serves PDF, DOCX and PPTX:
//! `Document > Part (page | story | slide) > Block (paragraph, cell, shape text) > Segment`.
//!
//! * Styles, coordinates, quote policy and locked blocks live **only** here.
//!   Translation providers (DeepL, Gemini, Claude, Ollama, Trados, memoQ…) only ever see
//!   segment text with opaque inline tags such as `<g id="1">…</g>` and `<x id="2"/>`.
//! * Every block and segment has a stable ID derived from a structural anchor and a hash of
//!   the normalised source text, so a new version of the same document can reuse translations.
//! * A whole document snapshot is content-addressed (`Document::commit_id`), which gives the
//!   "versioned IR" described in the concept: each change of the IR is a new commit.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub mod xml;

/// IR schema version written into every snapshot.
pub const IR_VERSION: u32 = 1;

/// Source document format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocKind {
    Pdf,
    Docx,
    Pptx,
}

impl DocKind {
    pub fn from_path(path: &std::path::Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "pdf" => Some(DocKind::Pdf),
            "docx" | "docm" | "dotx" => Some(DocKind::Docx),
            "pptx" | "pptm" | "potx" => Some(DocKind::Pptx),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            DocKind::Pdf => "pdf",
            DocKind::Docx => "docx",
            DocKind::Pptx => "pptx",
        }
    }
}

/// Mode A (text-centric, reflow allowed) or mode B (layout-critical, page-for-page overlay).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Mode {
    A,
    #[default]
    B,
}

/// Kind of a part of the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartKind {
    /// PDF page (unit: pt).
    Page,
    /// Main DOCX story (`word/document.xml`).
    Story,
    Header,
    Footer,
    Footnotes,
    Endnotes,
    Comments,
    /// PPTX slide (unit: EMU).
    Slide,
    /// PPTX speaker notes.
    Notes,
    /// PDF document-level text: title, bookmarks (outline), annotation contents.
    Meta,
}

/// Block classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlockKind {
    Paragraph,
    Heading,
    ListItem,
    TableCell,
    Caption,
    PageHeader,
    PageFooter,
    PageNumber,
    Footnote,
    Formula,
    Code,
    Shape,
    Other,
}

/// Whether a block is to be translated (ITS 2.0 `translate`, plus "ask" for human review).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Translate {
    #[default]
    Yes,
    No,
    Ask,
}

/// Segment status, mapped to Trados (SDLXLIFF `conf`) and XLIFF 2.0 `state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SegStatus {
    #[default]
    NotTranslated,
    Translated,
    Reviewed,
    Approved,
    Rejected,
}

impl SegStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            SegStatus::NotTranslated => "not_translated",
            SegStatus::Translated => "translated",
            SegStatus::Reviewed => "reviewed",
            SegStatus::Approved => "approved",
            SegStatus::Rejected => "rejected",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "not_translated" | "initial" | "Draft" => SegStatus::NotTranslated,
            "translated" | "Translated" => SegStatus::Translated,
            "reviewed" | "ApprovedTranslation" => SegStatus::Reviewed,
            "approved" | "final" | "ApprovedSignOff" => SegStatus::Approved,
            "rejected" | "RejectedTranslation" | "RejectedSignOff" => SegStatus::Rejected,
            _ => return None,
        })
    }
    /// Allowed transitions (the CAT status machine). Approved can be re-opened only by an
    /// explicit edit, which is logged as an audit event by the caller.
    pub fn can_go_to(&self, next: SegStatus) -> bool {
        use SegStatus::*;
        matches!(
            (self, next),
            (NotTranslated, Translated)
                | (Translated, Reviewed)
                | (Translated, Rejected)
                | (Translated, Translated)
                | (Reviewed, Approved)
                | (Reviewed, Rejected)
                | (Reviewed, Translated)
                | (Approved, Translated)
                | (Rejected, Translated)
        )
    }
    /// SDLXLIFF `conf` value.
    pub fn sdl_conf(&self) -> &'static str {
        match self {
            SegStatus::NotTranslated => "Draft",
            SegStatus::Translated => "Translated",
            SegStatus::Reviewed => "ApprovedTranslation",
            SegStatus::Approved => "ApprovedSignOff",
            SegStatus::Rejected => "RejectedTranslation",
        }
    }
    /// XLIFF 2.0 `state` value.
    pub fn xliff2_state(&self) -> &'static str {
        match self {
            SegStatus::NotTranslated => "initial",
            SegStatus::Translated | SegStatus::Rejected => "translated",
            SegStatus::Reviewed => "reviewed",
            SegStatus::Approved => "final",
        }
    }
}

/// Where a target text came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    #[default]
    None,
    Tm,
    Mt,
    Human,
    DocumentMatch,
    Cat,
}

/// Colour in the source colour space (PDF keeps CMYK for print).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Color {
    Rgb(u8, u8, u8),
    /// Components ×1000.
    Cmyk(u16, u16, u16, u16),
}

impl Color {
    pub fn to_css(&self) -> String {
        match self {
            Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
            Color::Cmyk(c, m, y, k) => format!("cmyk({c},{m},{y},{k})"),
        }
    }
}

/// Visual style of a run of text. Lives only inside td.cat; providers never see it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Style {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub based_on: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_pt: Option<f32>,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub underline: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    /// Raw OOXML run properties (`w:rPr` / `a:rPr`) for exact write-back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
}

/// Quote and apostrophe policy. `preserve` keeps the source code points, `target-uk`
/// enforces Ukrainian typography («…» outside, „…“ inside, apostrophe configurable).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotePolicy {
    pub name: String,
    pub open: char,
    pub close: char,
    pub inner_open: char,
    pub inner_close: char,
    pub apostrophe: char,
}

impl QuotePolicy {
    pub fn preserve() -> Self {
        QuotePolicy { name: "preserve".into(), open: '\u{201C}', close: '\u{201D}', inner_open: '\u{2018}', inner_close: '\u{2019}', apostrophe: '\u{2019}' }
    }
    pub fn target_uk() -> Self {
        QuotePolicy { name: "target-uk".into(), open: '«', close: '»', inner_open: '„', inner_close: '“', apostrophe: '\u{2019}' }
    }
    pub fn by_name(name: &str) -> Self {
        match name {
            "target-uk" => Self::target_uk(),
            "target-uk-02bc" => QuotePolicy { name: "target-uk-02bc".into(), apostrophe: '\u{02BC}', ..Self::target_uk() },
            _ => Self::preserve(),
        }
    }
}

impl Default for QuotePolicy {
    fn default() -> Self {
        Self::preserve()
    }
}

/// Meaning of an opaque inline tag. Only the `id` ever leaves td.cat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TagDef {
    pub id: String,
    /// `g` (paired) or `x` (standalone).
    pub kind: TagKind,
    /// Short human label for the editor (e.g. `b`, `i`, `link`, `tab`, `img`).
    pub label: String,
    /// Style ID for paired formatting tags.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    /// Verbatim XML this tag stands for (OOXML write-back).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_open: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_close: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagKind {
    G,
    X,
}

/// A text line of a PDF block with its geometry (for overlay assembly and QA).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub bbox: [f32; 4],
    pub baseline: f32,
    pub text: String,
    pub style: String,
}

/// The translation unit. Source and target are inline markup: escaped text plus opaque tags.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub id: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default)]
    pub status: SegStatus,
    #[serde(default)]
    pub origin: Origin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_score: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default)]
    pub locked: bool,
    /// SHA-256 (first 16 hex) of the normalised source text.
    pub src_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Segment {
    pub fn new(anchor: &str, source: String) -> Self {
        let src_hash = text_hash(&source);
        Segment {
            id: short_hash(&format!("{anchor}|{src_hash}")),
            source,
            target: None,
            status: SegStatus::NotTranslated,
            origin: Origin::None,
            match_score: None,
            provider: None,
            locked: false,
            src_hash,
            note: None,
        }
    }
    /// Target if present, else the source (what gets assembled for untranslated segments).
    pub fn effective(&self) -> &str {
        self.target.as_deref().unwrap_or(&self.source)
    }
}

/// A block: paragraph, table cell, text frame, PDF text block.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub id: String,
    pub kind: BlockKind,
    /// Index of this block in its part (stable structural anchor).
    pub ord: u32,
    /// `[x0, y0, x1, y1]`: pt for PDF (top-left origin), EMU for PPTX, absent for DOCX.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f32; 4]>,
    #[serde(default)]
    pub z: u32,
    #[serde(default)]
    pub translate: Translate,
    /// Why the classifier decided `translate` (shown in the review screen).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// For locked blocks: hash of the original content that must survive unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_hash: Option<String>,
    /// Dominant style of the block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(default)]
    pub tags: Vec<TagDef>,
    pub segments: Vec<Segment>,
    /// PDF only: line geometry used by the overlay writer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<Line>,
    /// Format-specific locator (e.g. `p:17` for the 17th paragraph of an OOXML part).
    #[serde(default)]
    pub locator: String,
    /// Segment separator used when segments are joined back into a block.
    #[serde(default = "default_joiner")]
    pub joiner: String,
    /// Table cells: `[table, row, column]` within the part (used by mode A to rebuild tables).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<[u32; 3]>,
    /// Headings: outline level (1 = top), when the source states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<u8>,
}

fn default_joiner() -> String {
    " ".into()
}

impl Block {
    /// Source markup of the whole block.
    pub fn source(&self) -> String {
        self.segments.iter().map(|s| s.source.as_str()).collect::<Vec<_>>().join(&self.joiner)
    }
    /// Target markup of the whole block (untranslated segments fall back to source).
    pub fn target(&self) -> String {
        self.segments.iter().map(|s| s.effective()).collect::<Vec<_>>().join(&self.joiner)
    }
    pub fn is_translated(&self) -> bool {
        self.segments.iter().all(|s| s.target.is_some())
    }
    pub fn tag(&self, id: &str) -> Option<&TagDef> {
        self.tags.iter().find(|t| t.id == id)
    }
}

/// Page, story or slide.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    /// `page:0`, `word/document.xml`, `ppt/slides/slide1.xml`…
    pub name: String,
    pub kind: PartKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    /// `pt` or `emu`.
    #[serde(default)]
    pub unit: String,
    pub blocks: Vec<Block>,
    /// PDF only: bboxes of vector paths and images (obstacles when text grows into white space).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graphics: Vec<[f32; 4]>,
}

/// The whole document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub version: u32,
    /// Original file name.
    pub src: String,
    pub kind: DocKind,
    /// SHA-256 of the original bytes.
    pub sha256: String,
    pub src_lang: String,
    pub tgt_lang: String,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub quote_policy: QuotePolicy,
    #[serde(default)]
    pub styles: Vec<Style>,
    pub parts: Vec<Part>,
    #[serde(default)]
    pub meta: BTreeMap<String, String>,
}

impl Document {
    pub fn new(src: &str, kind: DocKind, bytes: &[u8]) -> Self {
        Document {
            version: IR_VERSION,
            src: src.to_string(),
            kind,
            sha256: hex::encode(Sha256::digest(bytes)),
            src_lang: "en".into(),
            tgt_lang: "uk".into(),
            mode: Mode::B,
            quote_policy: QuotePolicy::preserve(),
            styles: vec![],
            parts: vec![],
            meta: BTreeMap::new(),
        }
    }

    /// Register a style; identical styles are de-duplicated. Returns the style ID.
    pub fn intern_style(&mut self, mut style: Style) -> String {
        for s in &self.styles {
            let mut probe = style.clone();
            probe.id = s.id.clone();
            if &probe == s {
                return s.id.clone();
            }
        }
        style.id = format!("s{}", self.styles.len() + 1);
        let id = style.id.clone();
        self.styles.push(style);
        id
    }

    pub fn style(&self, id: &str) -> Option<&Style> {
        self.styles.iter().find(|s| s.id == id)
    }

    pub fn blocks(&self) -> impl Iterator<Item = (&Part, &Block)> {
        self.parts.iter().flat_map(|p| p.blocks.iter().map(move |b| (p, b)))
    }

    pub fn segments(&self) -> impl Iterator<Item = &Segment> {
        self.parts.iter().flat_map(|p| p.blocks.iter()).flat_map(|b| b.segments.iter())
    }

    /// Segments of blocks marked `translate = yes`.
    pub fn translatable(&self) -> impl Iterator<Item = (&Block, &Segment)> {
        self.parts
            .iter()
            .flat_map(|p| p.blocks.iter())
            .filter(|b| b.translate == Translate::Yes)
            .flat_map(|b| b.segments.iter().map(move |s| (b, s)))
            .filter(|(_, s)| !s.locked)
    }

    pub fn segment_mut(&mut self, id: &str) -> Option<&mut Segment> {
        self.parts.iter_mut().flat_map(|p| p.blocks.iter_mut()).flat_map(|b| b.segments.iter_mut()).find(|s| s.id == id)
    }

    pub fn block_of_segment(&self, seg_id: &str) -> Option<&Block> {
        self.parts.iter().flat_map(|p| p.blocks.iter()).find(|b| b.segments.iter().any(|s| s.id == seg_id))
    }

    /// Previous/next segment source hashes (for context matches, "101 %").
    pub fn context_of(&self, seg_id: &str) -> (Option<String>, Option<String>) {
        let all: Vec<&Segment> = self.segments().collect();
        let Some(i) = all.iter().position(|s| s.id == seg_id) else {
            return (None, None);
        };
        let prev = if i > 0 { Some(all[i - 1].src_hash.clone()) } else { None };
        let next = all.get(i + 1).map(|s| s.src_hash.clone());
        (prev, next)
    }

    /// Counts: (segments total, translatable, translated, words in translatable source).
    pub fn stats(&self) -> Stats {
        let mut st = Stats::default();
        for p in &self.parts {
            for b in &p.blocks {
                for s in &b.segments {
                    st.segments += 1;
                    if b.translate == Translate::Yes && !s.locked {
                        st.translatable += 1;
                        st.words += count_words(&s.source);
                        if s.target.is_some() {
                            st.translated += 1;
                        }
                        if s.status == SegStatus::Approved {
                            st.approved += 1;
                        }
                    } else {
                        st.locked += 1;
                    }
                }
            }
        }
        st
    }

    /// Canonical JSON (stable field order, no whitespace).
    pub fn canonical_json(&self) -> String {
        serde_json::to_string(self).expect("IR serialises")
    }

    /// Content address of this snapshot (the IR "commit").
    pub fn commit_id(&self) -> String {
        hex::encode(Sha256::digest(self.canonical_json().as_bytes()))
    }

    pub fn to_json_pretty(&self) -> String {
        serde_json::to_string_pretty(self).expect("IR serialises")
    }

    pub fn from_json(s: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(s)?)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub segments: usize,
    pub translatable: usize,
    pub translated: usize,
    pub approved: usize,
    pub locked: usize,
    pub words: usize,
}

/// Normalise text for hashing: strip tags, collapse whitespace, lowercase.
pub fn normalise(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut in_tag = false;
    for c in markup.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            _ => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// 16-hex-digit hash of normalised text.
pub fn text_hash(markup: &str) -> String {
    hex::encode(&Sha256::digest(normalise(markup).as_bytes())[..8])
}

/// 12-hex-digit hash of an arbitrary string (IDs).
pub fn short_hash(s: &str) -> String {
    hex::encode(&Sha256::digest(s.as_bytes())[..6])
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Word count of the text content of inline markup.
pub fn count_words(markup: &str) -> usize {
    let mut n = 0;
    let mut in_tag = false;
    let mut in_word = false;
    for c in markup.chars() {
        match c {
            '<' => {
                in_tag = true;
                in_word = false;
            }
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            c if c.is_alphanumeric() => {
                if !in_word {
                    n += 1;
                    in_word = true;
                }
            }
            '\'' | '\u{2019}' | '\u{02BC}' | '-' if in_word => {}
            _ => in_word = false,
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_ids_and_hashes() {
        let a = Segment::new("word/document.xml#p:3", "We computed <g id=\"1\">NDVI</g>.".into());
        let b = Segment::new("word/document.xml#p:3", "We  computed NDVI.".into());
        assert_eq!(a.src_hash, b.src_hash, "tags and whitespace don't change the hash");
        assert_eq!(a.id, b.id);
        assert_eq!(a.id.len(), 12);
    }

    #[test]
    fn status_machine() {
        use SegStatus::*;
        assert!(NotTranslated.can_go_to(Translated));
        assert!(!NotTranslated.can_go_to(Approved));
        assert!(Approved.can_go_to(Translated));
        assert_eq!(Reviewed.sdl_conf(), "ApprovedTranslation");
        assert_eq!(Approved.xliff2_state(), "final");
    }

    #[test]
    fn words() {
        assert_eq!(count_words("We computed <g id=\"1\">NDVI</g> from Sentinel-2."), 5);
        assert_eq!(count_words("м'ята і об'єм"), 3);
    }

    #[test]
    fn commit_changes_with_content() {
        let mut d = Document::new("a.docx", DocKind::Docx, b"x");
        let c1 = d.commit_id();
        d.tgt_lang = "de".into();
        assert_ne!(c1, d.commit_id());
    }
}

// ----------------------------------------------------------------------------------------
// Versioning (concept: Merkle tree over segments, JSON-Patch diffs)
// ----------------------------------------------------------------------------------------

fn h2(a: &str, b: &str) -> String {
    sha256_hex(format!("{a}{b}").as_bytes())
}

/// Merkle root: segment leaves (id, source, target, status) → blocks → parts → document.
/// Equal roots mean equal translation state; a changed segment changes one path only.
pub fn merkle_root(doc: &Document) -> String {
    let fold = |hs: Vec<String>| -> String {
        if hs.is_empty() {
            return sha256_hex(b"");
        }
        let mut level = hs;
        while level.len() > 1 {
            level = level.chunks(2).map(|c| if c.len() == 2 { h2(&c[0], &c[1]) } else { c[0].clone() }).collect();
        }
        level.pop().unwrap()
    };
    let parts: Vec<String> = doc
        .parts
        .iter()
        .map(|p| {
            fold(
                p.blocks
                    .iter()
                    .map(|b| {
                        fold(
                            b.segments
                                .iter()
                                .map(|s| {
                                    sha256_hex(
                                        format!("{}\u{1}{}\u{1}{}\u{1}{}", s.id, s.source, s.target.as_deref().unwrap_or(""), s.status.as_str()).as_bytes(),
                                    )
                                })
                                .collect(),
                        )
                    })
                    .collect(),
            )
        })
        .collect();
    fold(parts)
}

/// One change between two versions, JSON-Patch style (RFC 6902 ops on a segment-keyed view).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PatchOp {
    pub op: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// Segment-level diff `a → b`: targets, statuses, block decisions.
pub fn diff(a: &Document, b: &Document) -> Vec<PatchOp> {
    let mut out = vec![];
    let am: BTreeMap<&str, &Segment> = a.segments().map(|s| (s.id.as_str(), s)).collect();
    let bm: BTreeMap<&str, &Segment> = b.segments().map(|s| (s.id.as_str(), s)).collect();
    for (id, sb) in &bm {
        match am.get(id) {
            None => out.push(PatchOp { op: "add".into(), path: format!("/segments/{id}"), from: None, value: Some(sb.source.clone()) }),
            Some(sa) => {
                if sa.target != sb.target {
                    let op = if sa.target.is_none() {
                        "add"
                    } else if sb.target.is_none() {
                        "remove"
                    } else {
                        "replace"
                    };
                    out.push(PatchOp { op: op.into(), path: format!("/segments/{id}/target"), from: sa.target.clone(), value: sb.target.clone() });
                }
                if sa.status != sb.status {
                    out.push(PatchOp {
                        op: "replace".into(),
                        path: format!("/segments/{id}/status"),
                        from: Some(sa.status.as_str().into()),
                        value: Some(sb.status.as_str().into()),
                    });
                }
            }
        }
    }
    for id in am.keys().filter(|id| !bm.contains_key(*id)) {
        out.push(PatchOp { op: "remove".into(), path: format!("/segments/{id}"), from: Some(am[id].source.clone()), value: None });
    }
    let ab: BTreeMap<&str, &Block> = a.blocks().map(|(_, bl)| (bl.id.as_str(), bl)).collect();
    for (_, bb) in b.blocks() {
        if let Some(ba) = ab.get(bb.id.as_str()) {
            if ba.translate != bb.translate {
                out.push(PatchOp {
                    op: "replace".into(),
                    path: format!("/blocks/{}/translate", bb.id),
                    from: Some(format!("{:?}", ba.translate).to_lowercase()),
                    value: Some(format!("{:?}", bb.translate).to_lowercase()),
                });
            }
        }
    }
    out
}
