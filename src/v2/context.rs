//! `GET /v2/verses/{osis}/context?scope=window|pericope&translation=` (plan §3.6).

use serde::Serialize;
use worker::D1Database;

use super::error::{ApiError, ApiResult};
use super::headings::{pericope_for, title_for};
use super::ids::{ROW, base_vid, bindable, osis_of, row_id, trans_ord};
use super::pyfmt::py_int;
use super::query::Query;
use super::store::{self, JoinedRow};
use super::verse::{PassageVerse, Texts, passage_verse};

#[derive(Serialize)]
struct Range {
    start: String,
    end: String,
    count: usize,
}

#[derive(Serialize)]
struct ContextResponse<'a> {
    target_osis: &'a str,
    scope: String,
    translation: &'a str,
    title: Option<&'static str>,
    range: Option<Range>,
    verses: Vec<PassageVerse<'a>>,
}

/// `parts[0], int(parts[1]), int(parts[2])`; Python raises (500, no body) where this is None and
/// the Worker answers 400 (deviation 1). Extra parts are ignored, as in Python.
pub fn split_osis(osis: &str) -> ApiResult<(&str, i128, i128)> {
    let bad = || ApiError::bad_request(format!("Invalid OSIS: {osis}"));
    let parts: Vec<&str> = osis.split('.').collect();
    if parts.len() < 3 {
        return Err(bad());
    }
    Ok((
        parts[0],
        py_int(parts[1]).ok_or_else(bad)?,
        py_int(parts[2]).ok_or_else(bad)?,
    ))
}

/// Rows, the verse list to show, the pericope title and the pericope (start, end).
type Plan = (
    Vec<JoinedRow>,
    Vec<String>,
    Option<&'static str>,
    Option<(String, String)>,
);

pub async fn get(db: &D1Database, osis: &str, raw_query: &str, trans: &str) -> ApiResult<Vec<u8>> {
    let (b_osis, ch, target_v) = split_osis(osis)?;
    let scope = Query::parse(raw_query, false)
        .get("scope")
        .unwrap_or("window")
        .to_lowercase();
    let base = trans_ord(trans) * ROW;

    // window: the verse and one on each side; pericope: the whole section, across chapters.
    let (rows, osis_list, title, span): Plan = if scope == "pericope" {
        let (s, e, title) = pericope_for(osis, trans);
        let (lo, hi) = (base + base_vid(&s), base + base_vid(&e));
        let rows: Vec<JoinedRow> = match (bindable(lo), bindable(hi)) {
            (Some(_), Some(_)) => {
                let res = store::batch(db, vec![store::joined_range_stmt(db, lo, hi)?]).await?;
                store::rows(&res[0])?
            }
            _ => Vec::new(),
        };
        let list = rows.iter().map(|r| osis_of(r.row_id())).collect();
        (rows, list, title, Some((s, e)))
    } else {
        let list: Vec<String> = ((target_v - 1).max(1)..target_v + 2)
            .map(|v| format!("{b_osis}.{ch}.{v}"))
            .collect();
        let ids: Vec<i128> = list
            .iter()
            .filter_map(|o| row_id(trans, o))
            .filter(|&i| bindable(i).is_some())
            .collect();
        let rows = if ids.is_empty() {
            Vec::new()
        } else {
            let res = store::batch(db, vec![store::joined_ids_stmt(db, &ids)?]).await?;
            store::rows(&res[0])?
        };
        (rows, list, None, None)
    };

    let mut verses = Vec::new();
    for cur in &osis_list {
        let id = row_id(trans, cur);
        let row = id.and_then(|i| rows.iter().find(|r| r.row_id() == i));
        let texts = row.map(|r| Texts {
            text: r.text.as_deref(),
            text_plain: r.text_plain.as_deref(),
        });
        if let Some(mut e) = passage_verse(
            cur,
            trans,
            texts,
            row.and_then(|r| r.words.as_deref()),
            row.and_then(|r| r.names.as_deref()),
        )? {
            e.is_target = Some(cur == osis);
            verses.push(e);
        }
    }
    let range = span.map(|(start, end)| Range {
        start,
        end,
        count: verses.len(),
    });
    let title = title
        .filter(|t| !t.is_empty())
        .or_else(|| title_for(osis, trans));
    Ok(serde_json::to_vec(&ContextResponse {
        target_osis: osis,
        scope,
        translation: trans,
        title,
        range,
        verses,
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osis_parts() {
        assert_eq!(split_osis("John.3.16").unwrap(), ("John", 3, 16));
        assert_eq!(split_osis("John.03.016.9").unwrap(), ("John", 3, 16));
        assert_eq!(split_osis("John.3").unwrap_err().status, 400);
        assert_eq!(
            split_osis("John.x.1").unwrap_err().message,
            "Invalid OSIS: John.x.1"
        );
    }
}
