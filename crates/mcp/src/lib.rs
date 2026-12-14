//! # tdcat-mcp
//!
//! A Model Context Protocol server over stdio (JSON-RPC 2.0, one message per line), so Claude
//! Desktop, Claude Code or any MCP client can drive td.cat: the model reads segments with
//! opaque tags and writes translations back; the server validates tags and placeholders,
//! keeps styles/coordinates to itself and assembles the file.
//!
//! Register in Claude Desktop (`claude_desktop_config.json`):
//! ```json
//! { "mcpServers": { "tdcat": { "command": "C:\\Program Files\\td.cat\\tdcat.exe", "args": ["mcp"] } } }
//! ```

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use tdcat_core::{self as core, pdf::PdfEngine, store::Store, Project, Settings};
use tdcat_ir::{SegStatus, Translate};
use tdcat_segment as seg;

const PROTOCOL: &str = "2025-06-18";

pub struct Server {
    settings: Settings,
    store: Store,
    engine: Option<PdfEngine>,
    project: Option<Project>,
}

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": description, "inputSchema": {"type": "object", "properties": props, "required": required}})
}

pub fn tools() -> Vec<Value> {
    vec![
        tool("open_document", "Open a PDF, DOCX or PPTX (or a saved .tdcat.json project) and parse it into the td.cat IR. Reuses translations of unchanged segments and exact TM matches. Returns statistics and the IR commit id.",
            json!({"path": {"type": "string", "description": "Absolute path of the file"}, "src_lang": {"type": "string"}, "tgt_lang": {"type": "string"}}), &["path"]),
        tool("get_segments", "List segments to translate. Text contains opaque tags <g id=\"N\">…</g> and <x id=\"N\"/> that must be kept in the translation.",
            json!({"offset": {"type": "integer"}, "limit": {"type": "integer", "description": "default 50"}, "only_untranslated": {"type": "boolean", "description": "default true"}}), &[]),
        tool("translate_segment", "Write the translation of one segment. The server validates tags and protected values; returns the check result. Keep every tag and its id.",
            json!({"segment_id": {"type": "string"}, "text": {"type": "string"}}), &["segment_id", "text"]),
        tool("translate_batch", "Write translations of several segments at once: [{segment_id, text}].",
            json!({"items": {"type": "array", "items": {"type": "object", "properties": {"segment_id": {"type": "string"}, "text": {"type": "string"}}, "required": ["segment_id", "text"]}}}), &["items"]),
        tool("set_status", "Change a segment status: translated | reviewed | approved | rejected. Reviewed/approved segments go to the translation memory.",
            json!({"segment_id": {"type": "string"}, "status": {"type": "string", "enum": ["translated", "reviewed", "approved", "rejected"]}}), &["segment_id", "status"]),
        tool("tm_lookup", "Fuzzy search in the local translation memory (scores 0–101).",
            json!({"text": {"type": "string"}, "threshold": {"type": "integer"}}), &["text"]),
        tool("glossary_lookup", "Glossary terms (selected glossaries in settings) that occur in a text.",
            json!({"text": {"type": "string"}}), &["text"]),
        tool("rebuild", "Assemble the translated file and return its path. Without `format`: the document's own format (PDF by the project mode, DOCX, PPTX). Formats: pdf-a (rebuild with reflow), pdf-b (overlay), docx (editable), docx-fixed, pptx-fixed, png, jpg, typ, pdf-ocr, pdf-x, pdf-cmyk.",
            json!({"output": {"type": "string", "description": "optional output path"}, "format": {"type": "string"}, "source_only": {"type": "boolean", "description": "rebuild the original text without translation (verified)"}, "check": {"type": "boolean", "description": "rebuild the translation and verify it"}}), &[]),
        tool("verify", "Run QA: hard gates (tags, locked blocks, quotes, empty, positions, glyphs) and soft checks. Returns the JSON report.",
            json!({}), &[]),
        tool("export_cat", "Export for CAT tools: xliff2 | xliff12 | sdlxliff | bilingual-docx | ir-xml | ir-json.",
            json!({"format": {"type": "string"}, "output": {"type": "string"}}), &["format", "output"]),
        tool("import_cat", "Import translations from XLIFF 2.0, XLIFF 1.2/MQXLIFF or SDLXLIFF returned by Trados/memoQ.",
            json!({"path": {"type": "string"}}), &["path"]),
        tool("save_project", "Save the current IR as a .tdcat.json project.", json!({"path": {"type": "string"}}), &["path"]),
    ]
}

