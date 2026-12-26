//! `GET /v2/translations`, `/v2/books`, `/v2/eval/questions` (plan §3.2).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use worker::D1Database;

use super::books;
use super::error::ApiResult;
use super::pyfmt::py_strip;
use super::validate::Allowlist;

#[derive(Deserialize)]
struct TranslationRow {
    id: String,
    ord: Value,
    lang: Value,
    name: Value,
    license: Value,
    has_words: Option<f64>,
}

#[derive(Serialize)]
pub struct Translation {
    id: String,
    ord: Value,
    lang: Value,
    name: Value,
    license: Value,
    has_words: bool,
}

pub async fn translations(db: &D1Database, allow: &Allowlist) -> ApiResult<Vec<Translation>> {
    let stmt =
        db.prepare("SELECT id, ord, lang, name, license, has_words FROM translations ORDER BY ord");
    let q = stmt.all();
    let rows: Vec<TranslationRow> = super::timing::io(q).await?.results()?;
    Ok(rows
        .into_iter()
        .filter(|r| allow.contains(&r.id))
        .map(|r| Translation {
            id: r.id,
            ord: r.ord,
            lang: r.lang,
            name: r.name,
            license: r.license,
            has_words: r.has_words.is_some_and(|x| x != 0.0),
        })
        .collect())
}

pub fn books() -> Vec<&'static books::Book> {
    books::list().collect()
}

#[derive(Deserialize)]
pub struct EvalRow {
    pub id: Value,
    pub lang: Value,
    pub tag: Value,
    pub question: Value,
    pub category: Value,
    pub expected: Option<String>,
    pub primary_verses: Option<String>,
    pub status: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct EvalQuestion {
    id: Value,
    lang: Value,
    scope: Value,
    query: Value,
    category: Value,
    expected_verses: Vec<String>,
    primary_verses: Vec<String>,
    related_verses: Vec<String>,
    status: String,
    note: &'static str,
}

fn split_trimmed(s: &str) -> Vec<String> {
    s.split(';')
        .map(py_strip)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn eval_question(r: EvalRow) -> EvalQuestion {
    let expected = r.expected.as_deref().unwrap_or("");
    let primary = r.primary_verses.as_deref().unwrap_or("");
    // Python quirk kept: membership is tested against the *untrimmed* primary items.
    let primary_raw: Vec<&str> = primary.split(';').collect();
    let related = split_trimmed(expected)
        .into_iter()
        .filter(|v| !primary_raw.contains(&v.as_str()))
        .collect();
    EvalQuestion {
        id: r.id,
        lang: r.lang,
        scope: r.tag,
        query: r.question,
        category: r.category,
        expected_verses: split_trimmed(expected),
        primary_verses: split_trimmed(primary),
        related_verses: related,
        status: match r.status {
            Some(s) if !s.is_empty() => s,
            _ => "pending".to_string(),
        },
        note: "",
    }
}

pub async fn eval_questions(db: &D1Database) -> ApiResult<Vec<EvalQuestion>> {
    // Python has no ORDER BY and gets the WITHOUT ROWID primary-key order; D1 is asked explicitly.
    let stmt = db.prepare(
        "SELECT id, lang, tag, question, category, expected, primary_verses, status \
         FROM eval_questions ORDER BY id",
    );
    let q = stmt.all();
    let rows: Vec<EvalRow> = super::timing::io(q).await?.results()?;
    Ok(rows.into_iter().map(eval_question).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn eval_mapping_keeps_python_quirks() {
        let r = EvalRow {
            id: json!("q1"),
            lang: json!("hu"),
            tag: json!("nt"),
            question: json!("Mi a szeretet?"),
            category: Value::Null,
            expected: Some("John.3.16; 1John.4.8;Rom.5.8; ;".into()),
            primary_verses: Some("John.3.16; 1John.4.8".into()),
            status: Some(String::new()),
        };
        let q = eval_question(r);
        assert_eq!(q.expected_verses, vec!["John.3.16", "1John.4.8", "Rom.5.8"]);
        assert_eq!(q.primary_verses, vec!["John.3.16", "1John.4.8"]);
        // "1John.4.8" is not in ["John.3.16", " 1John.4.8"] -> counted as related (quirk)
        assert_eq!(q.related_verses, vec!["1John.4.8", "Rom.5.8"]);
        assert_eq!(q.status, "pending");
    }
}
