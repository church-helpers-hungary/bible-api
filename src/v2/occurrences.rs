//! `GET /v2/words/{strong}/occurrences?from=&translation=` and `strong_occurrences()` (plan §3.5).
//!
//! D1: (1) strong_index.hits, (2) verse_terms of every candidate verse + tokens of the `from`
//! verse, (3) tokens and verse texts of the kept rows. Three sequential round trips.

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde::de::{Deserializer, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use worker::D1Database;

use super::books;
use super::error::{ApiError, ApiResult};
use super::ids::{ROW, osis_of, row_id, strong_id, trans_ord};
use super::pyfmt::{py_int, round_py};
use super::query::Query;
use super::store::{self, JoinedRow, TokensRow};
use super::verse::{Texts, verse_row};
use super::verse_words::{Key, key};

/// A `terms` JSON object as ordered (key, weight) pairs, keys borrowed from the row string.
#[derive(Debug, Default)]
pub struct Terms<'a>(pub Vec<(&'a str, f64)>);

impl<'de: 'a, 'a> Deserialize<'de> for Terms<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<'a>(std::marker::PhantomData<&'a ()>);
        impl<'de: 'a, 'a> Visitor<'de> for V<'a> {
            type Value = Terms<'a>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object of numbers")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut m: M) -> Result<Terms<'a>, M::Error> {
                let mut v = Vec::with_capacity(m.size_hint().unwrap_or(16));
                while let Some((k, w)) = m.next_entry::<&'de str, f64>()? {
                    v.push((k, w));
                }
                Ok(Terms(v))
            }
        }
        d.deserialize_map(V(Default::default()))
    }
}

impl<'a> Terms<'a> {
    pub fn parse(js: Option<&'a str>) -> ApiResult<Terms<'a>> {
        match js {
            Some(s) if !s.is_empty() => serde_json::from_str(s)
                .map_err(|e| ApiError::internal(format!("verse_terms.terms: {e}"))),
            _ => Ok(Terms::default()),
        }
    }
    /// `dict.get(k, 0.0)`: the last duplicate wins, as when Python builds the dict.
    fn get(&self, k: &str) -> f64 {
        self.0
            .iter()
            .rev()
            .find(|(x, _)| *x == k)
            .map_or(0.0, |(_, w)| *w)
    }
    /// Python `dict(...)` keeps the first position and the last value of a duplicated key.
    fn dedup(self) -> Terms<'a> {
        let mut pos: HashMap<&str, usize> = HashMap::new();
        let mut out: Vec<(&str, f64)> = Vec::with_capacity(self.0.len());
        for (k, w) in self.0 {
            match pos.get(k) {
                Some(&i) => out[i].1 = w,
                None => {
                    pos.insert(k, out.len());
                    out.push((k, w));
                }
            }
        }
        Terms(out)
    }
    /// `sum(w * w for w in t.values()) ** 0.5`, summed in key order.
    fn norm(&self) -> f64 {
        let mut s = 0.0;
        for (_, w) in &self.0 {
            s += w * w;
        }
        s.powf(0.5)
    }
}

/// One concordance row before the verse text is attached.
#[derive(Debug, Clone, PartialEq)]
pub struct Occ {
    pub osis: String,
    pub vid: i128,
    pub positions: Vec<i64>,
    pub sim: f64,
}

/// `vid()` of strong_occurrences: KeyError / ValueError in Python -> None here.
pub fn verse_vid(osis: &str) -> Option<i128> {
    let mut it = osis.split('.');
    let (b, c, v) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() {
        return None;
    }
    Some(books::by_osis(b)?.ord as i128 * 1_000_000 + py_int(c)? * 1_000 + py_int(v)?)
}

/// Scoring and ordering of strong_occurrences (pure): `terms_of(vid)` gives each verse's terms.
pub fn rank<'a>(
    strong: &str,
    grouped: Vec<(String, Vec<i64>)>,
    from: Option<&str>,
    src_terms: &Terms,
    terms_of: impl Fn(i128) -> Option<&'a Terms<'a>>,
    limit: usize,
) -> ApiResult<Vec<Occ>> {
    let src_norm = src_terms.norm();
    let empty = Terms::default();
    let mut out = Vec::with_capacity(grouped.len());
    for (osis, positions) in grouped {
        if Some(osis.as_str()) == from {
            continue;
        }
        let vid =
            verse_vid(&osis).ok_or_else(|| ApiError::internal(format!("hit verse {osis}")))?;
        let t = terms_of(vid).unwrap_or(&empty);
        let sim = if src_norm != 0.0 {
            let norm = t.norm();
            if norm != 0.0 {
                let mut dot = 0.0;
                for (k, w) in &src_terms.0 {
                    dot += w * t.get(k);
                }
                dot / (src_norm * norm)
            } else {
                0.0
            }
        } else {
            t.get(strong)
        };
        out.push(Occ {
            osis,
            vid,
            positions,
            sim,
        });
    }
    // sort(key=(-sim, vid)), stable
    out.sort_by(|a, b| {
        b.sim
            .partial_cmp(&a.sim)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.vid.cmp(&b.vid))
    });
    out.truncate(limit);
    Ok(out)
}

