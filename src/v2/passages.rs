//! `build_passages()` (plan §3.11): compute -> fetch section ids -> compute -> fetch text ->
//! assemble, with Python's results. Pure planning and assembly; `fetch` is the only D1 part.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::{Map, Value};
use worker::D1Database;
use worker::wasm_bindgen::JsValue;

use super::error::{ApiError, ApiResult};
use super::headings::pericope_for;
use super::ids::{ROW, base_vid, bindable, osis_of, row_id, trans_ord};
use super::pyfmt::{py_int, round_py};
use super::search::rrf::{Detail, Fused};
use super::search::{Hit, Passage};
use super::store::{self, JoinedRow};
use super::verse::{Texts, passage_verse, range_label, ref_of, verse_row};

pub const LONG_SECTION: usize = 24;
pub const LIMIT: usize = 10;

/// A section of the fused list: a heading's range, or a single verse without heading.
pub struct Section {
    pub start: String,
    pub end: String,
    pub title: Option<&'static str>,
    pub members: Vec<(String, f64)>,
}

/// Groups the sorted verses by `pericope_for`, sections in order of their best verse.
pub fn sections(sorted: &[(String, f64)], trans: &str) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    let mut at: HashMap<(String, String), usize> = HashMap::new();
    for (osis, score) in sorted {
        let (s, e, title) = pericope_for(osis, trans);
        // Python `if title`: an empty heading title counts as no heading
        let key = if title.is_some_and(|t| !t.is_empty()) {
            (s, e)
        } else {
            (osis.clone(), osis.clone())
        };
        let i = *at.entry(key.clone()).or_insert_with(|| {
            out.push(Section {
                start: key.0.clone(),
                end: key.1.clone(),
                title,
                members: Vec::new(),
            });
            out.len() - 1
        });
        out[i].members.push((osis.clone(), *score));
    }
    out
}

/// One candidate passage before its verse text is known.
pub struct Plan {
    pub sec: usize,
    pub view: &'static str,
    pub best_osis: String,
    pub best_score: f64,
    pub best_level: &'static str,
    pub hits: HashSet<String>,
    /// Verse ids of the view (None for a pericope until the section list is fetched).
    pub ids: Option<Vec<String>>,
}

pub fn plan(i: usize, sec: &Section, details: &HashMap<String, Detail>) -> ApiResult<Plan> {
    let missing = |o: &str| ApiError::internal(format!("fusion detail for {o}"));
    let (mut best_osis, best_score) = sec.members[0].clone();
    let det = details.get(&best_osis).ok_or_else(|| missing(&best_osis))?;
    let by_verse: Vec<&String> = sec
        .members
        .iter()
        .map(|(o, _)| o)
        .filter(|o| {
            details
                .get(*o)
                .is_some_and(|d| d.has("verse") || d.has("keyword") || d.named)
        }) // or part of a short named passage
        .collect();
    let by_window: Vec<&String> = sec
        .members
        .iter()
        .map(|(o, _)| o)
        .filter(|o| details.get(*o).is_some_and(|d| d.has("window")))
        .collect();
    let best_level = det.best_level();
    let (mut view, hits): (&'static str, HashSet<String>) = if by_verse.len() >= 2 {
        ("pericope", by_verse.iter().map(|s| s.to_string()).collect())
    } else if by_verse.len() == 1 {
        best_osis = by_verse[0].clone();
        (best_level, [by_verse[0].clone()].into_iter().collect())
    } else if !by_window.is_empty() {
        let mut nums: Vec<i128> = by_window.iter().map(|o| base_vid(o)).collect();
        nums.sort();
        if nums[nums.len() - 1] - nums[0] > 2 {
            (
                "pericope",
                by_window.iter().map(|s| s.to_string()).collect(),
            )
        } else {
            ("window", [best_osis.clone()].into_iter().collect())
        }
    } else {
        ("pericope", HashSet::new())
    };
    if view == "pericope" && sec.title.is_none_or(str::is_empty) {
        view = "window";
    }
    let ids = match view {
        "verse" => Some(vec![best_osis.clone()]),
        "window" => {
            let p: Vec<&str> = best_osis.split('.').collect();
            let (b, c, v) = match p.as_slice() {
                [b, c, v] => (*b, *c, py_int(v).ok_or_else(|| missing(&best_osis))?),
                _ => return Err(ApiError::internal(format!("verse id {best_osis}"))),
            };
            Some(
                ((v - 1).max(1)..v + 2)
                    .map(|n| format!("{b}.{c}.{n}"))
                    .collect(),
            )
        }
        _ => None,
    };
    Ok(Plan {
        sec: i,
        view,
        best_osis,
        best_score,
        best_level,
        hits,
        ids,
    })
}

