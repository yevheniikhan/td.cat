//! # tdcat-providers
//!
//! Translation providers are black boxes: a segment with opaque tags goes in, a segment comes
//! out. They never see styles, coordinates or file structure (concept: "межа
//! відповідальності"). Tag integrity, protected fragments, glossary compliance and quotes are
//! checked by td.cat after the provider returns.
//!
//! Implemented: DeepL (API v2, account glossaries, `tag_handling=xml`), Google Gemini (live
//! model list), Anthropic Claude (Messages API), Ollama (local), any OpenAI-compatible server
//! (LM Studio, llama.cpp, vLLM, OpenAI), plus offline `pseudo` and `copy` providers for
//! layout and round-trip tests.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

pub mod pseudo;

/// What a provider can do.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Caps {
    pub glossary: bool,
    pub xml_tags: bool,
    pub context: bool,
    pub formality: bool,
    pub offline: bool,
}

/// A segment as a provider sees it: text with opaque tags, optional neighbours.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Seg {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub context_before: Option<String>,
    #[serde(default)]
    pub context_after: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Translated {
    pub id: String,
    pub text: String,
}

/// Glossary entry passed to LLM providers (DeepL uses account glossaries by ID).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Term {
    pub src: String,
    pub tgt: String,
}

pub trait Provider: Send + Sync {
    /// e.g. `deepl`, `gemini:models/gemini-2.5-flash`.
    fn name(&self) -> String;
    fn caps(&self) -> Caps;
    fn translate(&self, segs: &[Seg], src: &str, tgt: &str, glossary: &[Term]) -> Result<Vec<Translated>>;
}

/// Serializable provider configuration (stored in settings, chosen in the UI).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProviderConfig {
    /// `deepl | gemini | claude | ollama | openai | pseudo | copy`
    pub kind: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub base_url: String,
    /// DeepL account glossary ID.
    #[serde(default)]
    pub glossary_id: String,
    /// DeepL formality: `default | more | less | prefer_more | prefer_less`.
    #[serde(default)]
    pub formality: String,
    /// Segments per request.
    #[serde(default = "default_batch")]
    pub batch: usize,
}

fn default_batch() -> usize {
    20
}

impl Default for ProviderConfig {
    fn default() -> Self {
        ProviderConfig {
            kind: "pseudo".into(),
            api_key: String::new(),
            model: String::new(),
            base_url: String::new(),
            glossary_id: String::new(),
            formality: String::new(),
            batch: 20,
        }
    }
}