/// `{toks[p] for p in positions if p in toks}` with toks = {t[0]: t[2]}.
fn forms(tokens: Option<&str>, positions: &[i64]) -> ApiResult<HashSet<Key>> {
    let Some(js) = tokens else {
        return Ok(HashSet::new());
    };
    let toks: Vec<Vec<Value>> = serde_json::from_str(js)
        .map_err(|e| ApiError::internal(format!("verse_tokens.tokens: {e}")))?;
    let mut by_pos: HashMap<Key, &Value> = HashMap::new();
    for t in &toks {
        if let Some(p) = t.first() {
            by_pos.insert(key(p), t.get(2).unwrap_or(&Value::Null));
        }
    }
    Ok(positions
        .iter()
        .filter_map(|p| by_pos.get(&key(&Value::from(*p))).map(|v| key(v)))
        .collect())
}

/// Result row of strong_occurrences, with the verse row (⋈ alignment) in the requested translation.
pub struct Found {
    pub osis: String,
    pub vid: i128,
    pub similarity: f64,
    pub identical_form: bool,
    pub row: Option<JoinedRow>,
}

/// Option B (plan §3.5, CPU gate 1). D1 scores every candidate verse and returns only the best
/// `n`; the Worker never parses the ~7,000 terms rows of the common words. Needs the additive
/// columns `strong_index.verse_ids` and `verse_terms.norm` (bible-research/v2db/build_option_b.py).
/// The SQL score orders like Python's similarity: with `from`, dot / norm (the constant src norm
/// left out; the dot product is inline json_extract on bound keys, no json_each over terms);
/// without, the stored weight of the word. Exact values and tie order come from `rank()`.
fn candidates_stmt(
    db: &D1Database,
    sid: i128,
    strong: &str,
    skip_vid: i128,
    src: &Terms,
    n: usize,
) -> ApiResult<worker::D1PreparedStatement> {
    use worker::wasm_bindgen::JsValue;
    let mut args = vec![
        JsValue::from_f64(sid as f64),
        JsValue::from_f64(skip_vid as f64),
        JsValue::from_f64(n as f64),
    ];
    let score = if src.0.is_empty() {
        args.push(JsValue::from_str(&format!("$.\"{strong}\"")));
        "COALESCE(json_extract(t.terms, ?4), 0)".to_string()
    } else {
        let mut dot = Vec::with_capacity(src.0.len());
        for (k, w) in &src.0 {
            args.push(JsValue::from_str(&format!("$.\"{k}\"")));
            args.push(JsValue::from_f64(*w));
            dot.push(format!(
                "COALESCE(json_extract(t.terms, ?{}), 0) * ?{}",
                args.len() - 1,
                args.len()
            ));
        }
        format!(
            "CASE WHEN t.norm > 0 THEN ({}) / t.norm ELSE 0 END",
            dot.join(" + ")
        )
    };
    if args.len() > 100 {
        return Err(ApiError::internal(format!(
            "too many source terms ({})",
            src.0.len()
        )));
    }
    store::stmt(
        db,
        &format!(
            "SELECT j.value AS vid, t.terms AS terms, {score} AS score \
             FROM json_each((SELECT verse_ids FROM strong_index WHERE id = ?1)) j \
             LEFT JOIN verse_terms t ON t.id = j.value \
             WHERE j.value != ?2 ORDER BY score DESC, j.value ASC LIMIT ?3"
        ),
        &args,
    )
}