/// Indices of `ids` shown, and whether the passage is truncated (pericopes over LONG_SECTION).
pub fn keep(view: &str, ids: &[String], hits: &HashSet<String>) -> (Vec<usize>, bool) {
    let total = ids.len();
    if !(view == "pericope" && total > LONG_SECTION) {
        return ((0..total).collect(), false);
    }
    let mut keep: HashSet<usize> = HashSet::new();
    let mut marks: Vec<usize> = ids
        .iter()
        .enumerate()
        .filter(|(_, o)| hits.contains(*o))
        .map(|(i, _)| i)
        .collect();
    if marks.is_empty() {
        marks.push(0);
    }
    for i in marks {
        keep.extend(i.saturating_sub(2)..(i + 3).min(total));
    }
    if !ids.iter().any(|o| hits.contains(o)) {
        keep.extend(0..total.min(8));
    }
    let mut k: Vec<usize> = keep.into_iter().collect();
    k.sort();
    (k, true)
}

#[derive(Deserialize)]
struct SectionRow {
    k: f64,
    id: f64,
}

/// Plans, their (fetched) verse ids and the rows of every shown verse and of the top-10 hits.
pub struct Fetched {
    pub plans: Vec<Plan>,
    pub rows: Vec<JoinedRow>,
}

/// Plans candidates, fetches section lists and verse rows, keeps the first LIMIT candidates that
/// have a verse with text (Python's emit order); fetches more sections in the rare case that
/// skipped candidates leave fewer than LIMIT.
pub async fn fetch(
    db: &D1Database,
    fused: &Fused,
    secs: &[Section],
    trans: &str,
) -> ApiResult<Fetched> {
    let base = trans_ord(trans) * ROW;
    let mut rows: Vec<JoinedRow> = Vec::new();
    let mut have: HashSet<i128> = HashSet::new();
    let mut emitted: Vec<Plan> = Vec::new();
    let mut next = 0;
    let mut first = true;
    while emitted.len() < LIMIT && next < secs.len() {
        let take = (LIMIT - emitted.len() + 4).min(secs.len() - next);
        let mut plans: Vec<Plan> = (next..next + take)
            .map(|i| plan(i, &secs[i], &fused.details))
            .collect::<ApiResult<_>>()?;
        next += take;
        // (1) section verse lists of the pericope candidates: one statement
        let ranges: Vec<(usize, [i64; 2])> = plans
            .iter()
            .enumerate()
            .filter(|(_, p)| p.ids.is_none())
            .filter_map(|(j, p)| {
                let s = &secs[p.sec];
                let (lo, hi) = (base + base_vid(&s.start), base + base_vid(&s.end));
                (bindable(lo).is_some() && bindable(hi).is_some())
                    .then_some((j, [lo as i64, hi as i64]))
            })
            .collect();
        for p in plans.iter_mut().filter(|p| p.ids.is_none()) {
            p.ids = Some(Vec::new());
        }
        if !ranges.is_empty() {
            let list: Vec<[i64; 2]> = ranges.iter().map(|(_, r)| *r).collect();
            let r = store::batch(
                db,
                vec![store::stmt(
                    db,
                    "SELECT r.key AS k, v.id AS id FROM json_each(?1) r \
                     JOIN verses v ON v.id BETWEEN r.value ->> 0 AND r.value ->> 1 ORDER BY r.key, v.id",
                    &[JsValue::from_str(&serde_json::to_string(&list)?)],
                )?],
            )
            .await?;
            for row in store::rows::<SectionRow>(&r[0])? {
                let j = ranges[row.k as usize].0;
                if let Some(ids) = plans[j].ids.as_mut() {
                    ids.push(osis_of(row.id as i128));
                }
            }
        }
        // (2) rows of every shown verse (+ the top-10 hits in the first round): one statement
        let mut want: Vec<i128> = Vec::new();
        for p in &plans {
            let ids = p.ids.as_deref().unwrap_or(&[]);
            let (k, _) = keep(p.view, ids, &p.hits);
            want.extend(k.iter().filter_map(|&i| row_id(trans, &ids[i])));
        }
        if first {
            want.extend(
                fused
                    .sorted
                    .iter()
                    .take(10)
                    .filter_map(|(o, _)| row_id(trans, o)),
            );
            first = false;
        }
        want.retain(|i| bindable(*i).is_some() && have.insert(*i));
        if !want.is_empty() {
            let r = store::batch(db, vec![store::joined_ids_stmt(db, &want)?]).await?;
            rows.extend(store::rows::<JoinedRow>(&r[0])?);
        }
        let with_text: HashSet<i128> = rows
            .iter()
            .filter(|r| r.text.as_deref().is_some_and(|t| !t.is_empty()))
            .map(JoinedRow::row_id)
            .collect();
        for p in plans {
            if emitted.len() >= LIMIT {
                break;
            }
            let ids = p.ids.as_deref().unwrap_or(&[]);
            let (k, _) = keep(p.view, ids, &p.hits);
            if k.iter()
                .any(|&i| row_id(trans, &ids[i]).is_some_and(|r| with_text.contains(&r)))
            {
                emitted.push(p);
            }
        }
    }
    Ok(Fetched {
        plans: emitted,
        rows,
    })
}

