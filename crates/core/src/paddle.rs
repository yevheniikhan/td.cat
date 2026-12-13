//! PaddleOCR-VL-1.8 (Apache-2.0, PaddlePaddle): document parsing for scanned pages.
//!
//! Two ways to use it, both over HTTP, so td.cat stays a single Windows folder and the model
//! runs where there is a GPU (the same PC under Docker/WSL2, or another machine):
//!
//! * **Pipeline** (`paddlex --serve --pipeline PaddleOCR-VL-1.8`, `POST /layout-parsing`):
//!   PP-DocLayoutV4 finds the regions and their reading order, the 0.9B recogniser reads them.
//!   td.cat gets labelled boxes (titles, text, tables as HTML, formulas, pictures, headers,
//!   page numbers) and builds IR blocks from them.
//! * **Recogniser only** (`paddleocr genai_server`, vLLM, llama.cpp, LM Studio, Ollama: any
//!   OpenAI-compatible `/v1/chat/completions`): td.cat finds the text boxes itself (Windows OCR
//!   or Tesseract) and asks the model to read each box with the `OCR:` prompt
//!   (`Table Recognition:` for tables), which gives better text than the box finder alone.

use anyhow::{anyhow, bail, Result};
use base64::Engine as _;
use serde_json::{json, Value};
use std::time::Duration;
use tdcat_pdf::LayoutRegion;

fn client(timeout_s: u64) -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(timeout_s))
        .user_agent(concat!("td.cat/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("HTTP client")
}

/// Is a server answering at `url` (any HTTP status counts)?
pub fn reachable(url: &str) -> bool {
    if url.trim().is_empty() {
        return false;
    }
    reqwest::blocking::Client::builder().timeout(Duration::from_millis(1500)).build().ok().and_then(|c| c.get(url.trim_end_matches('/')).send().ok()).is_some()
}

fn num(v: &Value) -> Option<f32> {
    v.as_f64().map(|x| x as f32).or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

/// `[x0, y0, x1, y1]` from a flat box or from polygon points `[[x, y], …]`.
fn bbox_of(v: &Value) -> Option<[f32; 4]> {
    let a = v.as_array()?;
    if a.len() == 4 && a.iter().all(|x| x.is_number()) {
        let n: Vec<f32> = a.iter().filter_map(num).collect();
        return Some([n[0].min(n[2]), n[1].min(n[3]), n[0].max(n[2]), n[1].max(n[3])]);
    }
    let pts: Vec<(f32, f32)> =
        a.iter().filter_map(|p| p.as_array().filter(|q| q.len() >= 2).map(|q| (num(&q[0]).unwrap_or(0.0), num(&q[1]).unwrap_or(0.0)))).collect();
    if pts.len() >= 2 {
        let x0 = pts.iter().map(|p| p.0).fold(f32::MAX, f32::min);
        let y0 = pts.iter().map(|p| p.1).fold(f32::MAX, f32::min);
        let x1 = pts.iter().map(|p| p.0).fold(f32::MIN, f32::max);
        let y1 = pts.iter().map(|p| p.1).fold(f32::MIN, f32::max);
        return Some([x0, y0, x1, y1]);
    }
    None
}

/// Regions of one page from a `/layout-parsing` response (pixels of the sent image),
/// in reading order. Accepts the serving shape (`result.layoutParsingResults[].prunedResult`)
/// and the local JSON shape (`parsing_res_list` at the top).
pub fn parse_layout_response(v: &Value) -> Result<Vec<(String, String, [f32; 4], Option<u32>)>> {
    if let Some(code) = v.get("errorCode").and_then(|c| c.as_i64()) {
        if code != 0 {
            bail!("PaddleOCR-VL: {} ({code})", v["errorMsg"].as_str().unwrap_or("error"));
        }
    }
    let page = v
        .pointer("/result/layoutParsingResults/0")
        .map(|p| p.get("prunedResult").unwrap_or(p))
        .or_else(|| v.get("parsing_res_list").map(|_| v))
        .or_else(|| v.pointer("/res").filter(|r| r.get("parsing_res_list").is_some()))
        .ok_or_else(|| anyhow!("PaddleOCR-VL: no layoutParsingResults in the response"))?;
    let list = page.get("parsing_res_list").and_then(|l| l.as_array()).ok_or_else(|| anyhow!("PaddleOCR-VL: no parsing_res_list"))?;
    let mut out = vec![];
    for b in list {
        let label = b["block_label"].as_str().unwrap_or("text").to_string();
        let content = b["block_content"].as_str().unwrap_or("").to_string();
        let bbox = bbox_of(&b["block_bbox"]).or_else(|| bbox_of(&b["block_polygon_points"]));
        let order = b["block_order"].as_u64().map(|o| o as u32);
        if let Some(bb) = bbox {
            out.push((label, content, bb, order));
        }
    }
    // reading order: block_order first (None = unordered parts: headers, footers, numbers, last)
    out.sort_by_key(|r| r.3.unwrap_or(u32::MAX));
    Ok(out)
}

/// Pipeline call: one page image → labelled regions (pixels).
pub fn layout_parsing(base_url: &str, png: &[u8]) -> Result<Vec<(String, String, [f32; 4], Option<u32>)>> {
    let url = format!("{}/layout-parsing", base_url.trim_end_matches('/'));
    let body = json!({
        "file": base64::engine::general_purpose::STANDARD.encode(png),
        "fileType": 1,
        "useDocOrientationClassify": false,
        "useDocUnwarping": false,
        "prettifyMarkdown": false,
        "visualize": false
    });
    let r = client(600).post(&url).json(&body).send().map_err(|e| anyhow!("PaddleOCR-VL server at {base_url}: {e}"))?;
    let st = r.status();
    let v: Value = r.json().unwrap_or(Value::Null);
    if !st.is_success() {
        bail!("PaddleOCR-VL HTTP {st}: {}", v["errorMsg"].as_str().unwrap_or(""));
    }
    parse_layout_response(&v)
}

/// Recogniser call (OpenAI-compatible): read one cropped region with a task prompt
/// (`OCR:`, `Table Recognition:`, `Formula Recognition:`, `Chart Recognition:`).
pub fn vlm_read(base_url: &str, model: &str, png: &[u8], task: &str) -> Result<String> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let b64 = base64::engine::general_purpose::STANDARD.encode(png);
    let body = json!({
        "model": model,
        "temperature": 0.0,
        "max_tokens": 2048,
        "messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{b64}")}},
            {"type": "text", "text": task}
        ]}]
    });
    let r = client(300).post(&url).json(&body).send().map_err(|e| anyhow!("PaddleOCR-VL recogniser at {base_url}: {e}"))?;
    let st = r.status();
    let v: Value = r.json().unwrap_or(Value::Null);
    if !st.is_success() {
        bail!("PaddleOCR-VL recogniser HTTP {st}: {}", v["error"]["message"].as_str().or(v["message"].as_str()).unwrap_or(""));
    }
    Ok(v["choices"][0]["message"]["content"].as_str().unwrap_or("").trim().to_string())
}