impl ProviderConfig {
    pub fn kinds() -> &'static [&'static str] {
        &["deepl", "gemini", "claude", "ollama", "openai", "pseudo", "copy"]
    }
    /// API key from the config or the conventional environment variable.
    pub fn key(&self) -> String {
        if !self.api_key.trim().is_empty() {
            return self.api_key.trim().to_string();
        }
        let var = match self.kind.as_str() {
            "deepl" => "DEEPL_AUTH_KEY",
            "gemini" => "GEMINI_API_KEY",
            "claude" => "ANTHROPIC_API_KEY",
            "openai" => "OPENAI_API_KEY",
            _ => return String::new(),
        };
        std::env::var(var).unwrap_or_default()
    }
    pub fn parse_spec(spec: &str) -> ProviderConfig {
        // `gemini:models/gemini-2.5-flash`, `ollama:qwen3:14b`, `deepl`
        let (kind, model) = match spec.split_once(':') {
            Some((k, m)) => (k.to_string(), m.to_string()),
            None => (spec.to_string(), String::new()),
        };
        ProviderConfig { kind, model, ..Default::default() }
    }
}

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(180))
        .user_agent(concat!("td.cat/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("HTTP client")
}

/// Build a provider from its configuration.
pub fn build(cfg: &ProviderConfig) -> Result<Box<dyn Provider>> {
    Ok(match cfg.kind.as_str() {
        "deepl" => Box::new(DeepL::new(cfg)?),
        "gemini" => Box::new(Llm::new(cfg, LlmApi::Gemini)?),
        "claude" => Box::new(Llm::new(cfg, LlmApi::Claude)?),
        "ollama" => Box::new(Llm::new(cfg, LlmApi::Ollama)?),
        "openai" => Box::new(Llm::new(cfg, LlmApi::OpenAi)?),
        "pseudo" => Box::new(pseudo::Pseudo { expand: 0.3 }),
        "copy" => Box::new(pseudo::Copy),
        k => bail!("unknown provider '{k}' (expected one of {:?})", ProviderConfig::kinds()),
    })
}

/// Live list of models for LLM providers (no static lists: Gemini via `models.list`
/// filtered by `generateContent`, Claude via `/v1/models`, Ollama via `/api/tags`).
pub fn list_models(cfg: &ProviderConfig) -> Result<Vec<String>> {
    let c = client();
    let mut out = vec![];
    match cfg.kind.as_str() {
        "gemini" => {
            let key = cfg.key();
            let mut token = String::new();
            loop {
                let mut url = format!("https://generativelanguage.googleapis.com/v1beta/models?pageSize=200&key={key}");
                if !token.is_empty() {
                    url.push_str(&format!("&pageToken={token}"));
                }
                let v: Value = c.get(&url).send()?.error_for_status()?.json()?;
                for m in v["models"].as_array().cloned().unwrap_or_default() {
                    let methods = m["supportedGenerationMethods"].as_array().cloned().unwrap_or_default();
                    if methods.iter().any(|x| x == "generateContent") {
                        if let Some(n) = m["name"].as_str() {
                            out.push(n.to_string());
                        }
                    }
                }
                token = v["nextPageToken"].as_str().unwrap_or("").to_string();
                if token.is_empty() {
                    break;
                }
            }
        }
        "claude" => {
            let v: Value = c
                .get("https://api.anthropic.com/v1/models?limit=100")
                .header("x-api-key", cfg.key())
                .header("anthropic-version", "2023-06-01")
                .send()?
                .error_for_status()?
                .json()?;
            for m in v["data"].as_array().cloned().unwrap_or_default() {
                if let Some(id) = m["id"].as_str() {
                    out.push(id.to_string());
                }
            }
        }
        "ollama" => {
            let base = if cfg.base_url.is_empty() { "http://localhost:11434".into() } else { cfg.base_url.clone() };
            let v: Value = c.get(format!("{base}/api/tags")).send()?.error_for_status()?.json()?;
            for m in v["models"].as_array().cloned().unwrap_or_default() {
                if let Some(n) = m["name"].as_str() {
                    out.push(n.to_string());
                }
            }
        }
        "openai" => {
            let base = if cfg.base_url.is_empty() { "https://api.openai.com".into() } else { cfg.base_url.trim_end_matches('/').to_string() };
            let mut rq = c.get(format!("{base}/v1/models"));
            if !cfg.key().is_empty() {
                rq = rq.bearer_auth(cfg.key());
            }
            let v: Value = rq.send()?.error_for_status()?.json()?;
            for m in v["data"].as_array().cloned().unwrap_or_default() {
                if let Some(n) = m["id"].as_str() {
                    out.push(n.to_string());
                }
            }
        }
        "deepl" => {
            // DeepL has no models: list account glossaries instead (id — name, pair).
            for g in DeepL::new(cfg)?.glossaries()? {
                out.push(g);
            }
        }
        _ => {}
    }
    out.sort();
    Ok(out)
}

// ----------------------------------------------------------------------------------------
// DeepL
// ----------------------------------------------------------------------------------------

pub struct DeepL {
    key: String,
    base: String,
    glossary_id: String,
    formality: String,
    batch: usize,
}

impl DeepL {
    pub fn new(cfg: &ProviderConfig) -> Result<Self> {
        let key = cfg.key();
        if key.is_empty() {
            bail!("DeepL API key missing (settings or DEEPL_AUTH_KEY)");
        }
        let base = if !cfg.base_url.is_empty() {
            cfg.base_url.trim_end_matches('/').to_string()
        } else if key.ends_with(":fx") {
            "https://api-free.deepl.com".into()
        } else {
            "https://api.deepl.com".into()
        };
        Ok(DeepL { key, base, glossary_id: cfg.glossary_id.clone(), formality: cfg.formality.clone(), batch: cfg.batch.clamp(1, 50) })
    }

    fn lang(code: &str, target: bool) -> String {
        let c = code.to_uppercase();
        match (c.as_str(), target) {
            ("EN", true) => "EN-GB".into(),
            ("PT", true) => "PT-PT".into(),
            _ => c.split(['-', '_']).next().unwrap_or("").to_string(),
        }
    }

    fn auth(&self) -> String {
        format!("DeepL-Auth-Key {}", self.key)
    }

    /// Upload a glossary (`/v2/glossaries`, TSV entries). Returns the DeepL glossary id.
    /// Entries with tabs/newlines are skipped; duplicates keep the first.
    pub fn create_glossary(&self, name: &str, src: &str, tgt: &str, pairs: &[(String, String)]) -> Result<String> {
        let mut seen = std::collections::HashSet::new();
        let tsv: String = pairs
            .iter()
            .filter(|(s, t)| !s.trim().is_empty() && !t.trim().is_empty() && !(s.contains(['\t', '\n']) || t.contains(['\t', '\n'])))
            .filter(|(s, _)| seen.insert(s.trim().to_string()))
            .map(|(s, t)| format!("{}\t{}\n", s.trim(), t.trim()))
            .collect();
        if tsv.is_empty() {
            bail!("glossary is empty");
        }
        let body = json!({
            "name": name,
            "source_lang": Self::lang(src, false).to_lowercase(),
            "target_lang": src_free(&Self::lang(tgt, false)).to_lowercase(),
            "entries": tsv,
            "entries_format": "tsv"
        });
        let r = client().post(format!("{}/v2/glossaries", self.base)).header("Authorization", self.auth()).json(&body).send()?;
        let st = r.status();
        let v: Value = r.json().unwrap_or(Value::Null);
        if !st.is_success() {
            bail!("DeepL HTTP {st}: {}", v["message"].as_str().unwrap_or(""));
        }
        Ok(v["glossary_id"].as_str().unwrap_or("").to_string())
    }

    /// Supported languages (`/v2/languages?type=source|target`) and glossary pairs.
    pub fn languages(&self) -> Result<(Vec<String>, Vec<String>, Vec<String>)> {
        let get = |url: String| -> Result<Value> { Ok(client().get(url).header("Authorization", self.auth()).send()?.error_for_status()?.json()?) };
        let codes = |v: &Value| -> Vec<String> {
            v.as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|l| format!("{} {}", l["language"].as_str().unwrap_or(""), l["name"].as_str().unwrap_or("")))
                .collect()
        };
        let src = codes(&get(format!("{}/v2/languages?type=source", self.base))?);
        let tgt = codes(&get(format!("{}/v2/languages?type=target", self.base))?);
        let pairs = get(format!("{}/v2/glossary-language-pairs", self.base))?["supported_languages"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|p| format!("{}→{}", p["source_lang"].as_str().unwrap_or(""), p["target_lang"].as_str().unwrap_or("")))
            .collect();
        Ok((src, tgt, pairs))
    }

    /// Account glossaries as `id — name (src→tgt, n entries)`.
    pub fn glossaries(&self) -> Result<Vec<String>> {
        let v: Value = client()
            .get(format!("{}/v2/glossaries", self.base))
            .header("Authorization", format!("DeepL-Auth-Key {}", self.key))
            .send()?
            .error_for_status()?
            .json()?;
        Ok(v["glossaries"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|g| {
                format!(
                    "{} — {} ({}→{}, {})",
                    g["glossary_id"].as_str().unwrap_or(""),
                    g["name"].as_str().unwrap_or(""),
                    g["source_lang"].as_str().unwrap_or(""),
                    g["target_lang"].as_str().unwrap_or(""),
                    g["entry_count"]
                )
            })
            .collect())
    }
}