fn ranks_map(d: &Detail) -> Map<String, Value> {
    d.ranks
        .iter()
        .map(|(l, r)| (l.to_string(), Value::from(*r)))
        .collect()
}

/// Passages and the top-10 hits from the fetched rows.
pub fn assemble<'a>(
    f: &'a Fetched,
    fused: &Fused,
    secs: &[Section],
    trans: &'static str,
) -> ApiResult<(Vec<Passage<'a>>, Vec<Hit>)> {
    let by_id: HashMap<i128, &JoinedRow> = f.rows.iter().map(|r| (r.row_id(), r)).collect();
    // (texts, alignment words, verse names) of a verse's row
    type RowParts<'a> = (Option<Texts<'a>>, Option<&'a str>, Option<&'a str>);
    let texts = |o: &str| -> RowParts<'a> {
        match row_id(trans, o).and_then(|i| by_id.get(&i)) {
            Some(r) => (
                Some(Texts {
                    text: r.text.as_deref(),
                    text_plain: r.text_plain.as_deref(),
                }),
                r.words.as_deref(),
                r.names.as_deref(),
            ),
            None => (None, None, None),
        }
    };
    let mut passages = Vec::with_capacity(f.plans.len());
    for p in &f.plans {
        let ids = p.ids.as_deref().unwrap_or(&[]);
        let (k, truncated) = keep(p.view, ids, &p.hits);
        let mut verses = Vec::new();
        let mut prev: Option<usize> = None;
        for &i in &k {
            let (t, w, n) = texts(&ids[i]);
            if let Some(mut e) = passage_verse(&ids[i], trans, t, w, n)? {
                e.is_hit = Some(p.hits.contains(&ids[i]));
                e.gap_before = Some(prev.is_some_and(|q| i != q + 1));
                verses.push(e);
                prev = Some(i);
            }
        }
        if verses.is_empty() {
            continue; // cannot happen: fetch() only keeps candidates with a verse
        }
        let label = if truncated {
            range_label(&ref_of(&ids[0], trans), &ref_of(&ids[ids.len() - 1], trans))
        } else {
            range_label(&verses[0].ref_, &verses[verses.len() - 1].ref_)
        }
        .ok_or_else(|| ApiError::internal("range label"))?;
        let det = &fused.details[&secs[p.sec].members[0].0];
        let id_set: HashSet<&String> = ids.iter().collect();
        passages.push(Passage {
            rank: passages.len() + 1,
            view: p.view,
            title: secs[p.sec].title,
            ref_: label,
            translation: trans,
            anchor_osis: p.best_osis.clone(),
            total_verses: ids.len(),
            truncated,
            score: round_py(p.best_score, 4),
            vector_cosine: Some(round_py(det.cos, 3)),
            best_level: Some(p.best_level),
            ranks: Some(ranks_map(det)),
            hit_count: p.hits.iter().filter(|h| id_set.contains(h)).count(),
            verses,
            match_: None,
        });
    }
    let mut hits = Vec::new();
    for (i, (osis, score)) in fused.sorted.iter().take(10).enumerate() {
        let (t, _, _) = texts(osis);
        let v_row = verse_row(osis, trans, t);
        let d = &fused.details[osis];
        let title = d
            .heading
            .clone()
            .filter(|h| !h.is_empty())
            .or_else(|| v_row.pericope_title.map(str::to_string));
        hits.push(Hit {
            verse: v_row,
            rank: i + 1,
            score: round_py(*score, 4),
            vector_cosine: Some(round_py(d.cos, 3)),
            pericope_title: Some(title),
            rrf_breakdown: Some(serde_json::json!({
                "verse_score": round_py(d.score("verse").unwrap_or(0.0), 4),
                "window_score": round_py(d.score("window").unwrap_or(0.0), 4),
                "pericope_score": round_py(d.score("pericope").unwrap_or(0.0), 4),
                "title_score": round_py(d.score("title").unwrap_or(0.0), 4),
                "verse_rank": d.rank("verse"),
                "window_rank": d.rank("window"),
                "pericope_rank": d.rank("pericope"),
            })),
        });
    }
    Ok((passages, hits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_rules() {
        let ids: Vec<String> = (1..=30).map(|v| format!("Ps.119.{v}")).collect();
        let hits: HashSet<String> = ["Ps.119.10".to_string()].into_iter().collect();
        assert_eq!(keep("pericope", &ids, &hits), ((7..12).collect(), true));
        let none = HashSet::new();
        assert_eq!(keep("pericope", &ids, &none), ((0..8).collect(), true));
        assert_eq!(keep("window", &ids[..3], &none), ((0..3).collect(), false));
    }
}