impl Server {
    pub fn new() -> Result<Server> {
        let settings = Settings::load();
        let store = Store::open(&Store::default_path())?;
        let engine = PdfEngine::load(if settings.pdfium_dir.is_empty() { None } else { Some(std::path::Path::new(&settings.pdfium_dir)) }).ok();
        Ok(Server { settings, store, engine, project: None })
    }

    pub fn with(settings: Settings, store: Store, engine: Option<PdfEngine>) -> Server {
        Server { settings, store, engine, project: None }
    }

    fn project(&mut self) -> Result<&mut Project> {
        self.project.as_mut().ok_or_else(|| anyhow!("no document open: call open_document first"))
    }

    fn summary(&self) -> Value {
        let Some(p) = &self.project else { return json!(null) };
        let st = p.doc.stats();
        json!({"file": p.doc.src, "kind": p.doc.kind.as_str(), "src_lang": p.doc.src_lang, "tgt_lang": p.doc.tgt_lang,
               "parts": p.doc.parts.len(), "segments": st.segments, "translatable": st.translatable, "translated": st.translated,
               "approved": st.approved, "words": st.words, "commit": p.head})
    }

    /// Execute one tool call.
    pub fn call(&mut self, name: &str, a: &Value) -> Result<Value> {
        let s = |k: &str| a.get(k).and_then(|v| v.as_str()).map(|v| v.to_string());
        match name {
            "open_document" => {
                let path = PathBuf::from(s("path").ok_or_else(|| anyhow!("path required"))?);
                if let Some(l) = s("src_lang") {
                    self.settings.src_lang = l;
                }
                if let Some(l) = s("tgt_lang") {
                    self.settings.tgt_lang = l;
                }
                let mut p = Project::open(&path, self.engine.as_ref(), &self.settings)?;
                let reused = core::incremental_reuse(&mut p, &self.store)?;
                let (tm, fuzzy) = core::apply_tm(&mut p, &self.store, &self.settings)?;
                p.commit(&self.store, "open (mcp)")?;
                self.project = Some(p);
                Ok(json!({"document": self.summary(), "reused_from_previous_version": reused, "tm_inserted": tm, "tm_fuzzy": fuzzy}))
            }
            "get_segments" => {
                let offset = a.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let limit = a.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
                let only = a.get("only_untranslated").and_then(|v| v.as_bool()).unwrap_or(true);
                let p = self.project()?;
                let items: Vec<Value> = p
                    .doc
                    .translatable()
                    .filter(|(_, sg)| !only || sg.target.is_none())
                    .skip(offset)
                    .take(limit)
                    .map(|(b, sg)| {
                        let tags: Vec<Value> = b.tags.iter().filter(|t| sg.source.contains(&format!("id=\"{}\"", t.id))).map(|t| json!({"id": t.id, "meaning": t.label})).collect();
                        json!({"segment_id": sg.id, "source": sg.source, "target": sg.target, "status": sg.status.as_str(), "tm_score": sg.match_score, "block_kind": b.kind, "tags": tags})
                    })
                    .collect();
                Ok(json!({"segments": items, "src_lang": p.doc.src_lang, "tgt_lang": p.doc.tgt_lang}))
            }
            "translate_segment" => {
                let id = s("segment_id").ok_or_else(|| anyhow!("segment_id required"))?;
                let text = s("text").ok_or_else(|| anyhow!("text required"))?;
                self.write_one(&id, &text)
            }
            "translate_batch" => {
                let items = a.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                let mut res = vec![];
                for it in items {
                    let id = it["segment_id"].as_str().unwrap_or("").to_string();
                    let text = it["text"].as_str().unwrap_or("").to_string();
                    res.push(self.write_one(&id, &text).unwrap_or_else(|e| json!({"segment_id": id, "error": e.to_string()})));
                }
                Ok(json!({"results": res}))
            }
            "set_status" => {
                let id = s("segment_id").ok_or_else(|| anyhow!("segment_id required"))?;
                let st = SegStatus::parse(&s("status").unwrap_or_default()).ok_or_else(|| anyhow!("bad status"))?;
                let store = &self.store;
                let p = self.project.as_mut().ok_or_else(|| anyhow!("no document open"))?;
                core::set_status(p, store, &id, st, "mcp-client")?;
                Ok(json!({"ok": true}))
            }
            "tm_lookup" => {
                let text = s("text").unwrap_or_default();
                let th = a.get("threshold").and_then(|v| v.as_u64()).unwrap_or(70) as u8;
                let m = self.store.tm_lookup(&seg::escape(&text), &self.settings.src_lang, &self.settings.tgt_lang, None, None, th, 5)?;
                Ok(json!({"matches": m}))
            }
            "glossary_lookup" => {
                let text = s("text").unwrap_or_default().to_lowercase();
                let (terms, _) = core::glossary_terms(&self.store, &self.settings)?;
                let hits: Vec<Value> =
                    terms.into_iter().filter(|(s, _)| text.contains(&s.to_lowercase())).map(|(s, t)| json!({"source": s, "target": t})).collect();
                Ok(json!({"terms": hits}))
            }
            "rebuild" => {
                let out = s("output").map(PathBuf::from);
                let p = self.project.as_ref().ok_or_else(|| anyhow!("no document open"))?;
                let source_only = a.get("source_only").and_then(|v| v.as_bool()).unwrap_or(false);
                if s("format").is_none() && (source_only || a.get("check").and_then(|v| v.as_bool()).unwrap_or(false)) {
                    // main workflow: rebuild + verification
                    let e = self.engine.as_ref().ok_or_else(|| anyhow!("PDFium is needed"))?;
                    let r = core::rebuild_checked(p, e, &self.settings, !source_only)?;
                    let out = out.unwrap_or_else(|| p.path.with_extension(if source_only { "rebuilt.pdf" } else { "translated.pdf" }));
                    std::fs::write(&out, &r.pdf)?;
                    let report = out.with_extension("check.html");
                    std::fs::write(&report, &r.report_html)?;
                    return Ok(json!({"output": out.display().to_string(), "report": report.display().to_string(), "check": r.check}));
                }
                if source_only || s("format").is_some() {
                    let fmt = s("format").unwrap_or_else(|| "pdf-a".into());
                    let out = out.ok_or_else(|| anyhow!("output required with format"))?;
                    let files = if source_only {
                        core::export_source(p, &fmt, &out, self.engine.as_ref(), &self.settings, 150.0)?
                    } else {
                        core::export_as(p, &fmt, &out, self.engine.as_ref(), &self.settings, 150.0)?
                    };
                    return Ok(json!({"outputs": files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>()}));
                }
                let r = core::assemble(p, out.as_deref(), self.engine.as_ref(), &self.settings)?;
                Ok(json!({"output": r.path.display().to_string(), "layout": r.layout}))
            }
            "verify" => {
                let p = self.project.as_ref().ok_or_else(|| anyhow!("no document open"))?;
                let (g, _) = core::glossary_terms(&self.store, &self.settings)?;
                Ok(serde_json::to_value(core::run_qa(p, &[], &g, &self.settings))?)
            }
            "export_cat" => {
                let fmt = s("format").unwrap_or_else(|| "xliff2".into());
                let out = PathBuf::from(s("output").ok_or_else(|| anyhow!("output required"))?);
                let p = self.project.as_ref().ok_or_else(|| anyhow!("no document open"))?;
                core::export_cat(p, &fmt, &out)?;
                Ok(json!({"output": out.display().to_string()}))
            }
            "import_cat" => {
                let path = PathBuf::from(s("path").ok_or_else(|| anyhow!("path required"))?);
                let r = core::import_cat(self.project()?, &path)?;
                Ok(json!({"updated": r.updated, "unknown_ids": r.unknown_ids, "tag_errors": r.tag_errors}))
            }
            "save_project" => {
                let path = PathBuf::from(s("path").ok_or_else(|| anyhow!("path required"))?);
                let store = &self.store;
                let p = self.project.as_mut().ok_or_else(|| anyhow!("no document open"))?;
                p.commit(store, "save (mcp)")?;
                p.save_project(&path)?;
                Ok(json!({"saved": path.display().to_string(), "commit": p.head}))
            }
            other => Err(anyhow!("unknown tool {other}")),
        }
    }

