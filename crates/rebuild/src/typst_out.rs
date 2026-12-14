//! Semantic model → Typst markup → PDF (embedded Typst compiler, no external tools).

use crate::model::*;
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::sync::OnceLock;
use tdcat_ir::{TagDef, TagKind};
use tdcat_segment as seg;
use typst::diag::{FileError, FileResult};
use typst::foundations::{Bytes, Datetime};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};
use typst_kit::fonts::FontStore;

/// Fonts bundled into td.cat (PT Serif, PT Sans: ParaType, OFL 1.1) plus Typst's own
/// (DejaVu Sans Mono, New Computer Modern for maths). Only these are used by default, so the
/// same IR gives byte-identical PDFs on every machine.
pub const BUNDLED_FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/PTSerif_400Regular.ttf"),
    include_bytes!("../../../assets/fonts/PTSerif_400Regular_Italic.ttf"),
    include_bytes!("../../../assets/fonts/PTSerif_700Bold.ttf"),
    include_bytes!("../../../assets/fonts/PTSerif_700Bold_Italic.ttf"),
    include_bytes!("../../../assets/fonts/PTSans_400Regular.ttf"),
    include_bytes!("../../../assets/fonts/PTSans_400Regular_Italic.ttf"),
    include_bytes!("../../../assets/fonts/PTSans_700Bold.ttf"),
    include_bytes!("../../../assets/fonts/PTSans_700Bold_Italic.ttf"),
];

static SYSTEM_FONTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Allow system fonts (original typefaces) at the cost of reproducibility across machines.
/// Must be set before the first rebuild in the process.
pub fn use_system_fonts(on: bool) {
    SYSTEM_FONTS.store(on, std::sync::atomic::Ordering::SeqCst);
}

fn fonts() -> &'static FontStore {
    static STORE: OnceLock<FontStore> = OnceLock::new();
    STORE.get_or_init(|| {
        let mut s = FontStore::new();
        for b in BUNDLED_FONTS {
            s.extend(Font::iter(Bytes::new(*b)).map(|f| {
                let info = f.info().clone();
                (f, info)
            }));
        }
        s.extend(typst_kit::fonts::embedded());
        if SYSTEM_FONTS.load(std::sync::atomic::Ordering::SeqCst) {
            s.extend(typst_kit::fonts::system());
        }
        s
    })
}

struct TdWorld {
    library: LazyHash<Library>,
    main: FileId,
    source: Source,
    files: HashMap<FileId, Bytes>,
}

impl World for TdWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }
    fn book(&self) -> &LazyHash<FontBook> {
        fonts().book()
    }
    fn main(&self) -> FileId {
        self.main
    }
    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main {
            Ok(self.source.clone())
        } else {
            Err(FileError::NotFound(std::path::PathBuf::from("source")))
        }
    }
    fn file(&self, id: FileId) -> FileResult<Bytes> {
        self.files.get(&id).cloned().ok_or_else(|| FileError::NotFound(std::path::PathBuf::from("asset")))
    }
    fn font(&self, index: usize) -> Option<Font> {
        fonts().font(index)
    }
    fn today(&self, _offset: Option<typst::foundations::Duration>) -> Option<Datetime> {
        None
    }
}

fn file_id(name: &str) -> FileId {
    RootedPath::new(VirtualRoot::Project, VirtualPath::new(name).expect("valid path")).intern()
}

/// Escape plain text for Typst markup.
pub fn esc(text: &str) -> String {
    let mut s = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '\\' | '*' | '_' | '`' | '#' | '$' | '<' | '>' | '@' | '[' | ']' | '~' | '=' | '-' | '+' | '/' | '\'' | '"' => {
                s.push('\\');
                s.push(c);
            }
            '\n' => s.push_str(" \\\n"),
            '\t' => s.push(' '),
            _ => s.push(c),
        }
    }
    s
}

