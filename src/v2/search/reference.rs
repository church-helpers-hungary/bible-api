//! Route `reference`: `reference_passages(q, trans, cap=150)` (plan §3.9). Two D1 round trips:
//! (1) highest verse per requested chapter + which requested verses have text, (2) the shown verses.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use worker::D1Database;
use worker::wasm_bindgen::JsValue;

use super::{Hit, Passage};
use crate::v2::books;
use crate::v2::error::{ApiError, ApiResult};
use crate::v2::headings::title_for;
use crate::v2::ids::{ROW, bindable, trans_ord};
use crate::v2::reference::parse_reference;
use crate::v2::store::{self, JoinedRow};
use crate::v2::verse::{Texts, passage_verse, range_label, verse_row};

const CAP: usize = 150;

pub struct RefRows {
    book: &'static str,
    cbase: HashMap<i128, i128>,
    shown: Vec<(i128, Vec<i128>)>,
    rows: Vec<JoinedRow>,
}

#[derive(Deserialize)]
struct MaxRow {
    ch: f64,
    mx: Option<f64>,
}

#[derive(Deserialize)]
struct HasRow {
    id: f64,
    has: Option<f64>,
}

/// None when q is not a reference. Some(rows) may still produce no passage (then the route is
/// not `reference`, as Python's `out or None`).
pub async fn fetch(db: &D1Database, q: &str, trans: &str) -> ApiResult<Option<RefRows>> {
    let Some((book, ranges)) = parse_reference(q) else {
        return Ok(None);
    };
    let b = books::by_osis(book).ok_or_else(|| ApiError::internal(format!("book {book}")))?;
    let base = trans_ord(trans) * ROW + b.ord as i128 * 1_000_000;
    // chapters in first-seen order with their spans
    let mut per_ch: Vec<(i128, Vec<(i128, i128)>)> = Vec::new();
    for (ch, v1, v2) in ranges {
        match per_ch.iter_mut().find(|(c, _)| *c == ch) {
            Some((_, s)) => s.push((v1, v2)),
            None => per_ch.push((ch, vec![(v1, v2)])),
        }
    }
    // a chapter whose ids cannot exist (huge numbers) has no verses: Python finds none (or raises)
    let cbase: HashMap<i128, i128> = per_ch
        .iter()
        .map(|(c, _)| (*c, base + c * 1_000))
        .filter(|(_, cb)| bindable(cb + 999).is_some())
        .collect();
    let chs: Vec<i64> = per_ch
        .iter()
        .filter(|(c, _)| cbase.contains_key(c))
        .map(|(c, _)| *c as i64)
        .collect();
    let mut spans: Vec<[i64; 2]> = Vec::new();
    for (c, s) in &per_ch {
        let Some(cb) = cbase.get(c) else { continue };
        for &(v1, v2) in s {
            let (lo, hi) = (v1, v2.min(999));
            if lo <= hi {
                spans.push([(cb + lo) as i64, (cb + hi) as i64]);
            }
        }
    }
    let res = store::batch(
        db,
        vec![
            store::stmt(
                db,
                "SELECT c.value AS ch, (SELECT MAX(id) FROM verses \
                   WHERE id BETWEEN ?2 + c.value * 1000 + 1 AND ?2 + c.value * 1000 + 999) AS mx \
                 FROM json_each(?1) c",
                &[JsValue::from_str(&serde_json::to_string(&chs)?), JsValue::from_f64(base as f64)],
            )?,
            store::stmt(
                db,
                "SELECT v.id AS id, (v.text IS NOT NULL AND v.text != '') AS has \
                 FROM json_each(?1) r JOIN verses v ON v.id BETWEEN r.value ->> 0 AND r.value ->> 1",
                &[JsValue::from_str(&serde_json::to_string(&spans)?)],
            )?,
        ],
    )
    .await?;
    let maxes: Vec<MaxRow> = store::rows(&res[0])?;
    let last: HashMap<i128, i128> = maxes
        .iter()
        .filter_map(|m| {
            let ch = m.ch as i128;
            m.mx.map(|mx| (ch, mx as i128 - cbase[&ch]))
        })
        .collect();
    let has: HashSet<i128> = store::rows::<HasRow>(&res[1])?
        .into_iter()
        .filter(|r| r.has.is_some_and(|h| h != 0.0))
        .map(|r| r.id as i128)
        .collect();

    // Python's loop: clamp to the chapter's last verse, dedupe + sort, cap at 150 shown in total
    let mut shown_total = 0usize;
    let mut shown: Vec<(i128, Vec<i128>)> = Vec::new();
    for (ch, s) in &per_ch {
        let l = last.get(ch).copied().unwrap_or(0);
        if l == 0 {
            continue;
        }
        let mut wanted: Vec<i128> = s
            .iter()
            .flat_map(|&(v1, v2)| v1..=v2.min(l))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        wanted.sort();
        if wanted.is_empty() {
            continue;
        }
        wanted.truncate(CAP.saturating_sub(shown_total));
        if wanted.is_empty() {
            break;
        }
        let cb = cbase[ch];
        let verses: Vec<i128> = wanted
            .into_iter()
            .filter(|v| has.contains(&(cb + v)))
            .collect();
        shown_total += verses.len();
        if !verses.is_empty() {
            shown.push((*ch, verses));
        }
    }
    let ids: Vec<i128> = shown
        .iter()
        .flat_map(|(c, vs)| vs.iter().map(|v| cbase[c] + v))
        .collect();
    let rows = if ids.is_empty() {
        Vec::new()
    } else {
        let r = store::batch(db, vec![store::joined_ids_stmt(db, &ids)?]).await?;
        store::rows(&r[0])?
    };
    Ok(Some(RefRows {
        book,
        cbase,
        shown,
        rows,
    }))
}

