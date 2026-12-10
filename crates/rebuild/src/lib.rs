//! # tdcat-rebuild
//!
//! Mode A: full rebuild ("перезбірка") of a document from the IR, with reflow.
//!
//! ```text
//! IR ─► semantic model (headings, paragraphs, lists, tables, figures, rules,
//!       running header, page numbers; column-aware reading order)
//!     ├─► Typst ─► new PDF   (justification, Ukrainian hyphenation, shaping, RTL,
//!     │                       extra pages when the translation is longer)
//!     ├─► DOCX flow           (editable Word document: styles, lists, tables, figures)
//!     └─► DOCX / PPTX fixed   (one page = one page/slide: text-free page render as the
//!                              background + absolutely positioned text boxes)
//! ```
//!
//! Figures are cut from the *overlay-translated* PDF when available, so labels inside
//! diagrams are already translated; otherwise from the original.

pub mod docx_flow;
pub mod fixed;
pub mod model;
pub mod typst_out;

pub use model::{build_model, Item, Model};

/// Which outputs to produce in mode A.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Pdf,
    DocxFlow,
    DocxFixed,
    PptxFixed,
}