    fn write_one(&mut self, id: &str, text: &str) -> Result<Value> {
        let store = &self.store;
        let p = self.project.as_mut().ok_or_else(|| anyhow!("no document open"))?;
        let b = p.doc.block_of_segment(id).ok_or_else(|| anyhow!("segment {id} not found"))?;
        if b.translate != Translate::Yes {
            return Err(anyhow!("segment {id} belongs to a non-translatable block"));
        }
        let chk = core::edit_target(p, store, id, text, "mcp-client")?;
        if let Some(sg) = p.doc.segment_mut(id) {
            sg.origin = tdcat_ir::Origin::Mt;
            sg.provider = Some("mcp-client".into());
        }
        Ok(json!({"segment_id": id, "tags_ok": chk.is_ok(), "missing_tags": chk.missing, "extra_tags": chk.extra, "bad_nesting": chk.bad_nesting}))
    }

    /// Handle one JSON-RPC message; returns the response (None for notifications).
    pub fn handle(&mut self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let result: Result<Value> = match method {
            "initialize" => {
                let v = params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or(PROTOCOL).to_string();
                Ok(json!({
                    "protocolVersion": v,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "td.cat", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "td.cat translates PDF/DOCX/PPTX while keeping layout. Workflow: open_document → get_segments → translate_batch (keep every <g id> / <x id> tag) → verify → rebuild."
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools()})),
            "tools/call" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                match self.call(&name, &args) {
                    Ok(v) => Ok(
                        json!({"content": [{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default()}], "structuredContent": v, "isError": false}),
                    ),
                    Err(e) => Ok(json!({"content": [{"type": "text", "text": format!("Error: {e:#}")}], "isError": true})),
                }
            }
            m if m.starts_with("notifications/") => return None,
            m => Err(anyhow!("method not found: {m}")),
        };
        let id = id?;
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": e.to_string()}}),
        })
    }

    /// Serve on stdin/stdout until EOF.
    pub fn run_stdio(&mut self) -> Result<()> {
        let stdin = std::io::stdin();
        let mut out = std::io::stdout();
        for line in stdin.lock().lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let resp = match serde_json::from_str::<Value>(&line) {
                Ok(msg) => self.handle(&msg),
                Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}})),
            };
            if let Some(r) = resp {
                writeln!(out, "{}", serde_json::to_string(&r)?)?;
                out.flush()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handshake_and_list() {
        let mut s = Server::with(Settings::default(), Store::open_memory().unwrap(), None);
        let r = s.handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
        assert_eq!(r["result"]["serverInfo"]["name"], "td.cat");
        assert!(s.handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
        let r = s.handle(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).unwrap();
        assert!(r["result"]["tools"].as_array().unwrap().len() >= 10);
        let r = s.handle(&json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_segments","arguments":{}}})).unwrap();
        assert_eq!(r["result"]["isError"], true);
    }
}