pub fn assemble<'a>(
    r: &'a RefRows,
    trans: &'static str,
) -> ApiResult<(Vec<Passage<'a>>, Vec<Hit>)> {
    let by_id: HashMap<i128, &JoinedRow> = r.rows.iter().map(|x| (x.row_id(), x)).collect();
    let mut passages: Vec<Passage> = Vec::new();
    for (ch, vs) in &r.shown {
        let cb = r.cbase[ch];
        let mut verses = Vec::new();
        let mut prev: Option<i128> = None;
        for &v in vs {
            let osis = format!("{}.{ch}.{v}", r.book);
            let row = by_id.get(&(cb + v));
            let texts = row.map(|x| Texts {
                text: x.text.as_deref(),
                text_plain: x.text_plain.as_deref(),
            });
            if let Some(mut e) = passage_verse(
                &osis,
                trans,
                texts,
                row.and_then(|x| x.words.as_deref()),
                row.and_then(|x| x.names.as_deref()),
            )? {
                e.is_hit = Some(false);
                e.gap_before = Some(prev.is_some_and(|p| v != p + 1));
                verses.push(e);
                prev = Some(v);
            }
        }
        if verses.is_empty() {
            continue;
        }
        let label = range_label(&verses[0].ref_, &verses[verses.len() - 1].ref_)
            .ok_or_else(|| ApiError::internal("range label"))?;
        passages.push(Passage {
            rank: passages.len() + 1,
            view: if verses.len() == 1 { "verse" } else { "window" },
            title: title_for(&verses[0].osis, trans),
            ref_: label,
            translation: trans,
            anchor_osis: verses[0].osis.clone(),
            total_verses: verses.len(),
            truncated: false,
            score: 1.0,
            vector_cosine: None,
            best_level: None,
            ranks: None,
            hit_count: verses.len(),
            verses,
            match_: Some("reference"),
        });
    }
    let hits = passages
        .first()
        .map(|p| {
            p.verses
                .iter()
                .take(10)
                .enumerate()
                .map(|(i, v)| Hit {
                    verse: verse_row(
                        &v.osis,
                        trans,
                        Some(Texts {
                            text: Some(v.text),
                            text_plain: Some(v.text_plain),
                        }),
                    ),
                    rank: i + 1,
                    score: 1.0,
                    vector_cosine: None,
                    pericope_title: None,
                    rrf_breakdown: None,
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((passages, hits))
}
