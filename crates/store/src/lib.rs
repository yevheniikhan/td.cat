//! # tdcat-store
//!
//! One local SQLite database (bundled, no server) for everything that outlives a session:
//!
//! * **Translation memory** with FTS5 trigram candidate search and weighted fuzzy scoring
//!   (word Levenshtein 60 % + character Levenshtein 40 %, penalties for tags and numbers),
//!   context matches = 101 % (like Trados Context Match / memoQ ICE).
//! * **Glossaries** with a category taxonomy (closure table), verified/unverified terms with
//!   source URLs, append-only revisions, and merging with explicit priorities.
//! * **IR snapshots** (content-addressed commits with parents): the "versioned IR".
//! * **Audit log**: append-only events (UPDATE/DELETE blocked by triggers) on a SHA-256
//!   hash chain, so tampering is detectable.

use anyhow::{bail, Context, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use tdcat_ir::Document;

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE IF NOT EXISTS document(
  id INTEGER PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL, source_sha256 TEXT NOT NULL UNIQUE,
  src_lang TEXT, tgt_lang TEXT, created_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS ir_commit(
  id TEXT PRIMARY KEY, parent TEXT, document_sha256 TEXT NOT NULL, message TEXT, created_at TEXT NOT NULL,
  json TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS ir_commit_doc ON ir_commit(document_sha256, created_at);
CREATE TABLE IF NOT EXISTS branch(
  name TEXT NOT NULL, document_sha256 TEXT NOT NULL, head TEXT NOT NULL, updated_at TEXT NOT NULL,
  PRIMARY KEY(name, document_sha256));
CREATE TABLE IF NOT EXISTS translation_job(
  id INTEGER PRIMARY KEY, document_sha256 TEXT NOT NULL, scenario TEXT NOT NULL, glossaries TEXT,
  ir_commit TEXT, target_sha256 TEXT, target_path TEXT, started_at TEXT NOT NULL, finished_at TEXT);
CREATE TABLE IF NOT EXISTS segment_version(
  id INTEGER PRIMARY KEY, segment_id TEXT NOT NULL, document_sha256 TEXT NOT NULL, job_id INTEGER,
  tgt TEXT, status TEXT NOT NULL CHECK(status IN ('not_translated','translated','reviewed','approved','rejected')),
  origin TEXT, match_score INTEGER, provider TEXT, created_at TEXT NOT NULL, author TEXT);
CREATE INDEX IF NOT EXISTS segment_version_seg ON segment_version(segment_id, id);
CREATE TABLE IF NOT EXISTS tm_unit(
  id INTEGER PRIMARY KEY, src TEXT NOT NULL, tgt TEXT NOT NULL, src_lang TEXT NOT NULL, tgt_lang TEXT NOT NULL,
  src_norm TEXT NOT NULL, src_hash TEXT NOT NULL, prev_hash TEXT, next_hash TEXT, origin TEXT,
  created_at TEXT NOT NULL, UNIQUE(src, tgt, src_lang, tgt_lang, prev_hash, next_hash));
CREATE INDEX IF NOT EXISTS tm_unit_hash ON tm_unit(src_hash, src_lang, tgt_lang);
CREATE VIRTUAL TABLE IF NOT EXISTS tm_index USING fts5(src_norm, content='tm_unit', content_rowid='id', tokenize='trigram');
CREATE TRIGGER IF NOT EXISTS tm_ai AFTER INSERT ON tm_unit BEGIN
  INSERT INTO tm_index(rowid, src_norm) VALUES (new.id, new.src_norm); END;
CREATE TRIGGER IF NOT EXISTS tm_ad AFTER DELETE ON tm_unit BEGIN
  INSERT INTO tm_index(tm_index, rowid, src_norm) VALUES('delete', old.id, old.src_norm); END;
CREATE TABLE IF NOT EXISTS category(id INTEGER PRIMARY KEY, name TEXT NOT NULL, parent_id INTEGER REFERENCES category(id));
CREATE TABLE IF NOT EXISTS category_closure(ancestor INTEGER, descendant INTEGER, depth INTEGER, PRIMARY KEY(ancestor, descendant));
CREATE TABLE IF NOT EXISTS glossary(
  id INTEGER PRIMARY KEY, name TEXT NOT NULL, topic TEXT, src_lang TEXT NOT NULL, tgt_lang TEXT NOT NULL,
  category_id INTEGER REFERENCES category(id), created_at TEXT NOT NULL, source TEXT,
  kind TEXT NOT NULL CHECK(kind IN ('base','temp')));
CREATE TABLE IF NOT EXISTS term(
  id INTEGER PRIMARY KEY, glossary_id INTEGER NOT NULL REFERENCES glossary(id) ON DELETE CASCADE,
  src TEXT NOT NULL, tgt TEXT NOT NULL, context TEXT, source_url TEXT, dnt INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL CHECK(status IN ('verified','unverified')) DEFAULT 'unverified',
  updated_at TEXT NOT NULL, UNIQUE(glossary_id, src));
CREATE TABLE IF NOT EXISTS term_revision(
  id INTEGER PRIMARY KEY, term_id INTEGER NOT NULL, tgt TEXT, status TEXT, changed_at TEXT NOT NULL, author TEXT);
CREATE TABLE IF NOT EXISTS event(
  id INTEGER PRIMARY KEY, at TEXT NOT NULL, actor TEXT NOT NULL, entity TEXT NOT NULL, entity_id TEXT,
  action TEXT NOT NULL, payload TEXT, prev_hash TEXT NOT NULL, hash TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS event_no_update BEFORE UPDATE ON event BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;
CREATE TRIGGER IF NOT EXISTS event_no_delete BEFORE DELETE ON event BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;
"#;

fn now() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

static TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"<[^>]+>").unwrap());
static NUM: Lazy<Regex> = Lazy::new(|| Regex::new(r"\d+(?:[.,]\d+)?").unwrap());
static WORD: Lazy<Regex> = Lazy::new(|| Regex::new(r"[\w#]+|[^\w\s]").unwrap());
static WS: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());

/// Normalisation for fuzzy matching: tags removed, numbers → `#`, whitespace collapsed,
/// lowercase. Numbers and tags must not "break" a match.
pub fn norm(markup: &str) -> String {
    let t = TAG.replace_all(markup, "");
    let t = tdcat_segment::unescape(&t);
    let t = NUM.replace_all(&t, "#");
    WS.replace_all(t.trim(), " ").to_lowercase()
}

fn lev<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn sim<T: PartialEq>(a: &[T], b: &[T]) -> f64 {
    let m = a.len().max(b.len());
    if m == 0 {
        return 1.0;
    }
    1.0 - lev(a, b) as f64 / m as f64
}

/// Fuzzy score 0–100 (101 is assigned by the caller for context matches).
pub fn score(src: &str, cand: &str) -> u8 {
    let (a, b) = (norm(src), norm(cand));
    let aw: Vec<&str> = WORD.find_iter(&a).map(|m| m.as_str()).collect();
    let bw: Vec<&str> = WORD.find_iter(&b).map(|m| m.as_str()).collect();
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let mut s = 100.0 * (0.6 * sim(&aw, &bw) + 0.4 * sim(&ac, &bc));
    if TAG.find_iter(src).count() != TAG.find_iter(cand).count() {
        s -= 2.0;
    }
    let na: Vec<&str> = NUM.find_iter(src).map(|m| m.as_str()).collect();
    let nb: Vec<&str> = NUM.find_iter(cand).map(|m| m.as_str()).collect();
    if na != nb {
        s -= 1.0;
    }
    s.round().clamp(0.0, 100.0) as u8
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TmMatch {
    pub score: u8,
    pub src: String,
    pub tgt: String,
    pub origin: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GlossaryInfo {
    pub id: i64,
    pub name: String,
    pub category: Option<String>,
    pub kind: String,
    pub src_lang: String,
    pub tgt_lang: String,
    pub terms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TermRow {
    pub id: i64,
    pub src: String,
    pub tgt: String,
    pub status: String,
    pub source_url: Option<String>,
    pub context: Option<String>,
    pub dnt: bool,
}

/// A term after merging several glossaries.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MergedTerm {
    pub src: String,
    pub tgt: String,
    pub status: String,
    pub from: String,
    pub dnt: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Conflict {
    pub src: String,
    pub a: String,
    pub a_from: String,
    pub b: String,
    pub b_from: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub id: i64,
    pub at: String,
    pub actor: String,
    pub entity: String,
    pub entity_id: Option<String>,
    pub action: String,
    pub payload: Option<String>,
    pub hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CommitInfo {
    pub id: String,
    pub parent: Option<String>,
    pub message: String,
    pub created_at: String,
}

pub struct Store {
    pub conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).ok();
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Store { conn })
    }

    pub fn open_memory() -> Result<Store> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(Store { conn })
    }

    /// Default location: `%APPDATA%\td.cat\tdcat.db` on Windows, `~/.local/share/td.cat` elsewhere.
    pub fn default_path() -> std::path::PathBuf {
        if let Ok(p) = std::env::var("TDCAT_DB") {
            return p.into();
        }
        let base = std::env::var("APPDATA")
            .map(std::path::PathBuf::from)
            .or_else(|_| std::env::var("XDG_DATA_HOME").map(std::path::PathBuf::from))
            .or_else(|_| std::env::var("HOME").map(|h| std::path::PathBuf::from(h).join(".local").join("share")))
            .unwrap_or_else(|_| std::path::PathBuf::from("."));
        base.join("td.cat").join("tdcat.db")
    }

    // ------------------------------------------------------------------ TM

    #[allow(clippy::too_many_arguments)]
    pub fn tm_add(&self, src: &str, tgt: &str, src_lang: &str, tgt_lang: &str, prev: Option<&str>, next: Option<&str>, origin: &str) -> Result<bool> {
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO tm_unit(src,tgt,src_lang,tgt_lang,src_norm,src_hash,prev_hash,next_hash,origin,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![src, tgt, src_lang, tgt_lang, norm(src), tdcat_ir::text_hash(src), prev.unwrap_or(""), next.unwrap_or(""), origin, now()],
        )?;
        Ok(n > 0)
    }

    pub fn tm_count(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT count(*) FROM tm_unit", [], |r| r.get(0))?)
    }

    /// Fuzzy lookup: exact hash hits first, then FTS5 trigram candidates scored in Rust.
    /// Concordance search: TM units whose source or target contains `query` (case-insensitive),
    /// newest first. Returns `(src, tgt, created_at)` markup.
    pub fn concordance(&self, query: &str, src_lang: &str, tgt_lang: &str, limit: usize) -> Result<Vec<(String, String, String)>> {
        let q = query.trim();
        if q.chars().count() < 2 {
            return Ok(vec![]);
        }
        let like = format!("%{}%", q.replace('%', "\\%").replace('_', "\\_"));
        let mut st = self.conn.prepare(
            "SELECT src, tgt, created_at FROM tm_unit WHERE src_lang=?1 AND tgt_lang=?2
             AND (src LIKE ?3 ESCAPE '\\' OR tgt LIKE ?3 ESCAPE '\\') ORDER BY id DESC LIMIT ?4",
        )?;
        let rows = st.query_map(params![src_lang, tgt_lang, like, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn tm_lookup(
        &self,
        src: &str,
        src_lang: &str,
        tgt_lang: &str,
        prev: Option<&str>,
        next: Option<&str>,
        threshold: u8,
        k: usize,
    ) -> Result<Vec<TmMatch>> {
        let n = norm(src);
        let mut cands: Vec<(i64, String, String, String, String, Option<String>, String)> = vec![];
        {
            let mut st = self.conn.prepare(
                "SELECT id, src, tgt, prev_hash, next_hash, origin, created_at FROM tm_unit WHERE src_hash=?1 AND src_lang=?2 AND tgt_lang=?3 ORDER BY id DESC LIMIT 50",
            )?;
            let rows = st.query_map(params![tdcat_ir::text_hash(src), src_lang, tgt_lang], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
            })?;
            for r in rows {
                cands.push(r?);
            }
        }
        let chars: Vec<char> = n.chars().collect();
        if chars.len() >= 3 {
            let mut grams: Vec<String> = chars.windows(3).map(|w| w.iter().collect::<String>()).filter(|g| !g.contains('"')).collect();
            grams.sort();
            grams.dedup();
            grams.truncate(64);
            let q = grams.iter().map(|g| format!("\"{g}\"")).collect::<Vec<_>>().join(" OR ");
            let mut st = self.conn.prepare(
                "SELECT u.id, u.src, u.tgt, u.prev_hash, u.next_hash, u.origin, u.created_at FROM tm_index JOIN tm_unit u ON u.id = tm_index.rowid
                 WHERE tm_index MATCH ?1 AND u.src_lang=?2 AND u.tgt_lang=?3 ORDER BY rank LIMIT 200",
            )?;
            let rows = st.query_map(params![q, src_lang, tgt_lang], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?;
            for r in rows.flatten() {
                if !cands.iter().any(|c| c.0 == r.0) {
                    cands.push(r);
                }
            }
        }
        let mut out: Vec<TmMatch> = vec![];
        for (_, s, t, p, nx, origin, created) in cands {
            let mut sc = score(src, &s);
            if sc == 100 && s == src && prev.map_or(false, |x| !x.is_empty() && x == p) && next.map_or(true, |x| x == nx) {
                sc = 101;
            }
            if sc >= threshold && !out.iter().any(|m| m.tgt == t && m.src == s) {
                out.push(TmMatch { score: sc, src: s, tgt: t, origin, created_at: created });
            }
        }
        out.sort_by(|a, b| b.score.cmp(&a.score).then(b.created_at.cmp(&a.created_at)));
        out.truncate(k);
        Ok(out)
    }

    pub fn tm_all(&self, src_lang: &str, tgt_lang: &str) -> Result<Vec<(String, String, String)>> {
        let mut st = self.conn.prepare("SELECT src, tgt, created_at FROM tm_unit WHERE src_lang=?1 AND tgt_lang=?2 ORDER BY id")?;
        let rows = st.query_map(params![src_lang, tgt_lang], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ------------------------------------------------------------------ glossaries

    pub fn add_category(&self, name: &str, parent: Option<i64>) -> Result<i64> {
        self.conn.execute("INSERT INTO category(name, parent_id) VALUES (?1, ?2)", params![name, parent])?;
        let id = self.conn.last_insert_rowid();
        self.conn.execute("INSERT INTO category_closure VALUES (?1, ?1, 0)", params![id])?;
        if let Some(p) = parent {
            self.conn.execute("INSERT INTO category_closure SELECT ancestor, ?1, depth + 1 FROM category_closure WHERE descendant = ?2", params![id, p])?;
        }
        Ok(id)
    }

    /// Find or create a category path like `forestry/remote sensing`.
    pub fn category_path(&self, path: &str) -> Result<Option<i64>> {
        let mut parent: Option<i64> = None;
        for part in path.split('/').map(str::trim).filter(|s| !s.is_empty()) {
            let found: Option<i64> =
                self.conn.query_row("SELECT id FROM category WHERE name=?1 AND parent_id IS ?2", params![part, parent], |r| r.get(0)).optional()?;
            parent = Some(match found {
                Some(id) => id,
                None => self.add_category(part, parent)?,
            });
        }
        Ok(parent)
    }

    pub fn categories(&self) -> Result<Vec<(i64, String, Option<i64>, i64)>> {
        let mut st = self
            .conn
            .prepare("SELECT c.id, c.name, c.parent_id, (SELECT max(depth) FROM category_closure WHERE descendant=c.id) FROM category c ORDER BY c.id")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn create_glossary(&self, name: &str, category: Option<i64>, kind: &str, src_lang: &str, tgt_lang: &str, source: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO glossary(name, category_id, kind, src_lang, tgt_lang, created_at, source) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![name, category, kind, src_lang, tgt_lang, now(), source],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn glossaries(&self) -> Result<Vec<GlossaryInfo>> {
        let mut st = self.conn.prepare(
            "SELECT g.id, g.name, c.name, g.kind, g.src_lang, g.tgt_lang, (SELECT count(*) FROM term t WHERE t.glossary_id=g.id)
             FROM glossary g LEFT JOIN category c ON c.id=g.category_id ORDER BY g.id",
        )?;
        let rows = st.query_map([], |r| {
            Ok(GlossaryInfo {
                id: r.get(0)?,
                name: r.get(1)?,
                category: r.get(2)?,
                kind: r.get(3)?,
                src_lang: r.get(4)?,
                tgt_lang: r.get(5)?,
                terms: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Glossaries of a taxonomy branch (all descendants of a category).
    pub fn glossaries_in_branch(&self, category: i64) -> Result<Vec<i64>> {
        let mut st =
            self.conn.prepare("SELECT g.id FROM glossary g JOIN category_closure cc ON cc.descendant = g.category_id WHERE cc.ancestor = ?1 ORDER BY g.id")?;
        let rows = st.query_map(params![category], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_term(&self, gid: i64, src: &str, tgt: &str, status: &str, url: Option<&str>, context: Option<&str>, dnt: bool, author: &str) -> Result<i64> {
        if status != "verified" && status != "unverified" {
            bail!("term status must be verified|unverified");
        }
        let ts = now();
        self.conn.execute(
            "INSERT INTO term(glossary_id, src, tgt, status, source_url, context, dnt, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(glossary_id, src) DO UPDATE SET tgt=excluded.tgt, status=excluded.status,
               source_url=coalesce(excluded.source_url, term.source_url), context=coalesce(excluded.context, term.context),
               dnt=excluded.dnt, updated_at=excluded.updated_at",
            params![gid, src, tgt, status, url, context, dnt as i64, ts],
        )?;
        let tid: i64 = self.conn.query_row("SELECT id FROM term WHERE glossary_id=?1 AND src=?2", params![gid, src], |r| r.get(0))?;
        self.conn
            .execute("INSERT INTO term_revision(term_id, tgt, status, changed_at, author) VALUES (?1,?2,?3,?4,?5)", params![tid, tgt, status, ts, author])?;
        Ok(tid)
    }

    pub fn terms(&self, gid: i64) -> Result<Vec<TermRow>> {
        let mut st = self.conn.prepare("SELECT id, src, tgt, status, source_url, context, dnt FROM term WHERE glossary_id=?1 ORDER BY src COLLATE NOCASE")?;
        let rows = st.query_map(params![gid], |r| {
            Ok(TermRow {
                id: r.get(0)?,
                src: r.get(1)?,
                tgt: r.get(2)?,
                status: r.get(3)?,
                source_url: r.get(4)?,
                context: r.get(5)?,
                dnt: r.get::<_, i64>(6)? != 0,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn term_history(&self, term_id: i64) -> Result<Vec<(String, String, String, Option<String>)>> {
        let mut st = self.conn.prepare("SELECT tgt, status, changed_at, author FROM term_revision WHERE term_id=?1 ORDER BY id")?;
        let rows = st.query_map(params![term_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Merge glossaries. Priority: document override > explicit order > deeper category >
    /// verified > newer. Conflicts are reported, never silently dropped.
    pub fn merge(&self, glossary_ids: &[i64], overrides: &[(String, String)]) -> Result<(Vec<MergedTerm>, Vec<Conflict>)> {
        use std::collections::BTreeMap;
        let mut best: BTreeMap<String, (MergedTerm, (i64, i64, bool, String))> = BTreeMap::new();
        let mut conflicts = vec![];
        for (order, gid) in glossary_ids.iter().enumerate() {
            let (gname, depth): (String, i64) = self.conn.query_row(
                "SELECT g.name, coalesce((SELECT max(depth) FROM category_closure WHERE descendant=g.category_id), 0) FROM glossary g WHERE g.id=?1",
                params![gid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let mut st = self.conn.prepare("SELECT src, tgt, status, updated_at, dnt FROM term WHERE glossary_id=?1")?;
            let rows = st.query_map(params![gid], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?))
            })?;
            for row in rows {
                let (src, tgt, status, upd, dnt) = row?;
                let key = (-(order as i64), depth, status == "verified", upd);
                let k = src.to_lowercase();
                let cand = MergedTerm { src: src.clone(), tgt: tgt.clone(), status, from: gname.clone(), dnt: dnt != 0 };
                match best.get(&k) {
                    Some((cur, ck)) => {
                        if cur.tgt != tgt {
                            conflicts.push(Conflict { src: src.clone(), a: cur.tgt.clone(), a_from: cur.from.clone(), b: tgt.clone(), b_from: gname.clone() });
                        }
                        if key > *ck {
                            best.insert(k, (cand, key));
                        }
                    }
                    None => {
                        best.insert(k, (cand, key));
                    }
                }
            }
        }
        for (s, t) in overrides {
            best.insert(
                s.to_lowercase(),
                (
                    MergedTerm { src: s.clone(), tgt: t.clone(), status: "verified".into(), from: "document-override".into(), dnt: false },
                    (i64::MAX, 0, true, String::new()),
                ),
            );
        }
        Ok((best.into_values().map(|(m, _)| m).collect(), conflicts))
    }

    /// Import `src;tgt[;status[;url]]` or tab-separated lines. Returns the number of terms.
    pub fn import_csv(&self, gid: i64, text: &str, author: &str) -> Result<usize> {
        let mut n = 0;
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let sep = if line.contains('\t') {
                '\t'
            } else if line.contains(';') {
                ';'
            } else {
                ','
            };
            let cols: Vec<&str> = line.split(sep).map(|c| c.trim().trim_matches('"')).collect();
            if cols.len() < 2 || cols[0].eq_ignore_ascii_case("source") || cols[0].eq_ignore_ascii_case("src") {
                continue;
            }
            let status = cols.get(2).filter(|s| **s == "verified" || **s == "unverified").copied().unwrap_or("verified");
            let url = cols.get(3).filter(|s| !s.is_empty()).copied();
            self.upsert_term(gid, cols[0], cols[1], status, url, None, cols[0] == cols[1], author)?;
            n += 1;
        }
        Ok(n)
    }

    /// TBX (TBX-Basic-like) export for MultiTerm / memoQ term bases.
    pub fn export_tbx(&self, gid: i64) -> Result<String> {
        let (name, sl, tl): (String, String, String) =
            self.conn.query_row("SELECT name, src_lang, tgt_lang FROM glossary WHERE id=?1", params![gid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let e = tdcat_segment::escape;
        let mut s = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<martif type=\"TBX\" xml:lang=\"{sl}\"><martifHeader><fileDesc><titleStmt><title>{}</title></titleStmt><sourceDesc><p>td.cat</p></sourceDesc></fileDesc></martifHeader><text><body>\n",
            e(&name)
        );
        for t in self.terms(gid)? {
            s.push_str(&format!(
                "<termEntry id=\"t{}\"><descrip type=\"note\">{}</descrip><langSet xml:lang=\"{sl}\"><tig><term>{}</term></tig></langSet><langSet xml:lang=\"{tl}\"><tig><term>{}</term></tig></langSet></termEntry>\n",
                t.id,
                e(&format!("{}{}", t.status, t.source_url.map(|u| format!(" {u}")).unwrap_or_default())),
                e(&t.src),
                e(&t.tgt)
            ));
        }
        s.push_str("</body></text></martif>\n");
        Ok(s)
    }

    // ------------------------------------------------------------------ IR commits

    /// Store a snapshot; returns its commit ID (SHA-256 of the canonical JSON).
    pub fn commit(&self, doc: &Document, parent: Option<&str>, message: &str) -> Result<String> {
        let json = doc.canonical_json();
        let id = hex::encode(Sha256::digest(json.as_bytes()));
        self.conn.execute(
            "INSERT OR IGNORE INTO ir_commit(id, parent, document_sha256, message, created_at, json) VALUES (?1,?2,?3,?4,?5,?6)",
            params![id, parent, doc.sha256, message, now(), json],
        )?;
        self.conn.execute(
            "INSERT OR IGNORE INTO document(name, kind, source_sha256, src_lang, tgt_lang, created_at) VALUES (?1,?2,?3,?4,?5,?6)",
            params![doc.src, doc.kind.as_str(), doc.sha256, doc.src_lang, doc.tgt_lang, now()],
        )?;
        Ok(id)
    }

    pub fn load_commit(&self, id: &str) -> Result<Document> {
        let json: String = self
            .conn
            .query_row("SELECT json FROM ir_commit WHERE id LIKE ?1 || '%' ORDER BY created_at DESC LIMIT 1", params![id], |r| r.get(0))
            .with_context(|| format!("commit {id} not found"))?;
        Document::from_json(&json)
    }

    pub fn log(&self, document_sha256: &str) -> Result<Vec<CommitInfo>> {
        let mut st = self.conn.prepare("SELECT id, parent, message, created_at FROM ir_commit WHERE document_sha256=?1 ORDER BY created_at, rowid")?;
        let rows = st.query_map(params![document_sha256], |r| {
            Ok(CommitInfo { id: r.get(0)?, parent: r.get(1)?, message: r.get::<_, Option<String>>(2)?.unwrap_or_default(), created_at: r.get(3)? })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Latest commit for a document with the same *name* (for incremental updates of a new
    /// version of the same file).
    /// Point a named branch (e.g. `review`, `client-v2`) of a document at a commit.
    pub fn set_branch(&self, name: &str, document_sha256: &str, head: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO branch(name, document_sha256, head, updated_at) VALUES (?1,?2,?3,?4)
             ON CONFLICT(name, document_sha256) DO UPDATE SET head=excluded.head, updated_at=excluded.updated_at",
            params![name, document_sha256, head, now()],
        )?;
        Ok(())
    }

    /// Branches of a document: `(name, head)`.
    pub fn branches(&self, document_sha256: &str) -> Result<Vec<(String, String)>> {
        let mut st = self.conn.prepare("SELECT name, head FROM branch WHERE document_sha256=?1 ORDER BY name")?;
        let rows = st.query_map(params![document_sha256], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn latest_commit_by_name(&self, name: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT c.id FROM ir_commit c JOIN document d ON d.source_sha256=c.document_sha256 WHERE d.name=?1 ORDER BY c.created_at DESC, c.rowid DESC LIMIT 1",
                params![name],
                |r| r.get(0),
            )
            .optional()?)
    }

    // ------------------------------------------------------------------ jobs & versions

    pub fn start_job(&self, doc_sha: &str, scenario: &str, glossaries: &str, ir_commit: Option<&str>) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO translation_job(document_sha256, scenario, glossaries, ir_commit, started_at) VALUES (?1,?2,?3,?4,?5)",
            params![doc_sha, scenario, glossaries, ir_commit, now()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn finish_job(&self, job: i64, ir_commit: &str, target_sha: &str, target_path: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE translation_job SET ir_commit=?2, target_sha256=?3, target_path=?4, finished_at=?5 WHERE id=?1",
            params![job, ir_commit, target_sha, target_path, now()],
        )?;
        Ok(())
    }

    pub fn jobs(&self, limit: usize) -> Result<Vec<serde_json::Value>> {
        let mut st = self.conn.prepare(
            "SELECT j.id, coalesce(d.name, j.document_sha256), j.scenario, j.started_at, j.finished_at, j.ir_commit, j.target_path
             FROM translation_job j LEFT JOIN document d ON d.source_sha256=j.document_sha256 ORDER BY j.id DESC LIMIT ?1",
        )?;
        let rows = st.query_map(params![limit as i64], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?, "document": r.get::<_, String>(1)?, "scenario": r.get::<_, String>(2)?,
                "started_at": r.get::<_, String>(3)?, "finished_at": r.get::<_, Option<String>>(4)?,
                "ir_commit": r.get::<_, Option<String>>(5)?, "target": r.get::<_, Option<String>>(6)?
            }))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_version(
        &self,
        seg_id: &str,
        doc_sha: &str,
        job: Option<i64>,
        tgt: Option<&str>,
        status: &str,
        origin: &str,
        score: Option<u8>,
        provider: Option<&str>,
        author: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO segment_version(segment_id, document_sha256, job_id, tgt, status, origin, match_score, provider, created_at, author) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![seg_id, doc_sha, job, tgt, status, origin, score.map(|s| s as i64), provider, now(), author],
        )?;
        Ok(())
    }

    pub fn segment_history(&self, seg_id: &str) -> Result<Vec<serde_json::Value>> {
        let mut st =
            self.conn.prepare("SELECT tgt, status, origin, match_score, provider, created_at, author FROM segment_version WHERE segment_id=?1 ORDER BY id")?;
        let rows = st.query_map(params![seg_id], |r| {
            Ok(serde_json::json!({
                "tgt": r.get::<_, Option<String>>(0)?, "status": r.get::<_, String>(1)?, "origin": r.get::<_, Option<String>>(2)?,
                "score": r.get::<_, Option<i64>>(3)?, "provider": r.get::<_, Option<String>>(4)?, "at": r.get::<_, String>(5)?,
                "author": r.get::<_, Option<String>>(6)?
            }))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ------------------------------------------------------------------ audit

    /// Append an event to the hash chain: `hash = sha256(prev_hash | at | actor | … )`.
    pub fn log_event(&self, actor: &str, entity: &str, entity_id: &str, action: &str, payload: &serde_json::Value) -> Result<String> {
        let prev: String =
            self.conn.query_row("SELECT hash FROM event ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).optional()?.unwrap_or_else(|| "0".repeat(64));
        let at = now();
        let p = payload.to_string();
        let h = hex::encode(Sha256::digest(format!("{prev}|{at}|{actor}|{entity}|{entity_id}|{action}|{p}").as_bytes()));
        self.conn.execute(
            "INSERT INTO event(at, actor, entity, entity_id, action, payload, prev_hash, hash) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![at, actor, entity, entity_id, action, p, prev, h],
        )?;
        Ok(h)
    }

    /// Recompute the chain. Returns the ID of the first broken event, if any.
    pub fn verify_chain(&self) -> Result<Option<i64>> {
        let mut st = self.conn.prepare("SELECT id, at, actor, entity, entity_id, action, payload, prev_hash, hash FROM event ORDER BY id")?;
        let mut rows = st.query([])?;
        let mut prev = "0".repeat(64);
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let (at, actor, entity, eid, action, payload, ph, h): (String, String, String, Option<String>, String, Option<String>, String, String) =
                (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?);
            let calc = hex::encode(Sha256::digest(
                format!("{prev}|{at}|{actor}|{entity}|{}|{action}|{}", eid.unwrap_or_default(), payload.unwrap_or_default()).as_bytes(),
            ));
            if ph != prev || calc != h {
                return Ok(Some(id));
            }
            prev = h;
        }
        Ok(None)
    }

    pub fn events(&self, limit: usize) -> Result<Vec<Event>> {
        let mut st = self.conn.prepare("SELECT id, at, actor, entity, entity_id, action, payload, hash FROM event ORDER BY id DESC LIMIT ?1")?;
        let rows = st.query_map(params![limit as i64], |r| {
            Ok(Event {
                id: r.get(0)?,
                at: r.get(1)?,
                actor: r.get(2)?,
                entity: r.get(3)?,
                entity_id: r.get(4)?,
                action: r.get(5)?,
                payload: r.get(6)?,
                hash: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concordance_finds_phrases_in_both_languages() {
        let st = Store::open_memory().unwrap();
        st.tm_add("Certified forest districts protect rare species.", "Сертифіковані лісництва охороняють рідкісні види.", "en", "uk", None, None, "test")
            .unwrap();
        st.tm_add("Clear-cuts are detected within days.", "Суцільні рубки виявляють за лічені дні.", "en", "uk", None, None, "test").unwrap();
        assert_eq!(st.concordance("forest district", "en", "uk", 10).unwrap().len(), 1);
        assert_eq!(st.concordance("рубки", "en", "uk", 10).unwrap().len(), 1);
        assert_eq!(st.concordance("50%_", "en", "uk", 10).unwrap().len(), 0);
    }

    #[test]
    fn tm_fuzzy_and_context() {
        let s = Store::open_memory().unwrap();
        s.tm_add("Overall accuracy reached 91.4%.", "Загальна точність досягла 91,4 %.", "en", "uk", Some("A"), Some("B"), "test").unwrap();
        s.tm_add("NDVI declined after the 2020 drought.", "NDVI знизився після посухи 2020 року.", "en", "uk", None, None, "test").unwrap();
        let m = s.tm_lookup("Overall accuracy reached 91.4%.", "en", "uk", Some("A"), Some("B"), 70, 5).unwrap();
        assert_eq!(m[0].score, 101, "context match");
        let m = s.tm_lookup("Overall accuracy reached 88.2%.", "en", "uk", None, None, 70, 5).unwrap();
        assert_eq!(m[0].score, 99, "different number: match but not 100");
        let m = s.tm_lookup("NDVI declined sharply after the drought.", "en", "uk", None, None, 70, 5).unwrap();
        assert!(m.is_empty() || m[0].score < 90, "{m:?}");
        let m = s.tm_lookup("NDVI declined after the 2021 drought!", "en", "uk", None, None, 70, 5).unwrap();
        assert!(m[0].score >= 85 && m[0].score < 100, "{m:?}");
    }

    #[test]
    fn glossary_merge_priorities() {
        let s = Store::open_memory().unwrap();
        let rs = s.category_path("дистанційне зондування").unwrap();
        let forest = s.category_path("дистанційне зондування/лісове господарство").unwrap();
        let g1 = s.create_glossary("ДЗЗ загальний", rs, "base", "en", "uk", "").unwrap();
        let g2 = s.create_glossary("Ліси", forest, "base", "en", "uk", "").unwrap();
        let g3 = s.create_glossary("temp: web", forest, "temp", "en", "uk", "web").unwrap();
        s.upsert_term(g1, "canopy", "полог", "verified", None, None, false, "t").unwrap();
        s.upsert_term(g2, "canopy", "намет деревостану", "verified", None, None, false, "t").unwrap();
        s.upsert_term(g3, "stand", "насадження", "unverified", Some("https://example.org/source"), None, false, "t").unwrap();
        s.upsert_term(g1, "stand", "деревостан", "verified", None, None, false, "t").unwrap();
        // same explicit order for depth test: put deeper (g2) and shallower (g1) at equal order is impossible,
        // so order g2, g1, g3 like the concept prototype.
        let (m, c) = s.merge(&[g2, g1, g3], &[]).unwrap();
        let get = |k: &str| m.iter().find(|t| t.src == k).unwrap().tgt.clone();
        assert_eq!(get("canopy"), "намет деревостану");
        assert_eq!(get("stand"), "деревостан");
        assert_eq!(c.len(), 2);
        assert_eq!(s.glossaries_in_branch(rs.unwrap()).unwrap().len(), 3);
        let (m2, _) = s.merge(&[g1], &[("canopy".into(), "крона".into())]).unwrap();
        assert_eq!(m2.iter().find(|t| t.src == "canopy").unwrap().tgt, "крона");
        assert!(s.export_tbx(g2).unwrap().contains("<term>намет деревостану</term>"));
    }

    #[test]
    fn audit_chain_is_append_only() {
        let s = Store::open_memory().unwrap();
        s.log_event("user:test", "segment", "abc", "status", &serde_json::json!({"from":"translated","to":"reviewed"})).unwrap();
        s.log_event("provider:deepl", "segment", "abd", "translate", &serde_json::json!({})).unwrap();
        assert_eq!(s.verify_chain().unwrap(), None);
        assert!(s.conn.execute("UPDATE event SET actor='x'", []).is_err());
        assert!(s.conn.execute("DELETE FROM event", []).is_err());
    }

    #[test]
    fn commits() {
        let s = Store::open_memory().unwrap();
        let mut d = Document::new("a.docx", tdcat_ir::DocKind::Docx, b"abc");
        let c1 = s.commit(&d, None, "parsed").unwrap();
        d.tgt_lang = "de".into();
        let c2 = s.commit(&d, Some(&c1), "lang").unwrap();
        assert_ne!(c1, c2);
        assert_eq!(s.load_commit(&c2[..10]).unwrap().tgt_lang, "de");
        assert_eq!(s.log(&d.sha256).unwrap().len(), 2);
        assert_eq!(s.latest_commit_by_name("a.docx").unwrap().as_deref(), Some(c2.as_str()));
    }
}