/// Regions → td.cat layout regions in page points (`k` = points per pixel).
pub fn to_layout_regions(raw: Vec<(String, String, [f32; 4], Option<u32>)>, k: f32) -> Vec<LayoutRegion> {
    raw.into_iter()
        .map(|(label, text, b, _)| {
            let table = if label == "table" { Some(tdcat_pdf::parse_table_text(&text)).filter(|t| !t.is_empty()) } else { None };
            LayoutRegion { label, text, bbox: [b[0] * k, b[1] * k, b[2] * k, b[3] * k], table }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_serving_response() {
        let v = json!({"logId": "x", "errorCode": 0, "errorMsg": "Success", "result": {"layoutParsingResults": [{"prunedResult": {
        "width": 1240, "height": 1754,
        "parsing_res_list": [
            {"block_label": "header", "block_content": "Annual report", "block_bbox": [100, 40, 400, 70], "block_order": null},
            {"block_label": "doc_title", "block_content": "# Forests and people", "block_bbox": [100, 120, 700, 170], "block_order": 1},
            {"block_label": "table", "block_content": "<table><tr><td>Species</td><td>Area, ha</td></tr><tr><td>Pine</td><td>41 200</td></tr></table>", "block_bbox": [[100,600],[900,600],[900,760],[100,760]], "block_order": 3},
            {"block_label": "text", "block_content": "Responsible forest management keeps forests healthy.", "block_bbox": [100, 200, 900, 260], "block_order": 2}
        ]}}]}});
        let r = parse_layout_response(&v).unwrap();
        assert_eq!(r[0].0, "doc_title");
        assert_eq!(r[1].0, "text");
        assert_eq!(r[2].2, [100.0, 600.0, 900.0, 760.0]);
        assert_eq!(r[3].0, "header");
        let regions = to_layout_regions(r, 0.5);
        let t = regions.iter().find(|x| x.label == "table").unwrap();
        assert_eq!(t.table.as_ref().unwrap(), &vec![vec!["Species".to_string(), "Area, ha".into()], vec!["Pine".into(), "41 200".into()]]);
        assert_eq!(regions[0].bbox, [50.0, 60.0, 350.0, 85.0]);
    }

    #[test]
    fn parses_otsl_and_markdown_tables() {
        let o = tdcat_pdf::parse_table_text("<fcel>Species<fcel>Area<nl><fcel>Oak<ecel><nl>");
        assert_eq!(o, vec![vec!["Species".to_string(), "Area".into()], vec!["Oak".into(), "".into()]]);
        let m = tdcat_pdf::parse_table_text("| A | B |\n|---|---|\n| 1 | 2 |");
        assert_eq!(m, vec![vec!["A".to_string(), "B".into()], vec!["1".into(), "2".into()]]);
    }
}
