//! The only module that talks to D1 (plan §3.10). Multi-row reads use `BETWEEN` on the integer
//! primary key or `id IN (SELECT value FROM json_each(?1))` with one JSON array parameter, and are
//! sent as one `batch` where a request needs several statements.

use serde::Deserialize;
use worker::wasm_bindgen::JsValue;
use worker::{D1Database, D1PreparedStatement};

use super::error::{ApiError, ApiResult};

/// A `verses` row joined with the `verse_alignments` row of the same id (both keyed by the row id).
#[derive(Deserialize, Debug, Clone)]
pub struct JoinedRow {
    pub id: f64,
    pub text: Option<String>,
    pub text_plain: Option<String>,
    pub words: Option<String>,
    /// verse_names.names of the verse (M13), None when the verse names nobody
    #[serde(default)]
    pub names: Option<String>,
}

impl JoinedRow {
    pub fn row_id(&self) -> i128 {
        self.id as i128
    }
}

/// Per chapter of one book in one translation: highest verse number.
#[derive(Deserialize, Debug, Clone)]
pub struct ChapterStat {
    pub ch: f64,
    pub last: f64,
}

fn num(x: i128) -> JsValue {
    JsValue::from_f64(x as f64)
}

pub fn stmt(db: &D1Database, sql: &str, args: &[JsValue]) -> ApiResult<D1PreparedStatement> {
    Ok(db.prepare(sql).bind(args)?)
}

/// `verses ⋈ verse_alignments` for row ids lo..=hi, in id order.
pub fn joined_range_stmt(db: &D1Database, lo: i128, hi: i128) -> ApiResult<D1PreparedStatement> {
    stmt(
        db,
        "SELECT v.id AS id, v.text AS text, v.text_plain AS text_plain, a.words AS words, n.names AS names \
         FROM verses v LEFT JOIN verse_alignments a ON a.id = v.id \
         LEFT JOIN verse_names n ON n.id = v.id % 100000000 \
         WHERE v.id BETWEEN ?1 AND ?2 ORDER BY v.id",
        &[num(lo), num(hi)],
    )
}

/// `verses ⋈ verse_alignments` for a list of row ids (any order, duplicates allowed).
pub fn joined_ids_stmt(db: &D1Database, ids: &[i128]) -> ApiResult<D1PreparedStatement> {
    let list = serde_json::to_string(&ids.iter().map(|&i| i as i64).collect::<Vec<_>>())?;
    stmt(
        db,
        "SELECT v.id AS id, v.text AS text, v.text_plain AS text_plain, a.words AS words, n.names AS names \
         FROM verses v LEFT JOIN verse_alignments a ON a.id = v.id \
         LEFT JOIN verse_names n ON n.id = v.id % 100000000 \
         WHERE v.id IN (SELECT value FROM json_each(?1))",
        &[JsValue::from_str(&list)],
    )
}

/// Highest verse per chapter of a book: one statement instead of Python's chapter_count +
/// chapter_verse_count per chapter. `base` = translation_ord·10⁸ + book_ord·10⁶.
pub fn chapter_stats_stmt(db: &D1Database, base: i128) -> ApiResult<D1PreparedStatement> {
    stmt(
        db,
        "SELECT (id % 1000000) / 1000 AS ch, MAX(id % 1000) AS last FROM verses \
         WHERE id BETWEEN ?1 AND ?2 GROUP BY ch ORDER BY ch",
        &[num(base + 1_000), num(base + 999_999)],
    )
}

/// Runs statements in one D1 round trip and returns each one's rows.
pub async fn batch(
    db: &D1Database,
    stmts: Vec<D1PreparedStatement>,
) -> ApiResult<Vec<worker::D1Result>> {
    let res = super::timing::io(db.batch(stmts)).await?;
    for r in &res {
        if let Some(e) = r.error() {
            return Err(ApiError::internal(e));
        }
        if let Ok(Some(m)) = r.meta() {
            super::timing::rows_read(m.rows_read.unwrap_or(0) as f64);
        }
    }
    Ok(res)
}

pub fn rows<T: for<'a> Deserialize<'a>>(r: &worker::D1Result) -> ApiResult<Vec<T>> {
    Ok(r.results::<T>()?)
}

/// `SELECT <cols> FROM <table> WHERE id IN (json_each(?1))` for a list of integer ids.
pub fn ids_stmt(
    db: &D1Database,
    cols: &str,
    table: &str,
    ids: &[i128],
) -> ApiResult<D1PreparedStatement> {
    let list = serde_json::to_string(&ids.iter().map(|&i| i as i64).collect::<Vec<_>>())?;
    stmt(
        db,
        &format!("SELECT {cols} FROM {table} WHERE id IN (SELECT value FROM json_each(?1))"),
        &[JsValue::from_str(&list)],
    )
}

#[derive(Deserialize, Debug, Clone)]
pub struct WordsRow {
    pub id: f64,
    pub words: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct TokensRow {
    pub id: f64,
    pub lang: Option<String>,
    pub tokens: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct TextRow {
    pub id: f64,
    pub text: Option<String>,
    pub text_plain: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct LexRow {
    pub id: f64,
    pub lemma: serde_json::Value,
    pub translit: serde_json::Value,
    pub gloss_en: Option<String>,
    pub gloss_hu: Option<String>,
}