/// Token positions of `strong` in a verse (= its `hits` positions; checked on all 377,978
/// (Strong's, verse) pairs of the data).
fn positions_of(tokens: Option<&str>, strong: &str) -> ApiResult<Vec<i64>> {
    let Some(js) = tokens else {
        return Ok(Vec::new());
    };
    let toks: Vec<Vec<Value>> = serde_json::from_str(js)
        .map_err(|e| ApiError::internal(format!("verse_tokens.tokens: {e}")))?;
    Ok(toks
        .iter()
        .filter(|t| t.get(4).and_then(Value::as_str) == Some(strong))
        .filter_map(|t| t.first().and_then(Value::as_i64))
        .collect())
}

#[derive(Deserialize)]
struct Candidate {
    vid: f64,
    terms: Option<String>,
}

#[derive(Deserialize)]
struct TermsRow {
    terms: Option<String>,
}

/// `strong_occurrences(strong, from_osis, limit)` over D1: (1) the `from` verse's terms and
/// tokens (only with a usable `from`), (2) the scored candidates, (3) the kept verses in `trans`
/// (+ their tokens for identical_form). Values and order are Python's: the candidates are
/// re-scored exactly in Rust.
pub async fn strong_occurrences(
    db: &D1Database,
    strong: &str,
    from: Option<&str>,
    limit: usize,
    trans: &str,
) -> ApiResult<Vec<Found>> {
    let Some(sid) = strong_id(strong) else {
        return Ok(Vec::new());
    };
    let sid = sid as i128;
    // `from` is used when its book is known and it has exactly two dots (Python's check); a
    // non-numeric chapter / verse makes Python raise, here it is a 400 (deviation 1).
    let from_vid = match from {
        Some(f)
            if !f.is_empty()
                && books::by_osis(f.split('.').next().unwrap_or("")).is_some()
                && f.matches('.').count() == 2 =>
        {
            Some(verse_vid(f).ok_or_else(|| ApiError::bad_request(format!("Invalid OSIS: {f}")))?)
        }
        _ => None,
    };
    // Python skips the hit whose osis string equals `from`; hits are canonical OSIS ids.
    let canonical_from = from_vid.filter(|&v| from == Some(osis_of(v).as_str()));

    let mut src_holder = String::new();
    let mut src_forms = HashSet::new();
    if let Some(fv) = from_vid {
        let r1 = store::batch(
            db,
            vec![
                store::ids_stmt(db, "terms", "verse_terms", &[fv])?,
                store::ids_stmt(db, "id, lang, tokens", "verse_tokens", &[fv])?,
            ],
        )
        .await?;
        let t: Vec<TermsRow> = store::rows(&r1[0])?;
        src_holder = t
            .into_iter()
            .next()
            .and_then(|t| t.terms)
            .unwrap_or_default();
        if canonical_from.is_some() {
            let tk: Vec<TokensRow> = store::rows(&r1[1])?;
            let tokens = tk.first().and_then(|t| t.tokens.as_deref());
            src_forms = forms(tokens, &positions_of(tokens, strong)?)?;
        }
    }
    let src_terms = Terms::parse(Some(&src_holder))?.dedup();
    let scored = if src_terms.norm() != 0.0 {
        &src_terms
    } else {
        &Terms::default()
    };
    super::timing::mark("from");

    // (2) candidates scored in D1, with a margin of 20 rows over `limit` for the exact re-ranking
    let stmt = candidates_stmt(
        db,
        sid,
        strong,
        canonical_from.unwrap_or(-1),
        scored,
        limit + 20,
    )?;
    let r2 = store::batch(db, vec![stmt]).await?;
    let cands: Vec<Candidate> = store::rows(&r2[0])?;
    super::timing::mark("candidates");
    let mut terms: HashMap<i128, Terms> = HashMap::with_capacity(cands.len());
    let mut grouped = Vec::with_capacity(cands.len());
    for c in &cands {
        let vid = c.vid as i128;
        terms.insert(vid, Terms::parse(c.terms.as_deref())?.dedup());
        grouped.push((osis_of(vid), Vec::new()));
    }
    let kept = rank(strong, grouped, from, &src_terms, |v| terms.get(&v), limit)?;
    super::timing::mark("rank");

    // (3) the verse rows (and tokens for identical_form) of the kept rows: one batch
    let mut found = Vec::with_capacity(kept.len());
    if kept.is_empty() {
        return Ok(found);
    }
    let vids: Vec<i128> = kept.iter().map(|o| o.vid).collect();
    let row_ids: Vec<i128> = kept.iter().filter_map(|o| row_id(trans, &o.osis)).collect();
    let mut stmts = vec![store::joined_ids_stmt(db, &row_ids)?];
    if !src_forms.is_empty() {
        stmts.push(store::ids_stmt(
            db,
            "id, lang, tokens",
            "verse_tokens",
            &vids,
        )?);
    }
    let r3 = store::batch(db, stmts).await?;
    let joined: Vec<JoinedRow> = store::rows(&r3[0])?;
    let tok_rows: Vec<TokensRow> = if src_forms.is_empty() {
        Vec::new()
    } else {
        store::rows(&r3[1])?
    };
    let base = trans_ord(trans) * ROW;
    for o in kept {
        let identical = !src_forms.is_empty() && {
            let t = tok_rows
                .iter()
                .find(|t| t.id as i128 == o.vid)
                .and_then(|t| t.tokens.as_deref());
            !forms(t, &positions_of(t, strong)?)?.is_disjoint(&src_forms)
        };
        let row = joined.iter().find(|r| r.row_id() == base + o.vid).cloned();
        found.push(Found {
            osis: o.osis,
            vid: o.vid,
            similarity: round_py(o.sim, 3),
            identical_form: identical,
            row,
        });
    }
    super::timing::mark("rows");
    Ok(found)
}