fn src_free(l: &str) -> &str {
    l.split('-').next().unwrap_or(l)
}

impl Provider for DeepL {
    fn name(&self) -> String {
        if self.glossary_id.is_empty() {
            "deepl".into()
        } else {
            "deepl+glossary".into()
        }
    }
    fn caps(&self) -> Caps {
        Caps { glossary: true, xml_tags: true, context: true, formality: true, offline: false }
    }
    fn translate(&self, segs: &[Seg], src: &str, tgt: &str, _glossary: &[Term]) -> Result<Vec<Translated>> {
        let c = client();
        let mut out = vec![];
        for chunk in segs.chunks(self.batch) {
            let mut body = json!({
                "text": chunk.iter().map(|s| s.text.clone()).collect::<Vec<_>>(),
                "source_lang": Self::lang(src, false),
                "target_lang": Self::lang(tgt, true),
                "tag_handling": "xml",
                "ignore_tags": ["x"],
                "preserve_formatting": true,
                "split_sentences": "nonewlines",
            });
            if !self.glossary_id.is_empty() {
                body["glossary_id"] = json!(self.glossary_id.split(' ').next().unwrap_or(""));
            }
            if !self.formality.is_empty() && self.formality != "default" {
                body["formality"] = json!(self.formality);
            }
            // Context: neighbouring source text, not translated, not billed.
            let ctx: Vec<String> = chunk.iter().filter_map(|s| s.context_before.clone()).take(3).collect();
            if !ctx.is_empty() {
                body["context"] = json!(ctx.join(" "));
            }
            let resp = c
                .post(format!("{}/v2/translate", self.base))
                .header("Authorization", format!("DeepL-Auth-Key {}", self.key))
                .json(&body)
                .send()
                .context("DeepL request")?;
            let status = resp.status();
            let v: Value = resp.json().unwrap_or(Value::Null);
            if !status.is_success() {
                bail!("DeepL HTTP {status}: {}", v["message"].as_str().unwrap_or(""));
            }
            let arr = v["translations"].as_array().ok_or_else(|| anyhow!("DeepL: no translations in response"))?;
            for (s, t) in chunk.iter().zip(arr) {
                out.push(Translated { id: s.id.clone(), text: t["text"].as_str().unwrap_or("").to_string() });
            }
        }
        Ok(out)
    }
}

