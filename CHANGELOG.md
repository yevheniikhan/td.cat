# Changelog

## 0.1.0 (10 December 2026)

First public version.

- IR shared by PDF, DOCX and PPTX: blocks, sentence segments, opaque inline tags, styles, stable IDs,
  content-addressed commits, canonical XML/JSON export.
- PDF via PDFium: span/line/block grouping with column detection, classification of headers,
  footers, page numbers, codes, formulas and watermarks; mode B overlay with growth into white space,
  85 % minimum font scale, metric-compatible Cyrillic fonts, glyph coverage report.
- DOCX/PPTX without Office: run normalisation, formatting/link/tracked-change tags, images, fields,
  footnotes, headers/footers, notes; byte-identical copy of untouched parts; target language tags.
- Providers: DeepL (account glossaries, XML tags, context, formality), Gemini, Claude, Ollama,
  OpenAI-compatible servers, pseudo and copy; live model lists.
- CAT: statuses mapped to SDLXLIFF/XLIFF 2.0, SQLite TM with fuzzy and 101 % context matches, TMX,
  glossaries with taxonomy, priority merge, conflicts and TBX export, incremental reuse of previous
  versions, append-only hash-chained audit log.
- Exchange: XLIFF 2.0 and SDLXLIFF export/import, bilingual DOCX.
- QA: hard gates (tags, locked blocks, quotes, empty, positions, glyphs) and soft checks; JSON/HTML.
- Windows GUI (egui/wgpu, Ukrainian/English), CLI and MCP server for Claude Desktop / Claude Code.
- Mode A rebuild: semantic model of the IR → embedded Typst → PDF with reflow, hyphenation, tables,
  figures cut from the translated overlay; editable DOCX, fixed DOCX/PPTX, PNG/JPEG and Typst outputs.
- PDF: inline bold/italic, ruled tables, scoring classifier with reasons, uniform size per style,
  horizontal scaling, hyphenation, title/bookmarks/annotations, /Lang, signature warning.
- Scans: Windows OCR, Tesseract, vision-model OCR; background cover; searchable PDF.
- Prepress: preflight, bleed, CMYK and PDF/X-3 through Ghostscript.
- CAT: XLIFF 1.2/MQXLIFF, TBX import, DeepL glossary upload and language list, concordance,
  charts, SmartArt, alt text, RTL paragraph direction.
- QA: re-parse, locked-block pixel identity, SSIM of graphics. Versioning: Merkle roots, JSON-Patch
  diffs, branches, rollback.
- PaddleOCR-VL-1.8 for scans: pipeline server (layout regions, labels, reading order, tables) or
  recogniser only (OpenAI-compatible) on boxes found locally; picture regions on scans kept as
  figures; running headers and page numbers on scans recognised.
- Rebuild without translation (source view): every output format for the original text.
- GUI: mode switch, output menu, zoom, drag/resize of blocks, undo/redo, block review, versions,
  preflight, concordance.
