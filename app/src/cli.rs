//! Command-line interface: `tdcat <command>`.

use anyhow::{anyhow, bail, Result};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use tdcat_core::{self as core, pdf::PdfEngine, store::Store, Project, Settings, TranslateOptions};
use tdcat_ir::{Translate, *};
use tdcat_providers::ProviderConfig;

#[derive(Parser)]
#[command(name = "tdcat", version, about = "td.cat — layout-preserving CAT translator for PDF, DOCX and PPTX", long_about = None)]
pub struct Cli {
    /// SQLite database (TM, glossaries, history). Default: %APPDATA%\td.cat\tdcat.db
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    /// Directory with pdfium.dll / libpdfium.so
    #[arg(long, global = true)]
    pdfium: Option<PathBuf>,
    /// OCR for scanned PDF pages: auto | paddle | paddle-vlm | windows | tesseract | vision | off
    #[arg(long, global = true)]
    ocr: Option<String>,
    /// PaddleOCR-VL-1.8 pipeline server (paddlex --serve --pipeline PaddleOCR-VL-1.8), e.g. http://127.0.0.1:8080
    #[arg(long, global = true)]
    paddle_url: Option<String>,
    /// PaddleOCR-VL recogniser, OpenAI-compatible, e.g. http://127.0.0.1:8118/v1
    #[arg(long, global = true)]
    paddle_vlm_url: Option<String>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show the structure of a document: parts, blocks, classification, word count
    Info {
        file: PathBuf,
        /// Print every block
        #[arg(long)]
        blocks: bool,
    },
    /// Translate a document end-to-end: IR → TM → provider → assemble → QA
    Translate {
        file: PathBuf,
        /// deepl | gemini[:model] | claude[:model] | ollama[:model] | openai[:model] | pseudo | copy
        #[arg(short, long, default_value = "pseudo")]
        provider: String,
        #[arg(long, default_value = "en")]
        from: String,
        #[arg(long, default_value = "uk")]
        to: String,
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// preserve | target-uk | target-uk-02bc
        #[arg(long, default_value = "target-uk")]
        quotes: String,
        /// Glossary IDs from the database, in priority order (comma separated)
        #[arg(long, value_delimiter = ',')]
        glossary: Vec<i64>,
        /// DeepL account glossary ID
        #[arg(long)]
        deepl_glossary: Option<String>,
        /// Base URL for ollama/openai-compatible servers
        #[arg(long)]
        base_url: Option<String>,
        /// Also translate repeated headers/footers (blocks classified "ask")
        #[arg(long)]
        include_ask: bool,
        /// Don't touch numbers (no protection/locale conversion)
        #[arg(long)]
        no_protect_numbers: bool,
        /// Write the QA report (JSON + HTML) next to the output
        #[arg(long, default_value_t = true)]
        report: bool,
        /// Also save the IR project (*.tdcat.json)
        #[arg(long)]
        save_project: bool,
        /// PDF assembly mode: B = overlay in place (default), A = full rebuild with reflow (Typst)
        #[arg(long, default_value = "B")]
        mode: String,
        /// Extra outputs from the same IR (comma separated): pdf-a, pdf-b, docx, docx-fixed, pptx-fixed, png, jpg, typ
        #[arg(long, value_delimiter = ',')]
        also: Vec<String>,
    },
    /// Main workflow: rebuild the document into a clean new layout and verify it (text coverage,
    /// reading order, figures, overflow, orphan headings, type sizes, reproducibility), with a
    /// side-by-side HTML report. Optionally translate first. With --format: another output.
    Rebuild {
        file: PathBuf,
        /// Output PDF (default: <name>.rebuilt.pdf, or <name>.<lang>.pdf when translated)
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Translate with this provider before rebuilding (deepl, gemini, claude, ollama, openai, pseudo…)
        #[arg(short = 'p', long)]
        translate: Option<String>,
        /// Use the stored translation of this file (no new translation)
        #[arg(long)]
        use_translation: bool,
        /// Other output instead of the checked PDF: pdf-b | docx | docx-fixed | pptx-fixed | png | jpg | typ | pdf-ocr | pdf-x | pdf-cmyk
        #[arg(short, long)]
        format: Option<String>,
        /// Raster resolution for png/jpg
        #[arg(long, default_value_t = 150.0)]
        dpi: f32,
        #[arg(long, default_value = "en")]
        from: String,
        #[arg(long, default_value = "uk")]
        to: String,
        /// Allow system fonts (original typefaces); output may then differ between machines
        #[arg(long)]
        system_fonts: bool,
    },
    /// Export for CAT tools (after TM pre-translation)
    Export {
        file: PathBuf,
        /// xliff2 | xliff12 (memoQ, Phrase, OmegaT) | sdlxliff | bilingual-docx | ir-xml | ir-json
        #[arg(short, long, default_value = "xliff2")]
        format: String,
        #[arg(short, long)]
        out: Option<PathBuf>,
        #[arg(long, default_value = "en")]
        from: String,
        #[arg(long, default_value = "uk")]
        to: String,
    },
    /// Import an XLIFF 2.0 / SDLXLIFF returned by Trados/memoQ and assemble the target file
    Import {
        file: PathBuf,
        cat_file: PathBuf,
        #[arg(short, long)]
        out: Option<PathBuf>,
        #[arg(long, default_value = "en")]
        from: String,
        #[arg(long, default_value = "uk")]
        to: String,
        #[arg(long, default_value = "target-uk")]
        quotes: String,
    },
    /// Translation memory
    Tm {
        #[command(subcommand)]
        cmd: TmCmd,
    },
    /// Glossaries (SQLite, taxonomy, merge)
    Glossary {
        #[command(subcommand)]
        cmd: GlossaryCmd,
    },
    /// List live models (gemini, claude, ollama, openai) or DeepL glossaries
    Models {
        provider: String,
        #[arg(long)]
        base_url: Option<String>,
    },
    /// Prepress: preflight report (fonts, image resolution, colour, boxes); optionally add bleed
    Preflight {
        file: PathBuf,
        /// Write a copy with this much bleed (mm) and TrimBox/BleedBox set
        #[arg(long)]
        bleed: Option<f32>,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Render a PDF page to PNG (preview / visual QA)
    Render {
        file: PathBuf,
        #[arg(short, long, default_value_t = 0)]
        page: usize,
        #[arg(short, long, default_value_t = 1200)]
        width: i32,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Version history of a document: commits (content-addressed), Merkle roots, branches
    History { file: PathBuf },
    /// Segment-level diff between two commits (JSON Patch)
    Diff { from: String, to: String },
    /// Roll back: assemble the document from a stored commit (optionally mark a branch)
    Checkout {
        file: PathBuf,
        commit: String,
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Also point this branch at the commit
        #[arg(long)]
        branch: Option<String>,
    },
    /// Audit log: verify the hash chain or show recent events
    Audit {
        #[arg(long)]
        verify: bool,
        #[arg(long, default_value_t = 20)]
        last: usize,
    },
    /// Run the MCP server on stdio (for Claude Desktop / Claude Code)
    Mcp,
    /// Start the graphical interface
    Gui,
}

#[derive(Subcommand)]
enum TmCmd {
    Import {
        tmx: PathBuf,
        #[arg(long, default_value = "en")]
        from: String,
        #[arg(long, default_value = "uk")]
        to: String,
    },
    Export {
        tmx: PathBuf,
        #[arg(long, default_value = "en")]
        from: String,
        #[arg(long, default_value = "uk")]
        to: String,
    },
    Lookup {
        text: String,
        #[arg(long, default_value = "en")]
        from: String,
        #[arg(long, default_value = "uk")]
        to: String,
        #[arg(long, default_value_t = 70)]
        threshold: u8,
    },
    Stats,
    /// Concordance: TM units whose source or target contains a phrase
    Concordance {
        query: String,
        #[arg(long, default_value = "en")]
        from: String,
        #[arg(long, default_value = "uk")]
        to: String,
    },
}

#[derive(Subcommand)]
enum GlossaryCmd {
    List,
    /// Create a glossary: --category "forestry/remote sensing"
    Create {
        name: String,
        #[arg(long)]
        category: Option<String>,
        /// base | temp
        #[arg(long, default_value = "base")]
        kind: String,
        #[arg(long, default_value = "en")]
        from: String,
        #[arg(long, default_value = "uk")]
        to: String,
    },
    /// Import `src;tgt[;verified|unverified[;url]]` lines (CSV/TSV)
    Import {
        id: i64,
        file: PathBuf,
    },
    /// Add or update one term
    Add {
        id: i64,
        src: String,
        tgt: String,
        #[arg(long, default_value = "verified")]
        status: String,
        #[arg(long)]
        url: Option<String>,
    },
    Terms {
        id: i64,
    },
    /// Merge glossaries in priority order and show conflicts
    Merge {
        #[arg(value_delimiter = ',')]
        ids: Vec<i64>,
    },
    /// Upload a glossary to DeepL (creates a DeepL glossary; prints its id for --deepl-glossary)
    PushDeepl {
        id: i64,
    },
    /// DeepL: supported source/target languages and glossary language pairs
    DeeplLanguages,
    ExportTbx {
        id: i64,
        out: PathBuf,
    },
}

fn engine(dir: Option<&Path>, settings: &Settings) -> Option<PdfEngine> {
    let d = dir.map(Path::to_path_buf).or_else(|| (!settings.pdfium_dir.is_empty()).then(|| PathBuf::from(&settings.pdfium_dir)));
    PdfEngine::load(d.as_deref()).ok()
}

/// `report.uk.pdf` + `docx-fixed` → `report.uk.fixed.docx`.
fn output_name(base: &std::path::Path, fmt: &str) -> PathBuf {
    let stem = base.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "out".into());
    let name = match fmt {
        "pdf-a" => format!("{stem}.reflow.pdf"),
        "pdf-b" => format!("{stem}.overlay.pdf"),
        "docx" => format!("{stem}.flow.docx"),
        "docx-fixed" => format!("{stem}.fixed.docx"),
        "pptx-fixed" => format!("{stem}.fixed.pptx"),
        "png" => format!("{stem}.png"),
        "jpg" => format!("{stem}.jpg"),
        "typ" => format!("{stem}.typ"),
        "pdf-ocr" => format!("{stem}.searchable.pdf"),
        "pdf-x" => format!("{stem}.pdfx.pdf"),
        "pdf-cmyk" => format!("{stem}.cmyk.pdf"),
        other => format!("{stem}.{other}"),
    };
    base.with_file_name(name)
}

fn need_engine(file: &Path, e: &Option<PdfEngine>) -> Result<()> {
    if DocKind::from_path(file) == Some(DocKind::Pdf) && e.is_none() {
        bail!("{}", PdfEngine::load(None).err().map(|e| e.to_string()).unwrap_or_default());
    }
    Ok(())
}

pub fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    if let Some(db) = &cli.db {
        std::env::set_var("TDCAT_DB", db);
    }
    let mut settings = Settings::load();
    if let Some(o) = &cli.ocr {
        settings.ocr = o.clone();
    }
    if let Some(u) = &cli.paddle_url {
        settings.paddle_url = u.clone();
    }
    if let Some(u) = &cli.paddle_vlm_url {
        settings.paddle_vlm_url = u.clone();
    }
    let Some(cmd) = cli.cmd else {
        crate::gui::run();
        return Ok(());
    };
    match cmd {
        Cmd::Gui => crate::gui::run(),
        Cmd::Mcp => {
            let store = Store::open(&Store::default_path())?;
            let e = engine(cli.pdfium.as_deref(), &settings);
            tdcat_mcp::Server::with(settings, store, e).run_stdio()?;
        }
        Cmd::Info { file, blocks } => {
            let e = engine(cli.pdfium.as_deref(), &settings);
            need_engine(&file, &e)?;
            let p = Project::open(&file, e.as_ref(), &settings)?;
            let st = p.doc.stats();
            println!("{} ({}) sha256 {}", p.doc.src, p.doc.kind.as_str(), &p.doc.sha256[..16]);
            println!("parts {}  segments {}  translatable {}  locked/other {}  words {}", p.doc.parts.len(), st.segments, st.translatable, st.locked, st.words);
            for part in &p.doc.parts {
                let n_no = part.blocks.iter().filter(|b| b.translate != Translate::Yes).count();
                println!("  {:<32} {:?}  blocks {}  not-translated {}", part.name, part.kind, part.blocks.len(), n_no);
                if blocks {
                    for b in &part.blocks {
                        let t = tdcat_segment::plain_text(&b.source());
                        let short: String = t.chars().take(70).collect();
                        println!(
                            "    {} {:<11} {:<4} {}{}",
                            b.id,
                            format!("{:?}", b.kind),
                            match b.translate {
                                Translate::Yes => "yes",
                                Translate::No => "no",
                                Translate::Ask => "ask",
                            },
                            short,
                            b.why.as_ref().map(|w| format!("  ({w})")).unwrap_or_default()
                        );
                    }
                }
            }
            for (k, v) in &p.doc.meta {
                if k.ends_with(":scan") || k.ends_with(":ocr") || k.starts_with("ocr:") || k.starts_with("pdf:") {
                    println!("  note: {k} = {v}");
                }
            }
        }
        Cmd::Translate {
            file,
            provider,
            from,
            to,
            out,
            quotes,
            glossary,
            deepl_glossary,
            base_url,
            include_ask,
            no_protect_numbers,
            report,
            save_project,
            mode,
            also,
        } => {
            settings.mode = mode.to_uppercase();
            let e = engine(cli.pdfium.as_deref(), &settings);
            need_engine(&file, &e)?;
            settings.src_lang = from;
            settings.tgt_lang = to;
            settings.quote_policy = quotes;
            settings.translate_ask_blocks = include_ask;
            if !glossary.is_empty() {
                settings.glossaries = glossary;
            }
            let mut pc = ProviderConfig::parse_spec(&provider);
            if pc.kind == settings.provider.kind {
                // keep saved key/base url for the same provider
                let model = pc.model.clone();
                pc = settings.provider.clone();
                if !model.is_empty() {
                    pc.model = model;
                }
            }
            if let Some(g) = deepl_glossary {
                pc.glossary_id = g;
            }
            if let Some(b) = base_url {
                pc.base_url = b;
            }
            let store = Store::open(&Store::default_path())?;
            let mut p = Project::open(&file, e.as_ref(), &settings)?;
            let reused = core::incremental_reuse(&mut p, &store)?;
            let (tm, fuzzy) = core::apply_tm(&mut p, &store, &settings)?;
            let st = p.doc.stats();
            eprintln!("segments {} translatable {} words {} | reused {} | TM 100%+ {} | fuzzy {}", st.segments, st.translatable, st.words, reused, tm, fuzzy);
            let (terms, conflicts) = core::glossary_terms(&store, &settings)?;
            for c in &conflicts {
                eprintln!("glossary conflict: {} → «{}» ({}) vs «{}» ({})", c.src, c.a, c.a_from, c.b, c.b_from);
            }
            let prov = tdcat_providers::build(&pc)?;
            let job = store.start_job(&p.doc.sha256, &prov.name(), &serde_json::to_string(&settings.glossaries)?, p.head.as_deref())?;
            let mut progress = |d: usize, t: usize| eprint!("\rtranslating {d}/{t}   ");
            let mut opts = TranslateOptions {
                glossary: terms.clone(),
                do_not_translate: core::dnt_terms(&store, &settings),
                protect_numbers: !no_protect_numbers,
                progress: Some(&mut progress),
                ..Default::default()
            };
            let ts = core::translate(&mut p, prov.as_ref(), &mut opts)?;
            eprintln!(
                "\n{} sent, {} ok, {} repaired, {} tag problems, {} placeholder problems",
                ts.sent, ts.ok, ts.repaired, ts.tag_problems, ts.placeholder_problems
            );
            let asm = core::assemble(&p, out.as_deref(), e.as_ref(), &settings)?;
            let commit = p.commit(&store, &format!("translate with {}", prov.name()))?;
            store.finish_job(job, &commit, &sha256_hex(&std::fs::read(&asm.path)?), &asm.path.display().to_string())?;
            store.log_event(
                "cli",
                "document",
                &p.doc.sha256,
                "translate",
                &serde_json::json!({"provider": prov.name(), "output": asm.path, "commit": commit}),
            )?;
            let mut r = core::run_qa(&p, &asm.layout, &terms, &settings);
            let (extra, soft) = core::verify_output(&p, &asm.path, e.as_ref());
            r.merge(extra, soft);
            println!("output: {}", asm.path.display());
            println!(
                "QA: {} ({} errors, {} warnings)  gates: {}",
                r.status,
                r.errors(),
                r.warnings(),
                r.gates.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" ")
            );
            if report {
                let base = asm.path.with_extension("").display().to_string();
                std::fs::write(format!("{base}.qa.json"), serde_json::to_string_pretty(&r)?)?;
                std::fs::write(format!("{base}.qa.html"), tdcat_core::qa::to_html(&r))?;
                println!("report: {base}.qa.html");
            }
            if save_project {
                let pp = asm.path.with_extension("tdcat.json");
                p.save_project(&pp)?;
                println!("project: {}", pp.display());
            }
            for fmt in also {
                let out = output_name(&asm.path, &fmt);
                for f in core::export_as(&p, &fmt, &out, e.as_ref(), &settings, 150.0)? {
                    println!("also: {}", f.display());
                }
            }
        }
        Cmd::Preflight { file, bleed, out } => {
            let e = engine(cli.pdfium.as_deref(), &settings).ok_or_else(|| anyhow::anyhow!("preflight needs PDFium"))?;
            let bytes = std::fs::read(&file)?;
            let r = tdcat_core::pdf::prepress::preflight(&e, &bytes)?;
            println!("{}", serde_json::to_string_pretty(&r)?);
            println!(
                "Ghostscript: {}",
                tdcat_core::pdf::prepress::ghostscript().map(|p| p.display().to_string()).unwrap_or_else(|| "not found (CMYK/PDF-X export unavailable)".into())
            );
            if let Some(mm) = bleed {
                let out = out.unwrap_or_else(|| file.with_extension("bleed.pdf"));
                std::fs::write(&out, tdcat_core::pdf::prepress::add_bleed(&bytes, mm)?)?;
                println!("bleed {mm} mm: {}", out.display());
            }
        }
        Cmd::Rebuild { file, out, translate, use_translation, format, dpi, from, to, system_fonts } => {
            core::rebuild::typst_out::use_system_fonts(system_fonts);
            let e = engine(cli.pdfium.as_deref(), &settings);
            settings.src_lang = from;
            settings.tgt_lang = to;
            let mut p = Project::open(&file, e.as_ref(), &settings)?;
            let store = Store::open(&Store::default_path())?;
            let translated = translate.is_some() || use_translation || file.to_string_lossy().ends_with(".tdcat.json");
            if use_translation {
                core::incremental_reuse(&mut p, &store)?;
            }
            if let Some(spec) = &translate {
                let mut pc = ProviderConfig::parse_spec(spec);
                if pc.kind == settings.provider.kind {
                    let model = pc.model.clone();
                    pc = settings.provider.clone();
                    if !model.is_empty() {
                        pc.model = model;
                    }
                }
                core::incremental_reuse(&mut p, &store)?;
                core::apply_tm(&mut p, &store, &settings)?;
                let prov = tdcat_providers::build(&pc)?;
                let (terms, _) = core::glossary_terms(&store, &settings)?;
                let mut cb = |d: usize, n: usize| eprint!("\rtranslating {d}/{n}");
                let mut opts = TranslateOptions {
                    glossary: terms,
                    do_not_translate: core::dnt_terms(&store, &settings),
                    protect_numbers: settings.protect_numbers,
                    only_empty: true,
                    only_ids: vec![],
                    progress: Some(&mut cb),
                    chunk: pc.batch.max(1),
                };
                let st = core::translate(&mut p, prov.as_ref(), &mut opts)?;
                eprintln!("\r{}: {} sent, {} ok", prov.name(), st.sent, st.ok);
                p.commit(&store, &format!("translate with {}", prov.name()))?;
            }
            let stem = file.file_stem().unwrap_or_default().to_string_lossy().trim_end_matches(".tdcat").to_string();
            let t = std::time::Instant::now();
            if let Some(fmt) = format {
                let lang = if translated { &p.doc.tgt_lang } else { &p.doc.src_lang };
                let base = file.with_file_name(format!("{stem}.{lang}.{}", file.extension().unwrap_or_default().to_string_lossy()));
                let out = out.unwrap_or_else(|| output_name(&base, &fmt));
                let files = if translated {
                    core::export_as(&p, &fmt, &out, e.as_ref(), &settings, dpi)?
                } else {
                    core::export_source(&p, &fmt, &out, e.as_ref(), &settings, dpi)?
                };
                for f in &files {
                    println!("{}", f.display());
                }
                eprintln!("{} file(s) in {:.1} s", files.len(), t.elapsed().as_secs_f32());
                return Ok(());
            }
            let e = e.ok_or_else(|| anyhow::anyhow!("rebuild needs PDFium for verification (pdfium.dll next to tdcat.exe)"))?;
            let r = core::rebuild_checked(&p, &e, &settings, translated)?;
            let out =
                out.unwrap_or_else(|| file.with_file_name(if translated { format!("{stem}.{}.pdf", p.doc.tgt_lang) } else { format!("{stem}.rebuilt.pdf") }));
            std::fs::write(&out, &r.pdf)?;
            let report = out.with_extension("check.html");
            std::fs::write(&report, &r.report_html)?;
            let c = &r.check;
            println!("{}", out.display());
            println!("report: {}", report.display());
            println!(
                "check: {}  text {:.2} %  order {:.2} %  pages {} → {}  figures {} → {}  sizes {:?}  reproducible {}  ({:.1} s)",
                c.status,
                c.coverage * 100.0,
                c.order * 100.0,
                c.pages_source,
                c.pages_output,
                c.figures_model,
                c.figures_output,
                c.type_sizes,
                c.reproducible,
                t.elapsed().as_secs_f32()
            );
            for i in &c.issues {
                println!("  - {i}");
            }
            for m in c.missing.iter().take(10) {
                println!("  missing {}: {}", m.kind, m.text);
            }
            if c.status != "PASS" {
                std::process::exit(2);
            }
        }
        Cmd::Export { file, format, out, from, to } => {
            let e = engine(cli.pdfium.as_deref(), &settings);
            need_engine(&file, &e)?;
            settings.src_lang = from;
            settings.tgt_lang = to;
            let store = Store::open(&Store::default_path())?;
            let mut p = Project::open(&file, e.as_ref(), &settings)?;
            core::incremental_reuse(&mut p, &store)?;
            core::apply_tm(&mut p, &store, &settings)?;
            p.commit(&store, &format!("export {format}"))?;
            let ext = match format.as_str() {
                "sdlxliff" => "sdlxliff",
                "xliff12" | "mqxliff" => "xliff",
                "bilingual-docx" | "docx" => "bilingual.docx",
                "ir-xml" => "ir.xml",
                "ir-json" => "ir.json",
                _ => "xlf",
            };
            let out = out.unwrap_or_else(|| file.with_extension(format!("{}.{ext}", p.doc.tgt_lang)));
            core::export_cat(&p, &format, &out)?;
            println!("{}", out.display());
        }
        Cmd::Import { file, cat_file, out, from, to, quotes } => {
            let e = engine(cli.pdfium.as_deref(), &settings);
            need_engine(&file, &e)?;
            settings.src_lang = from;
            settings.tgt_lang = to;
            settings.quote_policy = quotes;
            let store = Store::open(&Store::default_path())?;
            let mut p = Project::open(&file, e.as_ref(), &settings)?;
            let r = core::import_cat(&mut p, &cat_file)?;
            eprintln!("updated {} segments; unknown ids {}; tag errors {}", r.updated, r.unknown_ids.len(), r.tag_errors.len());
            for t in r.tag_errors.iter().take(10) {
                eprintln!("  {t}");
            }
            let asm = core::assemble(&p, out.as_deref(), e.as_ref(), &settings)?;
            p.commit(&store, "import CAT")?;
            let mut qa = core::run_qa(&p, &asm.layout, &[], &settings);
            let (extra, soft) = core::verify_output(&p, &asm.path, e.as_ref());
            qa.merge(extra, soft);
            println!("output: {}\nQA: {}", asm.path.display(), qa.status);
        }
        Cmd::Tm { cmd } => {
            let store = Store::open(&Store::default_path())?;
            match cmd {
                TmCmd::Concordance { query, from, to } => {
                    for (src, tgt, at) in store.concordance(&query, &from, &to, 50)? {
                        println!("{at}\n  {}\n  {}", tdcat_segment::plain_text(&src), tdcat_segment::plain_text(&tgt));
                    }
                }
                TmCmd::Import { tmx, from, to } => println!("imported {} new units", core::import_tmx(&store, &tmx, &from, &to)?),
                TmCmd::Export { tmx, from, to } => println!("exported {} units", core::export_tmx(&store, &tmx, &from, &to)?),
                TmCmd::Lookup { text, from, to, threshold } => {
                    for m in store.tm_lookup(&tdcat_segment::escape(&text), &from, &to, None, None, threshold, 10)? {
                        println!("{:>3}%  {}  →  {}", m.score, tdcat_segment::plain_text(&m.src), tdcat_segment::plain_text(&m.tgt));
                    }
                }
                TmCmd::Stats => println!("TM units: {}\ndatabase: {}", store.tm_count()?, Store::default_path().display()),
            }
        }
        Cmd::Glossary { cmd } => {
            let store = Store::open(&Store::default_path())?;
            match cmd {
                GlossaryCmd::List => {
                    for g in store.glossaries()? {
                        println!(
                            "{:>4}  {:<30} {:<5} {}→{}  {:>5} terms  {}",
                            g.id,
                            g.name,
                            g.kind,
                            g.src_lang,
                            g.tgt_lang,
                            g.terms,
                            g.category.unwrap_or_default()
                        );
                    }
                }
                GlossaryCmd::Create { name, category, kind, from, to } => {
                    let cat = match category {
                        Some(c) => store.category_path(&c)?,
                        None => None,
                    };
                    println!("{}", store.create_glossary(&name, cat, &kind, &from, &to, "cli")?);
                }
                GlossaryCmd::Import { id, file } => {
                    let text = std::fs::read_to_string(&file)?;
                    let n = if text.contains("<martif") || text.contains("<tbx") || file.extension().map_or(false, |e| e.eq_ignore_ascii_case("tbx")) {
                        let g = store.glossaries()?.into_iter().find(|g| g.id == id).ok_or_else(|| anyhow::anyhow!("glossary {id} not found"))?;
                        let pairs = tdcat_core::cat::import_tbx(&text, &g.src_lang, &g.tgt_lang)?;
                        for (s, t) in &pairs {
                            store.upsert_term(id, s, t, "verified", None, None, s == t, "cli")?;
                        }
                        pairs.len()
                    } else {
                        store.import_csv(id, &text, "cli")?
                    };
                    println!("{n} terms");
                }
                GlossaryCmd::PushDeepl { id } => {
                    let g = store.glossaries()?.into_iter().find(|g| g.id == id).ok_or_else(|| anyhow::anyhow!("glossary {id} not found"))?;
                    let pairs: Vec<(String, String)> = store.terms(id)?.into_iter().filter(|t| !t.dnt).map(|t| (t.src, t.tgt)).collect();
                    let mut pc = settings.provider.clone();
                    pc.kind = "deepl".into();
                    let d = tdcat_providers::DeepL::new(&pc)?;
                    let gid = d.create_glossary(&format!("td.cat {}", g.name), &g.src_lang, &g.tgt_lang, &pairs)?;
                    println!("DeepL glossary {gid} ({} entries); use: --deepl-glossary {gid}", pairs.len());
                }
                GlossaryCmd::DeeplLanguages => {
                    let mut pc = settings.provider.clone();
                    pc.kind = "deepl".into();
                    let (src, tgt, pairs) = tdcat_providers::DeepL::new(&pc)?.languages()?;
                    println!("source: {}\ntarget: {}\nglossary pairs: {}", src.join(", "), tgt.join(", "), pairs.join(" "));
                }
                GlossaryCmd::Add { id, src, tgt, status, url } => {
                    store.upsert_term(id, &src, &tgt, &status, url.as_deref(), None, src == tgt, "cli")?;
                }
                GlossaryCmd::Terms { id } => {
                    for t in store.terms(id)? {
                        println!("{:<30} {:<30} {:<10} {}", t.src, t.tgt, t.status, t.source_url.unwrap_or_default());
                    }
                }
                GlossaryCmd::Merge { ids } => {
                    let (m, c) = store.merge(&ids, &[])?;
                    for t in m {
                        println!("{:<30} {:<30} {:<10} {}", t.src, t.tgt, t.status, t.from);
                    }
                    for x in c {
                        println!("conflict: {} → «{}» ({}) vs «{}» ({})", x.src, x.a, x.a_from, x.b, x.b_from);
                    }
                }
                GlossaryCmd::ExportTbx { id, out } => std::fs::write(out, store.export_tbx(id)?)?,
            }
        }
        Cmd::Models { provider, base_url } => {
            let mut pc = ProviderConfig::parse_spec(&provider);
            if pc.kind == settings.provider.kind {
                pc.api_key = settings.provider.api_key.clone();
                pc.base_url = settings.provider.base_url.clone();
            }
            if let Some(b) = base_url {
                pc.base_url = b;
            }
            for m in tdcat_providers::list_models(&pc)? {
                println!("{m}");
            }
        }
        Cmd::Render { file, page, width, out } => {
            let e = engine(cli.pdfium.as_deref(), &settings).ok_or_else(|| anyhow!("PDFium not found"))?;
            let img = e.render_page(&std::fs::read(&file)?, page, width)?;
            img.save(&out)?;
            println!("{}", out.display());
        }
        Cmd::History { file } => {
            let store = Store::open(&Store::default_path())?;
            let sha = sha256_hex(&std::fs::read(&file)?);
            let branches = store.branches(&sha)?;
            for c in store.log(&sha)? {
                let doc = store.load_commit(&c.id)?;
                let st = doc.stats();
                let tags: Vec<&str> = branches.iter().filter(|(_, h)| *h == c.id).map(|(n, _)| n.as_str()).collect();
                println!(
                    "{}  {}  parent {}  merkle {}  {}/{} translated  {}{}",
                    &c.id[..12],
                    c.created_at,
                    c.parent.as_deref().map(|p| &p[..12.min(p.len())]).unwrap_or("-"),
                    &tdcat_ir::merkle_root(&doc)[..12],
                    st.translated,
                    st.translatable,
                    c.message,
                    if tags.is_empty() { String::new() } else { format!("  [{}]", tags.join(", ")) }
                );
            }
        }
        Cmd::Diff { from, to } => {
            let store = Store::open(&Store::default_path())?;
            let (a, b) = (store.load_commit(&from)?, store.load_commit(&to)?);
            println!("{}", serde_json::to_string_pretty(&tdcat_ir::diff(&a, &b))?);
        }
        Cmd::Checkout { file, commit, out, branch } => {
            let e = engine(cli.pdfium.as_deref(), &settings);
            let store = Store::open(&Store::default_path())?;
            let doc = store.load_commit(&commit)?;
            let original = std::fs::read(&file)?;
            if sha256_hex(&original) != doc.sha256 {
                anyhow::bail!("{} is not the source of commit {commit}", file.display());
            }
            let p = Project { path: file.clone(), original, doc, head: Some(commit.clone()) };
            let asm = core::assemble(&p, out.as_deref(), e.as_ref(), &settings)?;
            if let Some(b) = branch {
                store.set_branch(
                    &b,
                    &p.doc.sha256,
                    &store.log(&p.doc.sha256)?.into_iter().find(|c| c.id.starts_with(&commit)).map(|c| c.id).unwrap_or(commit),
                )?;
            }
            println!("{}", asm.path.display());
        }
        Cmd::Audit { verify, last } => {
            let store = Store::open(&Store::default_path())?;
            if verify {
                match store.verify_chain()? {
                    None => println!("audit chain OK"),
                    Some(id) => bail!("audit chain broken at event {id}"),
                }
            }
            for ev in store.events(last)? {
                println!(
                    "{} {:<5} {:<20} {:<10} {:<14} {:<10} {}",
                    ev.at,
                    ev.id,
                    ev.actor,
                    ev.entity,
                    ev.entity_id.unwrap_or_default(),
                    ev.action,
                    ev.payload.unwrap_or_default()
                );
            }
        }
    }
    Ok(())
}