// ----------------------------------------------------------------------------------------
// LLM providers (Gemini, Claude, Ollama, OpenAI-compatible) share one prompt and parser.
// ----------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LlmApi {
    Gemini,
    Claude,
    Ollama,
    OpenAi,
}

pub struct Llm {
    api: LlmApi,
    key: String,
    model: String,
    base: String,
    batch: usize,
}

pub fn language_name(code: &str) -> &str {
    match code.split(['-', '_']).next().unwrap_or(code) {
        "uk" => "Ukrainian",
        "en" => "English",
        "de" => "German",
        "pl" => "Polish",
        "fr" => "French",
        "es" => "Spanish",
        "it" => "Italian",
        "ru" => "Russian",
        "cs" => "Czech",
        "sk" => "Slovak",
        "ro" => "Romanian",
        "lt" => "Lithuanian",
        "lv" => "Latvian",
        "et" => "Estonian",
        "pt" => "Portuguese",
        "nl" => "Dutch",
        "sv" => "Swedish",
        "fi" => "Finnish",
        "ar" => "Arabic",
        "he" => "Hebrew",
        "zh" => "Chinese",
        "ja" => "Japanese",
        other => other,
    }
}

/// System prompt for LLM providers.
pub fn system_prompt(src: &str, tgt: &str, glossary: &[Term]) -> String {
    let mut p = format!(
        "You are a professional {s}→{t} translator for technical, scientific and legal documents.\n\
         Rules:\n\
         1. Translate each segment's text from {s} to {t}. Keep meaning, register and terminology consistent across segments.\n\
         2. Segments contain opaque inline tags: <g id=\"N\">…</g> (paired) and <x id=\"N\"/> (standalone). \
         Keep EVERY tag with the same id, keep paired tags properly nested, move them only if {t} word order requires. \
         Translate the text inside <g>…</g>. Never add, drop, rename or translate tags. <x id=\"pN\"/> are protected values \
         (numbers, URLs, citations, names): keep them exactly.\n\
         3. Keep XML entities (&amp; &lt; &gt;) escaped.\n\
         4. Output ONLY JSON: {{\"translations\":[{{\"id\":\"<segment id>\",\"text\":\"<translation>\"}}]}} with one item per input segment, same ids.\n",
        s = language_name(src),
        t = language_name(tgt)
    );
    if !glossary.is_empty() {
        p.push_str("5. Mandatory glossary (source → target; inflect the target as grammar requires):\n");
        for t in glossary.iter().take(300) {
            p.push_str(&format!("   - {} → {}\n", t.src, t.tgt));
        }
    }
    p
}

