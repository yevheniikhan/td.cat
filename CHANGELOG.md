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
