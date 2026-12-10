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

/// Fonts are scanned once per process (system scan is slow on Windows).
fn fonts() -> &'static FontStore {
    static STORE: OnceLock<FontStore> = OnceLock::new();
    STORE.get_or_init(|| {
        let mut s = FontStore::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(d) = exe.parent() {
                let dir = d.join("fonts");
                if dir.exists() {
                    s.extend(typst_kit::fonts::scan(&dir));
                }
            }
        }
        s.extend(typst_kit::fonts::system());
        s.extend(typst_kit::fonts::embedded());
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

/// Generate the Typst source and the asset table (figures).
pub fn to_typst(m: &Model) -> (String, Vec<(String, Vec<u8>)>) {
    let mut src = String::new();
    let mut assets = vec![];
    let fonts = if m.serif {
        r#"("Times New Roman", "Liberation Serif", "Tinos", "PT Serif", "Noto Serif", "DejaVu Serif", "Libertinus Serif")"#
    } else {
        r#"("Arial", "Liberation Sans", "Arimo", "Segoe UI", "PT Sans", "Noto Sans", "DejaVu Sans", "Libertinus Serif")"#
    };
    let hint = m.font_hint.split(['-', ',']).next().unwrap_or("").trim();
    let fonts = if !hint.is_empty() && !hint.contains(' ') && hint.chars().all(|c| c.is_ascii_alphanumeric()) {
        format!("({}, {}", str_lit(hint), &fonts[1..])
    } else {
        fonts.to_string()
    };
    src.push_str(&format!("#set document(title: {})\n", str_lit(&m.title)));
    let header = m
        .header
        .as_ref()
        .map(|h| format!("header: align(left, text(size: {:.1}pt, fill: rgb(110,110,110))[{}]),", m.body_size * 0.8, rich_to_typst(h)))
        .unwrap_or_default();
    let footer = if m.page_numbers {
        format!("numbering: \"1\", number-align: center,")
    } else {
        m.footer.as_ref().map(|f| format!("footer: align(center, text(size: {:.1}pt)[{}]),", m.body_size * 0.8, rich_to_typst(f))).unwrap_or_default()
    };
    src.push_str(&format!(
        "#set page(width: {:.2}pt, height: {:.2}pt, margin: (left: {:.1}pt, top: {:.1}pt, right: {:.1}pt, bottom: {:.1}pt), columns: {}, {} {})\n",
        m.page_w, m.page_h, m.margins[0], m.margins[1], m.margins[2], m.margins[3], m.columns, header, footer
    ));
    let lang = m.lang.split(['-', '_']).next().unwrap_or("uk");
    src.push_str(&format!("#set text(font: {fonts}, size: {:.2}pt, lang: {}, hyphenate: true, fallback: true)\n", m.body_size, str_lit(lang)));
    src.push_str(&format!("#set par(justify: {}, leading: 0.62em, spacing: 0.9em)\n", m.justify));
    src.push_str("#set heading(numbering: none)\n#show heading: set block(above: 1.2em, below: 0.6em)\n");
    // Heading sizes from the document.
    let mut seen = std::collections::BTreeMap::new();
    for it in &m.items {
        if let Item::Heading { level, size, .. } = it {
            seen.entry(*level).or_insert(*size);
        }
    }
    for (lvl, size) in seen {
        src.push_str(&format!("#show heading.where(level: {lvl}): set text(size: {size:.1}pt, weight: \"bold\")\n"));
    }
    src.push_str("#set list(indent: 0.6em)\n#set enum(indent: 0.6em)\n\n");

    for (i, it) in m.items.iter().enumerate() {
        match it {
            Item::Heading { level, text, color: c, .. } => {
                let body = rich_to_typst(text);
                let body = match color(c) {
                    Some(col) => format!("#text(fill: {col})[{body}]"),
                    None => body,
                };
                src.push_str(&format!("{} {}\n\n", "=".repeat(*level as usize), body));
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
                if (*size - m.body_size).abs() > 0.4 {
                    args.push(format!("size: {size:.1}pt"));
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
                    Align::Justify if !m.justify => format!("#par(justify: true)[{body}]"),
                    Align::Left if m.justify => format!("#par(justify: false)[{body}]"),
                    _ => body,
                };
                src.push_str(&body);
                src.push_str("\n\n");
            }
            Item::ListItem { text, ordered, level, size } => {
                let mark = if *ordered { "+" } else { "-" };
                let mut body = rich_to_typst(text);
                if (*size - m.body_size).abs() > 0.4 {
                    body = format!("#text(size: {size:.1}pt)[{body}]");
                }
                src.push_str(&format!("{}{} {}\n", "  ".repeat(*level as usize), mark, body));
                if !matches!(m.items.get(i + 1), Some(Item::ListItem { .. })) {
                    src.push('\n');
                }
            }
            Item::Table { rows, size } => {
                let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                src.push_str(&format!("#text(size: {:.1}pt)[#table(columns: {cols}, stroke: 0.5pt + rgb(128,128,128), inset: 4pt, align: left,\n", size));
                for row in rows {
                    for c in 0..cols {
                        let cell = row.get(c).map(|ps| ps.iter().map(rich_to_typst).collect::<Vec<_>>().join(" \\\n")).unwrap_or_default();
                        src.push_str(&format!("  [{cell}],\n"));
                    }
                }
                src.push_str(")]\n\n");
            }
            Item::Figure { png, width_pt, .. } => {
                let name = format!("/fig{i}.png");
                assets.push((name.clone(), png.clone()));
                let avail = m.page_w - m.margins[0] - m.margins[2];
                let avail = if m.columns > 1 { avail / m.columns as f32 - 12.0 } else { avail };
                let w = width_pt.min(avail);
                src.push_str(&format!("#align(center, image({}, width: {w:.1}pt))\n\n", str_lit(&name)));
            }
            Item::Rule => src.push_str("#line(length: 100%, stroke: 0.6pt + rgb(120,120,120))\n\n"),
            Item::Verbatim { text, size } => src.push_str(&format!("#text(size: {size:.1}pt)[{}]\n\n", esc(text))),
            Item::PageBreak => src.push_str("#pagebreak(weak: true)\n"),
        }
    }
    (src, assets)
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