pub fn user_prompt(segs: &[Seg]) -> String {
    let items: Vec<Value> = segs
        .iter()
        .map(|s| {
            let mut v = json!({"id": s.id, "text": s.text});
            if let Some(c) = &s.context_before {
                v["context_before"] = json!(c);
            }
            if let Some(c) = &s.context_after {
                v["context_after"] = json!(c);
            }
            v
        })
        .collect();
    format!("Translate these segments (context fields are for reference only, do not translate them):\n{}", json!({"segments": items}))
}

/// Extract `{"translations":[…]}` from an LLM answer (tolerates code fences and chatter).
pub fn parse_llm_json(answer: &str, segs: &[Seg]) -> Result<Vec<Translated>> {
    let start = answer.find('{').ok_or_else(|| anyhow!("no JSON in model answer: {}", &answer[..answer.len().min(200)]))?;
    let end = answer.rfind('}').ok_or_else(|| anyhow!("unterminated JSON in model answer"))?;
    let v: Value = serde_json::from_str(&answer[start..=end]).context("model answer is not valid JSON")?;
    let arr = v["translations"].as_array().or_else(|| v.as_array()).ok_or_else(|| anyhow!("JSON without 'translations'"))?;
    let mut out = vec![];
    for (i, it) in arr.iter().enumerate() {
        let id = it["id"].as_str().map(|s| s.to_string()).or_else(|| segs.get(i).map(|s| s.id.clone())).unwrap_or_default();
        let text = it["text"].as_str().unwrap_or("").to_string();
        out.push(Translated { id, text });
    }
    Ok(out)
}

impl Llm {
    pub fn new(cfg: &ProviderConfig, api: LlmApi) -> Result<Self> {
        let key = cfg.key();
        let (default_model, default_base) = match api {
            LlmApi::Gemini => ("models/gemini-2.5-flash", "https://generativelanguage.googleapis.com"),
            LlmApi::Claude => ("claude-sonnet-5-5", "https://api.anthropic.com"),
            LlmApi::Ollama => ("qwen3:14b", "http://localhost:11434"),
            LlmApi::OpenAi => ("gpt-4.1-mini", "https://api.openai.com"),
        };
        if key.is_empty() && matches!(api, LlmApi::Gemini | LlmApi::Claude) {
            bail!("API key missing for {:?} (settings or environment variable)", api);
        }
        Ok(Llm {
            api,
            key,
            model: if cfg.model.is_empty() { default_model.into() } else { cfg.model.clone() },
            base: if cfg.base_url.is_empty() { default_base.into() } else { cfg.base_url.trim_end_matches('/').into() },
            batch: cfg.batch.clamp(1, 60),
        })
    }

