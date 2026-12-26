//! Keyword leg of the hybrid search: BM25 over `verse_fts` (migration 0008) next to the bge-m3
//! vectors. Dense search alone confuses short phrases by sound ("vette a kenyeret" landed on
//! "kenet" and "kéniek"); the words themselves find the Last Supper verses.
//!
//! Two lists, two weights: verses with the exact phrase (strong evidence: a quoted verse), and
//! verses with the content words as prefixes ("kenyeret" -> kenyer*, so kenyér / kenyerek /
//! kenyeret all match: Hungarian endings without a stemmer), BM25 order.

use worker::D1Database;
use worker::wasm_bindgen::JsValue;

use super::super::error::ApiResult;
use super::super::fold::fold;
use super::super::ids::{ROW, osis_of, trans_ord};
use super::super::store;

/// Keyword hits taken into the fusion (as many as one vector level).
pub const LIMIT: u32 = 15;
/// Default weight of the word list in the RRF sum (KEYWORD_WEIGHT var, request `keyword_weight`).
pub const WEIGHT: f64 = 0.5;
/// Default weight of the exact-phrase list (PHRASE_WEIGHT var, request `phrase_weight`).
pub const PHRASE_WEIGHT: f64 = 2.0;

const STOP_HU: &[&str] = &[
    "az",
    "egy",
    "es",
    "is",
    "hogy",
    "nem",
    "de",
    "van",
    "volt",
    "mint",
    "ami",
    "aki",
    "ez",
    "azt",
    "ezt",
    "ha",
    "mert",
    "vagy",
    "meg",
    "mi",
    "ki",
    "mit",
    "kit",
    "mely",
    "melyik",
    "hol",
    "mikor",
    "miert",
    "hogyan",
    "milyen",
    "sem",
    "csak",
    "mar",
    "el",
    "fel",
    "be",
    "le",
    "ra",
    "re",
    "rol",
    "nak",
    "nek",
    "bol",
    "ben",
    "ban",
    "ugy",
    "igy",
    "pedig",
    "akkor",
    "itt",
    "ott",
    "neki",
    "nekik",
    "ot",
    "oket",
    "o",
    "ok",
    "en",
    "te",
    "mi",
    "ti",
    "biblia",
    "bibliaban",
    "szerint",
    "rol",
];
const STOP_EN: &[&str] = &[
    "the", "and", "of", "to", "in", "that", "is", "was", "for", "with", "he", "his", "who", "what",
    "a", "an", "on", "at", "by", "it", "be", "as", "are", "were", "from", "this", "they", "them",
    "how", "why", "when", "where", "which", "did", "does", "do", "not", "but", "or", "him", "her",
    "she", "bible", "about", "say", "says",
];

/// A prefix that keeps the stem and drops most Hungarian endings: 4..=7 letters, two less than
/// the word (short words whole).
fn stem(w: &str) -> String {
    let n = w.chars().count();
    let keep = if n <= 4 { n } else { (n - 2).clamp(4, 7) };
    w.chars().take(keep).collect()
}

/// The FTS5 MATCH expressions: (exact phrase, when 2+ words and a content word; content words).
pub fn fts_query(q: &str, lang: &str) -> Option<(Option<String>, String)> {
    let words: Vec<String> = fold(q).split_whitespace().map(str::to_string).collect();
    let stop = if lang == "hu" { STOP_HU } else { STOP_EN };
    let mut terms: Vec<String> = Vec::new();
    for w in &words {
        if w.chars().count() < 3
            || stop.contains(&w.as_str())
            || w.chars().all(|c| c.is_ascii_digit())
        {
            continue;
        }
        let t = format!("{}*", stem(w));
        if !terms.contains(&t) {
            terms.push(t);
        }
    }
    if terms.is_empty() {
        return None;
    }
    // fold() leaves only [a-z0-9 ], so the phrase needs no escaping
    let phrase = (words.len() >= 2).then(|| format!("\"{}\"", words.join(" ")));
    Some((phrase, terms.join(" OR ")))
}

#[derive(serde::Deserialize)]
struct Row {
    id: f64,
}

/// Keyword verses of the search translation (osis, BM25 order): (exact phrase, words). One D1 batch.
pub async fn search(
    db: &D1Database,
    q: &str,
    lang: &str,
    trans: &str,
) -> ApiResult<(Vec<String>, Vec<String>)> {
    let Some((phrase, words)) = fts_query(q, lang) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let lo = trans_ord(trans) * ROW;
    let stmt = |m: &str| {
        store::stmt(
            db,
            "SELECT rowid AS id FROM verse_fts WHERE verse_fts MATCH ?1 AND rowid BETWEEN ?2 AND ?3 \
             ORDER BY bm25(verse_fts) LIMIT ?4",
            &[
                JsValue::from_str(m),
                JsValue::from_f64(lo as f64),
                JsValue::from_f64((lo + ROW - 1) as f64),
                JsValue::from_f64(LIMIT as f64),
            ],
        )
    };
    let mut stmts = vec![stmt(&words)?];
    if let Some(p) = &phrase {
        stmts.push(stmt(p)?);
    }
    let r = store::batch(db, stmts).await?;
    let osis = |i: usize| -> ApiResult<Vec<String>> {
        Ok(match r.get(i) {
            Some(x) => store::rows::<Row>(x)?
                .into_iter()
                .map(|x| osis_of(x.id as i128))
                .collect(),
            None => Vec::new(),
        })
    };
    Ok((osis(1)?, osis(0)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries() {
        let q = |s: &str, l: &str| fts_query(s, l).map(|(p, w)| (p.unwrap_or_default(), w));
        assert_eq!(
            q("Vette a kenyeret", "hu"),
            Some(("\"vette a kenyeret\"".into(), "vett* OR kenyer*".into()))
        );
        assert_eq!(q("Kenyér", "hu"), Some((String::new(), "keny*".into())));
        assert_eq!(
            q("Ki kente fel Jézus fejét?", "hu"),
            Some((
                "\"ki kente fel jezus fejet\"".into(),
                "kent* OR jezu* OR feje*".into()
            ))
        );
        assert_eq!(
            q("tanítványoknak", "hu"),
            Some((String::new(), "tanitva*".into()))
        );
        assert_eq!(q("a ki az", "hu"), None);
        assert_eq!(
            q("\"quoted\" OR NEAR", "en"),
            Some(("\"quoted or near\"".into(), "quot* OR near*".into()))
        );
    }
}