#[derive(Serialize)]
struct OccurrenceOut {
    osis: String,
    #[serde(rename = "ref")]
    ref_: String,
    translation: String,
    text: Option<String>,
    identical_form: bool,
    similarity_rank: usize,
    similarity_score: f64,
}

pub async fn get(
    db: &D1Database,
    path_strong: &str,
    raw_query: &str,
    trans: &str,
) -> ApiResult<Vec<u8>> {
    let strong = path_strong.to_uppercase();
    let q = Query::parse(raw_query, false);
    let found = strong_occurrences(db, &strong, q.get("from"), 20, trans).await?;
    let out: Vec<OccurrenceOut> = found
        .into_iter()
        .enumerate()
        .map(|(i, f)| {
            let v = verse_row(
                &f.osis,
                trans,
                f.row.as_ref().map(|r| Texts {
                    text: r.text.as_deref(),
                    text_plain: r.text_plain.as_deref(),
                }),
            );
            OccurrenceOut {
                osis: f.osis,
                ref_: v.ref_,
                translation: trans.to_string(),
                text: v.text,
                identical_form: f.identical_form,
                similarity_rank: i + 1,
                similarity_score: f.similarity,
            }
        })
        .collect();
    Ok(serde_json::to_vec(&out)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_parsing() {
        assert_eq!(
            positions_of(
                Some(r#"[[1,"a","a","x","G26"],[2,"b","b","y","G25"],[5,"c","c","z","G26"]]"#),
                "G26"
            )
            .unwrap(),
            vec![1, 5]
        );
        let t = Terms::parse(Some(r#"{"G26":0.5,"G2316":0.25,"G26":0.75}"#))
            .unwrap()
            .dedup();
        assert_eq!(t.0, vec![("G26", 0.75), ("G2316", 0.25)]);
        assert_eq!(t.get("G26"), 0.75);
        assert_eq!(t.get("G1"), 0.0);
    }

    #[test]
    fn ranking() {
        let terms: HashMap<i128, Terms> = [
            (43_003_016, Terms(vec![("G26", 1.0), ("G2316", 1.0)])),
            (45_005_008, Terms(vec![("G26", 2.0)])),
            (62_004_008, Terms(vec![("G26", 2.0)])),
        ]
        .into_iter()
        .collect();
        let grouped = vec![
            ("John.3.16".to_string(), vec![1]),
            ("1John.4.8".to_string(), vec![1]),
            ("Rom.5.8".to_string(), vec![1]),
        ];
        // without `from`: the word's own weight, ties by verse id
        let r = rank(
            "G26",
            grouped.clone(),
            None,
            &Terms::default(),
            |v| terms.get(&v),
            20,
        )
        .unwrap();
        assert_eq!(
            r.iter().map(|o| o.osis.as_str()).collect::<Vec<_>>(),
            ["Rom.5.8", "1John.4.8", "John.3.16"]
        );
        // with `from`: cosine; the from verse itself is skipped
        let src = Terms(vec![("G26", 1.0)]);
        let r = rank("G26", grouped, Some("Rom.5.8"), &src, |v| terms.get(&v), 20).unwrap();
        assert_eq!(r[0].osis, "1John.4.8");
        assert_eq!(r[0].sim, 1.0);
        assert!((r[1].sim - 1.0 / 2f64.sqrt()).abs() < 1e-12);
    }
}