    fn call(&self, system: &str, user: &str) -> Result<String> {
        let c = client();
        match self.api {
            LlmApi::Gemini => {
                let model = if self.model.starts_with("models/") { self.model.clone() } else { format!("models/{}", self.model) };
                let body = json!({
                    "systemInstruction": {"parts": [{"text": system}]},
                    "contents": [{"role": "user", "parts": [{"text": user}]}],
                    "generationConfig": {"temperature": 0.2, "responseMimeType": "application/json"}
                });
                let r = c.post(format!("{}/v1beta/{model}:generateContent", self.base)).header("x-goog-api-key", &self.key).json(&body).send()?;
                let st = r.status();
                let v: Value = r.json().unwrap_or(Value::Null);
                if !st.is_success() {
                    bail!("Gemini HTTP {st}: {}", v["error"]["message"].as_str().unwrap_or(""));
                }
                Ok(v["candidates"][0]["content"]["parts"]
                    .as_array()
                    .map(|p| p.iter().filter_map(|x| x["text"].as_str()).collect::<String>())
                    .unwrap_or_default())
            }
            LlmApi::Claude => {
                let body = json!({
                    "model": self.model,
                    "max_tokens": 8192,
                    "system": system,
                    "messages": [{"role": "user", "content": user}]
                });
                let r =
                    c.post(format!("{}/v1/messages", self.base)).header("x-api-key", &self.key).header("anthropic-version", "2023-06-01").json(&body).send()?;
                let st = r.status();
                let v: Value = r.json().unwrap_or(Value::Null);
                if !st.is_success() {
                    bail!("Claude HTTP {st}: {}", v["error"]["message"].as_str().unwrap_or(""));
                }
                Ok(v["content"].as_array().map(|p| p.iter().filter_map(|x| x["text"].as_str()).collect::<String>()).unwrap_or_default())
            }
            LlmApi::Ollama => {
                let body = json!({
                    "model": self.model, "stream": false, "format": "json",
                    "options": {"temperature": 0.2},
                    "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}]
                });
                let r = c.post(format!("{}/api/chat", self.base)).json(&body).send()?;
                let st = r.status();
                let v: Value = r.json().unwrap_or(Value::Null);
                if !st.is_success() {
                    bail!("Ollama HTTP {st}: {}", v["error"].as_str().unwrap_or(""));
                }
                Ok(v["message"]["content"].as_str().unwrap_or("").to_string())
            }
            LlmApi::OpenAi => {
                let body = json!({
                    "model": self.model, "temperature": 0.2,
                    "response_format": {"type": "json_object"},
                    "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}]
                });
                let mut rq = c.post(format!("{}/v1/chat/completions", self.base)).json(&body);
                if !self.key.is_empty() {
                    rq = rq.bearer_auth(&self.key);
                }
                let r = rq.send()?;
                let st = r.status();
                let v: Value = r.json().unwrap_or(Value::Null);
                if !st.is_success() {
                    bail!("OpenAI-compatible HTTP {st}: {}", v["error"]["message"].as_str().unwrap_or(""));
                }
                Ok(v["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string())
            }
        }
    }
}

/// A line of text recognised on a page image (pixels, top-left origin).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    pub bbox: [f32; 4],
    #[serde(default)]
    pub conf: f32,
}

impl Llm {
    /// One request with an image (PNG) attached; returns the model's text answer.
    pub fn call_vision(&self, system: &str, user: &str, png: &[u8]) -> Result<String> {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(png);
        let c = client();
        match self.api {
            LlmApi::Gemini => {
                let model = if self.model.starts_with("models/") { self.model.clone() } else { format!("models/{}", self.model) };
                let body = json!({
                    "systemInstruction": {"parts": [{"text": system}]},
                    "contents": [{"role": "user", "parts": [{"inline_data": {"mime_type": "image/png", "data": b64}}, {"text": user}]}],
                    "generationConfig": {"temperature": 0.0, "responseMimeType": "application/json"}
                });
                let r = c.post(format!("{}/v1beta/{model}:generateContent", self.base)).header("x-goog-api-key", &self.key).json(&body).send()?;
                let st = r.status();
                let v: Value = r.json().unwrap_or(Value::Null);
                if !st.is_success() {
                    bail!("Gemini HTTP {st}: {}", v["error"]["message"].as_str().unwrap_or(""));
                }
                Ok(v["candidates"][0]["content"]["parts"]
                    .as_array()
                    .map(|p| p.iter().filter_map(|x| x["text"].as_str()).collect::<String>())
                    .unwrap_or_default())
            }
            LlmApi::Claude => {
                let body = json!({
                    "model": self.model, "max_tokens": 8192, "system": system,
                    "messages": [{"role": "user", "content": [
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": b64}},
                        {"type": "text", "text": user}]}]
                });
                let r =
                    c.post(format!("{}/v1/messages", self.base)).header("x-api-key", &self.key).header("anthropic-version", "2023-06-01").json(&body).send()?;
                let st = r.status();
                let v: Value = r.json().unwrap_or(Value::Null);
                if !st.is_success() {
                    bail!("Claude HTTP {st}: {}", v["error"]["message"].as_str().unwrap_or(""));
                }
                Ok(v["content"].as_array().map(|p| p.iter().filter_map(|x| x["text"].as_str()).collect::<String>()).unwrap_or_default())
            }
            LlmApi::Ollama => {
                let body = json!({
                    "model": self.model, "stream": false, "format": "json", "options": {"temperature": 0.0},
                    "messages": [{"role": "system", "content": system}, {"role": "user", "content": user, "images": [b64]}]
                });
                let r = c.post(format!("{}/api/chat", self.base)).json(&body).send()?;
                let st = r.status();
                let v: Value = r.json().unwrap_or(Value::Null);
                if !st.is_success() {
                    bail!("Ollama HTTP {st}: {}", v["error"].as_str().unwrap_or(""));
                }
                Ok(v["message"]["content"].as_str().unwrap_or("").to_string())
            }
            LlmApi::OpenAi => {
                let body = json!({
                    "model": self.model, "temperature": 0.0, "response_format": {"type": "json_object"},
                    "messages": [{"role": "system", "content": system}, {"role": "user", "content": [
                        {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{b64}")}},
                        {"type": "text", "text": user}]}]
                });
                let mut rq = c.post(format!("{}/v1/chat/completions", self.base)).json(&body);
                if !self.key.is_empty() {
                    rq = rq.bearer_auth(&self.key);
                }
                let r = rq.send()?;
                let st = r.status();
                let v: Value = r.json().unwrap_or(Value::Null);
                if !st.is_success() {
                    bail!("OpenAI-compatible HTTP {st}: {}", v["error"]["message"].as_str().unwrap_or(""));
                }
                Ok(v["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string())
            }
        }
    }
}

fn vision_llm(cfg: &ProviderConfig) -> Result<Llm> {
    let api = match cfg.kind.as_str() {
        "gemini" => LlmApi::Gemini,
        "claude" => LlmApi::Claude,
        "ollama" => LlmApi::Ollama,
        "openai" => LlmApi::OpenAi,
        other => bail!("{other} has no vision model; choose gemini, claude, ollama or openai"),
    };
    Llm::new(cfg, api)
}

/// OCR with a vision model: lines of text with pixel boxes.
pub fn vision_ocr(cfg: &ProviderConfig, png: &[u8], width_px: u32, height_px: u32, lang_hint: &str) -> Result<Vec<OcrLine>> {
    let llm = vision_llm(cfg)?;
    let system = "You are an OCR engine. Transcribe every line of text on the page image exactly as printed (no translation, \
                  no correction). Return JSON {\"lines\": [{\"text\": \"...\", \"bbox\": [x0, y0, x1, y1]}]} with pixel \
                  coordinates (origin top-left), one entry per printed line, in reading order.";
    let user = format!("Image size: {width_px}×{height_px} px. Expected language: {}. Return JSON only.", language_name(lang_hint));
    let answer = llm.call_vision(system, &user, png)?;
    let start = answer.find('{').unwrap_or(0);
    let end = answer.rfind('}').map(|e| e + 1).unwrap_or(answer.len());
    let v: Value = serde_json::from_str(&answer[start..end]).map_err(|e| anyhow::anyhow!("vision OCR: bad JSON ({e})"))?;
    let mut out = vec![];
    for l in v["lines"].as_array().cloned().unwrap_or_default() {
        let text = l["text"].as_str().unwrap_or("").trim().to_string();
        let b: Vec<f32> = l["bbox"].as_array().map(|a| a.iter().filter_map(|x| x.as_f64()).map(|x| x as f32).collect()).unwrap_or_default();
        if !text.is_empty() && b.len() == 4 {
            out.push(OcrLine { text, bbox: [b[0], b[1], b[2], b[3]], conf: 0.8 });
        }
    }
    Ok(out)
}

/// Visual QA verdict (concept, layer 14 "VLM"): compare original and translated renders of a page.
pub fn vision_verdict(cfg: &ProviderConfig, side_by_side_png: &[u8]) -> Result<Value> {
    let llm = vision_llm(cfg)?;
    let system = "You check translated document layouts. The image shows the ORIGINAL page on the left and the TRANSLATED page \
                  on the right. Report layout defects of the translation only: overlapping or clipped text, text outside its box, \
                  missing elements, wrong colours, unreadable size, untranslated text. Return JSON {\"ok\": bool, \"issues\": \
                  [{\"what\": \"...\", \"where\": \"...\", \"severity\": \"error|warning\"}]}.";
    let answer = llm.call_vision(system, "Check the right page against the left one. JSON only.", side_by_side_png)?;
    let start = answer.find('{').unwrap_or(0);
    let end = answer.rfind('}').map(|e| e + 1).unwrap_or(answer.len());
    Ok(serde_json::from_str(&answer[start..end]).unwrap_or(json!({"ok": true, "issues": [], "raw": answer})))
}

impl Provider for Llm {
    fn name(&self) -> String {
        let k = match self.api {
            LlmApi::Gemini => "gemini",
            LlmApi::Claude => "claude",
            LlmApi::Ollama => "ollama",
            LlmApi::OpenAi => "openai",
        };
        format!("{k}:{}", self.model)
    }
    fn caps(&self) -> Caps {
        Caps { glossary: true, xml_tags: true, context: true, formality: false, offline: self.api == LlmApi::Ollama }
    }
    fn translate(&self, segs: &[Seg], src: &str, tgt: &str, glossary: &[Term]) -> Result<Vec<Translated>> {
        let mut out = vec![];
        for chunk in segs.chunks(self.batch) {
            // Only glossary terms that occur in this chunk (keeps prompts short).
            let text: String = chunk.iter().map(|s| s.text.to_lowercase()).collect::<Vec<_>>().join("\n");
            let terms: Vec<Term> = glossary.iter().filter(|t| text.contains(&t.src.to_lowercase())).cloned().collect();
            let sys = system_prompt(src, tgt, &terms);
            let usr = user_prompt(chunk);
            let mut answer = self.call(&sys, &usr)?;
            let mut parsed = parse_llm_json(&answer, chunk);
            if parsed.is_err() {
                // one retry with a stricter reminder
                answer = self.call(&sys, &format!("{usr}\nReturn ONLY the JSON object."))?;
                parsed = parse_llm_json(&answer, chunk);
            }
            let parsed = parsed?;
            for s in chunk {
                let t = parsed.iter().find(|t| t.id == s.id).map(|t| t.text.clone()).unwrap_or_default();
                out.push(Translated { id: s.id.clone(), text: t });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn llm_json_parsing() {
        let segs = vec![Seg { id: "a".into(), text: "x".into(), context_before: None, context_after: None }];
        let t = parse_llm_json("```json\n{\"translations\":[{\"id\":\"a\",\"text\":\"ікс\"}]}\n```", &segs).unwrap();
        assert_eq!(t[0].text, "ікс");
        assert!(system_prompt("en", "uk", &[Term { src: "stand".into(), tgt: "деревостан".into() }]).contains("stand → деревостан"));
    }
    #[test]
    fn spec_parsing() {
        let c = ProviderConfig::parse_spec("ollama:qwen3:14b");
        assert_eq!(c.kind, "ollama");
        assert_eq!(c.model, "qwen3:14b");
    }
}
