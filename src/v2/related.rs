//! `GET /v2/related?osis=a,b&exclude=c&translation=&limit=` (local_api.related_passages, M14):
//! cross-references of the given verses from the graph (OpenBible, ranked by summed votes), without
//! the verses already on screen. Neo4j for the links, D1 for the verse text (2 round trips).

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Value, json};
use worker::D1Database;
use worker::wasm_bindgen::JsValue;

use super::error::{ApiError, ApiResult};
use super::fold::is_decimal;
use super::graph::{self, GraphConfig};
use super::headings::title_for;
use super::ids::{ROW, base_vid, bindable, osis_of, row_id, trans_ord};
use super::pyfmt::{py_int, py_isdigit};
use super::query::Query;
use super::store::{self, JoinedRow};
use super::verse::{PassageVerse, Texts, passage_verse, range_label};

const RELATED_Q: &str = "
        UNWIND $sources AS o
        MATCH (:Verse {osis: o})-[x:XREF]->(t:Verse)
        WHERE NOT t.osis IN $exclude
        WITH t, sum(x.votes) AS votes, max(x.to_end) AS to_end, count(*) AS links
        ORDER BY votes DESC LIMIT $limit
        RETURN t.osis AS osis, votes, to_end, links";

/// `re.fullmatch(r"[1-3]?[A-Za-z]+\.\d+\.\d+", o)`
fn is_osis_id(o: &str) -> bool {
    let s: Vec<char> = o.chars().collect();
    let mut i = 0;
    if i < s.len() && matches!(s[i], '1' | '2' | '3') {
        i += 1;
    }
    let l = i;
    while i < s.len() && s[i].is_ascii_alphabetic() {
        i += 1;
    }
    if i == l {
        return false;
    }
    for _ in 0..2 {
        if i >= s.len() || s[i] != '.' {
            return false;
        }
        i += 1;
        let d = i;
        while i < s.len() && is_decimal(s[i]) {
            i += 1;
        }
        if i == d {
            return false;
        }
    }
    i == s.len()
}

fn split(q: &Query, key: &str) -> Vec<String> {
    q.get(key)
        .unwrap_or("")
        .split(',')
        .filter(|o| is_osis_id(o))
        .map(str::to_string)
        .collect()
}

#[derive(Serialize)]
struct Item<'a> {
    osis: Value,
    to_end: Value,
    #[serde(rename = "ref")]
    ref_: String,
    votes: Value,
    links: Value,
    section: Option<&'static str>,
    verses: Vec<PassageVerse<'a>>,
}

#[derive(serde::Deserialize)]
struct RangeRow {
    k: f64,
    id: f64,
}

pub async fn get(
    db: &D1Database,
    g: Option<&GraphConfig>,
    raw_query: &str,
    trans: &str,
) -> ApiResult<Vec<u8>> {
    let q = Query::parse(raw_query, false);
    let mut sources = split(&q, "osis");
    sources.truncate(40);
    if sources.is_empty() {
        return Err(ApiError::bad_request(
            "osis is required (comma-separated OSIS ids)",
        ));
    }
    let lim = q.get("limit").unwrap_or("5");
    let limit: i64 = if py_isdigit(lim) {
        py_int(lim).map_or(5, |v| v.min(20) as i64)
    } else {
        5
    };
    let mut exclude = split(&q, "exclude");
    exclude.truncate(200);
    let mut all_ex = sources.clone();
    all_ex.extend(exclude);
    let rows = graph::query(
        g,
        RELATED_Q,
        json!({ "sources": sources, "exclude": all_ex, "limit": limit }),
    )
    .await?;

    // (1) the verse lists of the rows that reach a range end: section_osis_list(osis, to_end)[:8]
    let base = trans_ord(trans) * ROW;
    let mut pairs: Vec<(usize, [i64; 2])> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let osis = r.get("osis").and_then(Value::as_str).unwrap_or("");
        if let Some(end) = r
            .get("to_end")
            .filter(|v| super::verse_words::truthy(v))
            .and_then(Value::as_str)
        {
            let (lo, hi) = (base + base_vid(osis), base + base_vid(end));
            if bindable(lo).is_some() && bindable(hi).is_some() {
                pairs.push((i, [lo as i64, hi as i64]));
            }
        }
    }
    let mut spans: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            vec![
                r.get("osis")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            ]
        })
        .collect();
    if !pairs.is_empty() {
        let list: Vec<[i64; 2]> = pairs.iter().map(|(_, p)| *p).collect();
        let res = store::batch(
            db,
            vec![store::stmt(
                db,
                "SELECT r.key AS k, v.id AS id FROM json_each(?1) r \
                 JOIN verses v ON v.id BETWEEN r.value ->> 0 AND r.value ->> 1 ORDER BY r.key, v.id",
                &[JsValue::from_str(&serde_json::to_string(&list)?)],
            )?],
        )
        .await?;
        let mut found: HashMap<usize, Vec<String>> = HashMap::new();
        for row in store::rows::<RangeRow>(&res[0])? {
            let i = pairs[row.k as usize].0;
            let v = found.entry(i).or_default();
            if v.len() < 8 {
                v.push(osis_of(row.id as i128));
            }
        }
        for (i, v) in found {
            if !v.is_empty() {
                spans[i] = v;
            }
        }
    }
    // (2) the verse rows of every span
    let ids: Vec<i128> = spans
        .iter()
        .flatten()
        .filter_map(|o| row_id(trans, o))
        .filter(|i| bindable(*i).is_some())
        .collect();
    let joined: Vec<JoinedRow> = if ids.is_empty() {
        Vec::new()
    } else {
        let r = store::batch(db, vec![store::joined_ids_stmt(db, &ids)?]).await?;
        store::rows(&r[0])?
    };
    let by_id: HashMap<i128, &JoinedRow> = joined.iter().map(|r| (r.row_id(), r)).collect();
    let mut items = Vec::new();
    for (r, span) in rows.iter().zip(&spans) {
        let mut verses = Vec::new();
        for o in span {
            let row = row_id(trans, o).and_then(|i| by_id.get(&i));
            let texts = row.map(|x| Texts {
                text: x.text.as_deref(),
                text_plain: x.text_plain.as_deref(),
            });
            if let Some(e) = passage_verse(
                o,
                trans,
                texts,
                row.and_then(|x| x.words.as_deref()),
                row.and_then(|x| x.names.as_deref()),
            )? {
                verses.push(e);
            }
        }
        if verses.is_empty() {
            continue;
        }
        let label =
            range_label(&verses[0].ref_, &verses[verses.len() - 1].ref_).unwrap_or_default();
        let osis = r.get("osis").cloned().unwrap_or(Value::Null);
        items.push(Item {
            section: osis.as_str().and_then(|o| title_for(o, trans)),
            osis,
            to_end: r.get("to_end").cloned().unwrap_or(Value::Null),
            ref_: label,
            votes: r.get("votes").cloned().unwrap_or(Value::Null),
            links: r.get("links").cloned().unwrap_or(Value::Null),
            verses,
        });
    }
    Ok(serde_json::to_vec(&json!({
        "source": "OpenBible.info cross references (CC BY 4.0)",
        "items": items,
    }))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osis_ids() {
        assert!(is_osis_id("Mark.12.30"));
        assert!(is_osis_id("1John.4.8"));
        assert!(!is_osis_id("4John.4.8"));
        assert!(!is_osis_id("Mark.12"));
        assert!(!is_osis_id("Mark.12.30.1"));
        assert!(!is_osis_id("Mark.12.x"));
        assert!(!is_osis_id(""));
    }
}