fn str_lit(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Inline markup with opaque tags → Typst (bold/italic/sup/sub/links from tag meaning).
pub fn rich_to_typst(r: &Rich) -> String {
    let find = |id: &str| -> Option<&TagDef> { r.tags.iter().find(|t| t.id == id) };
    let mut out = String::new();
    let mut stack: Vec<String> = vec![];
    for it in seg::parse(&r.markup) {
        match it {
            seg::Inline::Text(t) => out.push_str(&esc(&t)),
            seg::Inline::Open(id) => {
                let label = find(&id).map(|t| t.label.as_str()).unwrap_or("");
                let mut closers = String::new();
                let mut open = String::new();
                if label.contains('b') && !label.contains("sub") {
                    open.push_str("#strong[");
                    closers.push(']');
                }
                if label.split('+').any(|l| l == "i") {
                    open.push_str("#emph[");
                    closers.push(']');
                }
                if label.contains("sup") {
                    open.push_str("#super[");
                    closers.push(']');
                }
                if label.contains("sub") {
                    open.push_str("#sub[");
                    closers.push(']');
                }
                if label.split('+').any(|l| l == "u") {
                    open.push_str("#underline[");
                    closers.push(']');
                }
                out.push_str(&open);
                stack.push(closers);
            }
            seg::Inline::Close(_) => {
                if let Some(c) = stack.pop() {
                    out.push_str(&c);
                }
            }
            seg::Inline::Empty(id) => {
                if let Some(t) = find(&id) {
                    if t.kind == TagKind::X && (t.label == "br" || t.label == "tab") {
                        out.push_str(if t.label == "br" { " \\\n" } else { " " });
                    }
                }
            }
        }
    }
    for c in stack.into_iter().rev() {
        out.push_str(&c);
    }
    out
}

fn color(c: &Option<[u8; 3]>) -> Option<String> {
    c.map(|[r, g, b]| format!("rgb({r}, {g}, {b})"))
}

/// The rebuild's design system: one body size, a fixed heading scale, spacing in em, margins
/// on a 2 mm grid, bundled typefaces. Every value derives from the model alone, so the same
/// document always gives the same layout.
#[derive(Clone, Debug)]
pub struct Design {
    pub body: f32,
    pub scale: [f32; 4],
    pub margins: [f32; 4],
    pub body_font: &'static str,
    pub head_font: &'static str,
}

impl Design {
    pub fn of(m: &Model) -> Design {
        // documents: 9–12.5 pt; slides and other landscape pages scale with the page height
        let slide = m.page_w > m.page_h;
        let max = if slide { (m.page_h / 22.0).max(12.5) } else { 12.5 };
        let base = if slide { m.body_size.max(m.page_h / 26.0) } else { m.body_size };
        let body = ((base * 2.0).round() / 2.0).clamp(9.0, max);
        let mm2 = 72.0 / 25.4 * 2.0;
        let snap = |v: f32| ((v / mm2).round() * mm2).clamp(42.5, 85.0);
        Design {
            body,
            scale: [body * 1.75, body * 1.4, body * 1.18, body * 1.05],
            margins: [snap(m.margins[0]), snap(m.margins[1]), snap(m.margins[2]), snap(m.margins[3])],
            body_font: if m.serif { "PT Serif" } else { "PT Sans" },
            head_font: "PT Sans",
        }
    }
    /// Paragraph sizes snap to two steps: body, or small (notes, footnotes).
    fn text_size(&self, s: f32) -> Option<f32> {
        if s < self.body * 0.9 {
            Some((self.body * 0.85 * 2.0).round() / 2.0)
        } else {
            None
        }
    }
}

/// Generate the Typst source and the asset table (figures).
pub fn to_typst(m: &Model) -> (String, Vec<(String, Vec<u8>)>) {
    let d = Design::of(m);
    let mut src = String::new();
    let mut assets = vec![];
    let lang = m.lang.split(['-', '_']).next().unwrap_or("uk");
    src.push_str(&format!("#set document(title: {}, date: none)\n", str_lit(&m.title)));
    let header = m
        .header
        .as_ref()
        .map(|h| {
            format!(
                "header: [ #set text(size: {:.1}pt, fill: luma(110), font: \"{}\"); {} #v(-0.55em) #line(length: 100%, stroke: 0.4pt + luma(170)) ],",
                d.body * 0.8,
                d.head_font,
                rich_to_typst(h)
            )
        })
        .unwrap_or_default();
    let footer = if m.page_numbers || m.footer.is_none() {
        format!("footer: context align(center, text(size: {:.1}pt, fill: luma(90), counter(page).display(\"1\"))),", d.body * 0.8)
    } else {
        format!("footer: align(center, text(size: {:.1}pt, fill: luma(90))[{}]),", d.body * 0.8, rich_to_typst(m.footer.as_ref().unwrap()))
    };
    src.push_str(&format!(
        "#set page(width: {:.2}pt, height: {:.2}pt, margin: (left: {:.2}pt, top: {:.2}pt, right: {:.2}pt, bottom: {:.2}pt), columns: {}, {header} {footer})\n",
        m.page_w, m.page_h, d.margins[0], d.margins[1], d.margins[2], d.margins[3], m.columns
    ));
    src.push_str(&format!(
        "#set text(font: (\"{}\", \"PT Sans\", \"New Computer Modern\"), size: {:.1}pt, lang: {}, hyphenate: true, fallback: true)\n",
        d.body_font,
        d.body,
        str_lit(lang)
    ));
    src.push_str("#set par(justify: true, leading: 0.62em, spacing: 0.95em)\n");
    src.push_str("#set heading(numbering: none)\n");
    src.push_str(&format!("#show heading: set text(font: \"{}\", weight: \"bold\")\n", d.head_font));
    src.push_str("#show heading: set block(above: 1.5em, below: 0.7em, sticky: true)\n");
    let mut colours: std::collections::BTreeMap<u8, String> = Default::default();
    for it in &m.items {
        if let Item::Heading { level, color: Some(c), .. } = it {
            colours.entry(*level).or_insert_with(|| format!("rgb({}, {}, {})", c[0], c[1], c[2]));
        }
    }
    for lvl in 1..=4u8 {
        let fill = colours.get(&lvl).cloned().map(|c| format!(", fill: {c}")).unwrap_or_default();
        src.push_str(&format!("#show heading.where(level: {lvl}): set text(size: {:.1}pt{fill})\n", d.scale[lvl as usize - 1]));
    }
    src.push_str("#set list(indent: 0.8em, body-indent: 0.5em, spacing: 0.55em)\n#set enum(indent: 0.8em, body-indent: 0.5em, spacing: 0.55em)\n");
    src.push_str(&format!(
        "#show figure.caption: set text(size: {:.1}pt, style: \"italic\", fill: luma(70))\n#set figure(gap: 0.7em, numbering: none)\n#show figure: set block(above: 1.2em, below: 1.2em, breakable: false)\n",
        d.body * 0.85
    ));
    src.push_str("#set table(stroke: 0.4pt + luma(150), inset: (x: 5pt, y: 3.5pt))\n\n");

    let avail = m.page_w - d.margins[0] - d.margins[2];
    let col_w = if m.columns > 1 { (avail - 12.0) / m.columns as f32 } else { avail };
    let mut used_caption = vec![false; m.items.len()];
    for (i, it) in m.items.iter().enumerate() {
        match it {
            Item::Heading { level, text, .. } => {
                src.push_str(&format!("{} {}\n\n", "=".repeat((*level).clamp(1, 4) as usize), rich_to_typst(text)));
            }
            Item::Para { text, size, bold, italic, color: c, align, dir_rtl } => {
                let mut body = rich_to_typst(text);
                if *bold {
                    body = format!("#strong[{body}]");
                }
                if *italic {
                    body = format!("#emph[{body}]");
                }
                let mut args = vec![];
                if let Some(sz) = d.text_size(*size) {
                    args.push(format!("size: {sz:.1}pt"));
                }
                if let Some(col) = color(c) {
                    args.push(format!("fill: {col}"));
                }
                if *dir_rtl {
                    args.push("dir: rtl".into());
                }
                if !args.is_empty() {
                    body = format!("#text({})[{body}]", args.join(", "));
                }
                body = match align {
                    Align::Center => format!("#align(center)[{body}]"),
                    Align::Right => format!("#align(right)[{body}]"),
                    _ => body,
                };
                src.push_str(&body);
                src.push_str("\n\n");
            }
            Item::ListItem { text, ordered, level, .. } => {
                let mark = if *ordered { "+" } else { "-" };
                src.push_str(&format!("{}{} {}\n", "  ".repeat(*level as usize), mark, rich_to_typst(text)));
                if !matches!(m.items.get(i + 1), Some(Item::ListItem { .. })) {
                    src.push('\n');
                }
            }
            Item::Table { rows, .. } => {
                let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                let caption = caption_near(m, i, &mut used_caption);
                src.push_str(&format!(
                    "#figure(kind: table, {}table(columns: {cols}, align: left,\n",
                    caption.map(|c| format!("caption: [{c}], ")).unwrap_or_default()
                ));
                for (ri, row) in rows.iter().enumerate() {
                    for c in 0..cols {
                        let cell = row.get(c).map(|ps| ps.iter().map(rich_to_typst).collect::<Vec<_>>().join(" \\\n")).unwrap_or_default();
                        if ri == 0 && rows.len() > 1 {
                            src.push_str(&format!("  [#strong[{cell}]],\n"));
                        } else {
                            src.push_str(&format!("  [{cell}],\n"));
                        }
                    }
                }
                src.push_str("))\n\n");
            }
            Item::Figure { png, width_pt, .. } => {
                let name = format!("/fig{i}.png");
                assets.push((name.clone(), png.clone()));
                let w = width_pt.min(col_w);
                let caption = caption_near(m, i, &mut used_caption);
                src.push_str(&format!(
                    "#figure(image({}, width: {w:.1}pt){})\n\n",
                    str_lit(&name),
                    caption.map(|c| format!(", caption: [{c}]")).unwrap_or_default()
                ));
            }
            Item::Caption { text } => {
                if !used_caption[i] && !matches!(m.items.get(i + 1), Some(Item::Figure { .. } | Item::Table { .. })) {
                    src.push_str(&format!(
                        "#align(center, text(size: {:.1}pt, style: \"italic\", fill: luma(70))[{}])\n\n",
                        d.body * 0.85,
                        rich_to_typst(text)
                    ));
                    used_caption[i] = true;
                }
            }
            Item::Rule => {
                // a rule right under the running header duplicates the header's own line
                let at_top = i == 0 || matches!(m.items.get(i.wrapping_sub(1)), Some(Item::PageBreak));
                if !(at_top && m.header.is_some()) {
                    src.push_str("#line(length: 100%, stroke: 0.5pt + luma(160))\n\n");
                }
            }
            Item::Verbatim { text, .. } => src.push_str(&format!("#text(font: \"DejaVu Sans Mono\", size: {:.1}pt)[{}]\n\n", d.body * 0.9, esc(text))),
            Item::PageBreak => src.push_str("#pagebreak(weak: true)\n"),
        }
    }
    (src, assets)
}

/// The caption that belongs to the figure/table at `i`: the next item, else the previous one.
fn caption_near(m: &Model, i: usize, used: &mut [bool]) -> Option<String> {
    for j in [i + 1, i.wrapping_sub(1)] {
        if let Some(Item::Caption { text }) = m.items.get(j) {
            if !used[j] {
                used[j] = true;
                return Some(rich_to_typst(text));
            }
        }
    }
    None
}

/// Compile Typst source to PDF bytes.
pub fn compile(source: &str, assets: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    let main = file_id("/main.typ");
    let mut files = HashMap::new();
    for (name, bytes) in assets {
        files.insert(file_id(name), Bytes::new(bytes.clone()));
    }
    let world = TdWorld { library: LazyHash::new(Library::default()), main, source: Source::new(main, source.to_string()), files };
    let warned = typst::compile::<typst_layout::PagedDocument>(&world);
    let doc = warned.output.map_err(|errs| anyhow!("Typst: {}", errs.iter().map(|e| e.message.to_string()).collect::<Vec<_>>().join("; ")))?;
    let pdf = typst_pdf::pdf(&doc, &typst_pdf::PdfOptions::default())
        .map_err(|errs| anyhow!("Typst PDF: {}", errs.iter().map(|e| e.message.to_string()).collect::<Vec<_>>().join("; ")))?;
    Ok(pdf)
}

/// Model → PDF (mode A).
pub fn render_pdf(m: &Model) -> Result<(Vec<u8>, String)> {
    let (src, assets) = to_typst(m);
    let pdf = compile(&src, &assets)?;
    Ok((pdf, src))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_and_compile() {
        let m = Model {
            title: "t".into(),
            lang: "uk".into(),
            page_w: 595.0,
            page_h: 842.0,
            margins: [56.0; 4],
            body_size: 11.0,
            serif: false,
            font_hint: String::new(),
            justify: true,
            columns: 1,
            header: Some(Rich { markup: "Щорічний звіт".into(), tags: vec![] }),
            footer: None,
            page_numbers: true,
            items: vec![
                Item::Heading {
                    level: 1, text: Rich { markup: "Зміна лісового покриву".into(), tags: vec![] }, size: 18.0, color: Some([22, 101, 52])
                },
                Item::Para {
                    text: Rich {
                        markup: "Ми обчислили <g id=\"1\">NDVI</g> за знімками Sentinel-2 [3, 4] #1 *зірка* та «лапки» — 91,4 %.".into(),
                        tags: vec![TagDef { id: "1".into(), kind: TagKind::G, label: "b".into(), style: None, raw_open: None, raw_close: None }],
                    },
                    size: 11.0,
                    bold: false,
                    italic: false,
                    color: None,
                    align: Align::Justify,
                    dir_rtl: false,
                },
                Item::ListItem { text: Rich { markup: "перший пункт".into(), tags: vec![] }, ordered: false, level: 0, size: 11.0 },
                Item::ListItem { text: Rich { markup: "другий пункт".into(), tags: vec![] }, ordered: false, level: 0, size: 11.0 },
                Item::Table {
                    rows: vec![vec![vec![Rich { markup: "Порода".into(), tags: vec![] }], vec![Rich { markup: "Площа, га".into(), tags: vec![] }]]],
                    size: 10.0,
                },
                Item::Rule,
            ],
        };
        let (src, _) = to_typst(&m);
        assert!(src.contains("#strong[NDVI]"), "{src}");
        assert!(src.contains("\\[3, 4\\] \\#1 \\*зірка\\*"));
        let (pdf, _) = render_pdf(&m).unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        assert!(pdf.len() > 1000);
    }
}
