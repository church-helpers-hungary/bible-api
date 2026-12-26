//! Accents for Hungarian queries typed without them ("Jezus testverei" -> "Jézus testvérei").
//!
//! bge-m3 reads accent-less Hungarian badly: the vector of "Jezus testverei" lands near other
//! topics than "Jézus testvérei". Before a Hungarian query is embedded, every word typed without
//! accents is looked up in D1 `hu_forms` (folded form -> the spelling the Hungarian Bibles use
//! most; migration 0009, bible-research/v2db/build_hu_forms.py) and replaced. Forms that are words
//! without accents too ("a", "kerek"; `sure` = 0) are left alone, and so is a query typed with
//! accents or in English (`as_typed`) and a book abbreviation before a number ("Kor 13").

use std::collections::HashMap;

use serde::Deserialize;
use wasm_bindgen::JsValue;
use worker::D1Database;

use super::error::ApiResult;
use super::store;

pub const SQL: &str =
    "SELECT form, word, sure FROM hu_forms WHERE form IN (SELECT value FROM json_each(?1))";

#[derive(Deserialize)]
pub struct FormRow {
    pub form: String,
    pub word: String,
    /// 1: the spelling may replace the accent-less word
    pub sure: i64,
}

/// The letter runs of `q` with their byte ranges.
fn words(q: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in q.char_indices().chain(std::iter::once((q.len(), ' '))) {
        if i < q.len() && c.is_alphabetic() {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            out.push((s, i));
        }
    }
    out
}

/// Hungarian case endings without accents, with their back- and front-vowel spellings. A form the
/// Bibles never use ("őseiről") is restored from its stem ("ősei") and the ending that fits the
/// stem's last vowel (vowel harmony).
const ENDINGS: [(&str, &str, &str); 18] = [
    ("rol", "ról", "ről"),
    ("tol", "tól", "től"),
    ("bol", "ból", "ből"),
    ("nak", "nak", "nek"),
    ("nek", "nak", "nek"),
    ("val", "val", "vel"),
    ("vel", "val", "vel"),
    ("nal", "nál", "nél"),
    ("nel", "nál", "nél"),
    ("ban", "ban", "ben"),
    ("ben", "ban", "ben"),
    ("hoz", "hoz", "hez"),
    ("hez", "hoz", "hez"),
    ("ert", "ért", "ért"),
    ("ra", "ra", "re"),
    ("re", "ra", "re"),
    ("ba", "ba", "be"),
    ("be", "ba", "be"),
];

/// The stem of an accent-less word without its case ending, and the ending (at least 3 letters left).
fn split_ending(w: &str) -> Option<(&str, &'static (&'static str, &'static str, &'static str))> {
    ENDINGS
        .iter()
        .find(|e| w.len() >= e.0.len() + 3 && w.ends_with(e.0))
        .map(|e| (&w[..w.len() - e.0.len()], e))
}

/// The ending in the spelling that fits the word's last vowel ("i" / "í" do not count: "lányairól").
fn harmonise(word: &str, e: &(&str, &'static str, &'static str)) -> &'static str {
    let front = word
        .chars()
        .rev()
        .find(|c| "aáoóuúeéöőüű".contains(*c))
        .is_some_and(|c| "eéöőüű".contains(c));
    if front { e.2 } else { e.1 }
}

/// The lower-case keys of the words typed without accents (the ones a lookup may change), and of
/// those words without a case ending.
pub fn keys(q: &str) -> Vec<String> {
    let mut k: Vec<String> = Vec::new();
    for (s, e) in words(q) {
        let w = &q[s..e];
        if w.is_ascii() && w.len() >= 2 {
            let w = w.to_ascii_lowercase();
            if let Some((stem, _)) = split_ending(&w) {
                k.push(stem.to_string());
            }
            k.push(w);
        }
    }
    k.sort();
    k.dedup();
    k
}

/// The accented spelling of a lower-case accent-less word: as a whole, or its stem plus the ending.
fn lookup(w: &str, look: &impl Fn(&str) -> Option<String>) -> Option<String> {
    look(w).or_else(|| {
        let (stem, e) = split_ending(w)?;
        let mut word = look(stem)?;
        let ending = harmonise(&word, e);
        // a final -a / -e is long before an ending: "férje" -> "férjének", "anyja" -> "anyjáról"
        if let Some(l) = word.pop() {
            word.push(match l {
                'a' => 'á',
                'e' => 'é',
                c => c,
            });
        }
        Some(word + ending)
    })
}

/// `q` with each accent-less word replaced by `look(lower-case word)`; a capital first letter stays.
pub fn apply(q: &str, look: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(q.len() + 8);
    let mut last = 0;
    for (s, e) in words(q) {
        let w = &q[s..e];
        // a book abbreviation before a number ("Kor 13", "Mt 5") is no word to restore
        let before_number = q[e..]
            .trim_start()
            .starts_with(|c: char| c.is_ascii_digit());
        if !w.is_ascii() || w.len() < 2 || before_number {
            continue;
        }
        let Some(mut word) = lookup(&w.to_ascii_lowercase(), &look) else {
            continue;
        };
        if w.starts_with(|c: char| c.is_ascii_uppercase()) {
            let mut cs = word.chars();
            word = cs
                .next()
                .map(|c| c.to_uppercase().chain(cs).collect())
                .unwrap_or_default();
        }
        out.push_str(&q[last..s]);
        out.push_str(&word);
        last = e;
    }
    out.push_str(&q[last..]);
    out
}

/// English function words that are no Hungarian word forms (a word hu_forms knows does not count:
/// "a", "is", "be", "men").
const ENGLISH: &[&str] = &[
    "the", "and", "of", "your", "you", "our", "we", "my", "where", "how", "what", "who", "which",
    "why", "when", "does", "did", "should", "would", "with", "his", "her", "they", "them", "this",
    "from", "about", "were", "are", "was", "for", "him", "it", "an", "or", "but", "in", "that",
];

/// Whether `q` is English (asked with lang "hu"): it has an English function word that `known`
/// (hu_forms) does not list. Such a query is left as typed: "love your enemies" is not "lövé
/// your enemies".
pub fn english(q: &str, known: impl Fn(&str) -> bool) -> bool {
    words(q).into_iter().any(|(s, e)| {
        let w = q[s..e].to_ascii_lowercase();
        ENGLISH.contains(&w.as_str()) && !known(&w)
    })
}

/// Whether the query is left as typed: it has accents already (then its accent-less words are meant
/// so: "apostol" is no "apóstól", "hozza" no "hozzá"), or it is English.
pub fn as_typed(q: &str, known: impl Fn(&str) -> bool) -> bool {
    has_accents(q) || english(q, known)
}

fn has_accents(q: &str) -> bool {
    q.chars().any(|c| "áéíóöőúüűÁÉÍÓÖŐÚÜŰ".contains(c))
}

/// The hu_forms rows of the given keys (one D1 read, a batch of its own: without migration 0009 the
/// read fails alone and the caller goes on without accents).
pub async fn rows<S: serde::Serialize>(db: &D1Database, keys: &S) -> ApiResult<Vec<FormRow>> {
    let json = serde_json::to_string(keys)?;
    let r = store::batch(db, vec![store::stmt(db, SQL, &[JsValue::from_str(&json)])?]).await?;
    store::rows::<FormRow>(&r[0])
}

/// The query with its accents restored (one D1 read); `q` itself when nothing changes or D1 fails.
pub async fn restore(db: &D1Database, q: &str) -> String {
    let k = keys(q);
    // a query with accents needs no D1 read
    if k.is_empty() || has_accents(q) {
        return q.to_string();
    }
    match rows(db, &k).await {
        Ok(rows) => {
            let known: std::collections::HashSet<&str> =
                rows.iter().map(|r| r.form.as_str()).collect();
            if as_typed(q, |w| known.contains(w)) {
                return q.to_string();
            }
            let m: HashMap<String, String> = rows
                .into_iter()
                .filter(|r| r.sure == 1)
                .map(|r| (r.form, r.word))
                .collect();
            apply(q, |w| m.get(w).cloned())
        }
        Err(e) => {
            worker::console_error!("accents: {}", e.message);
            q.to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_only_accentless_words() {
        let m: HashMap<&str, &str> = [("jezus", "jézus"), ("testverei", "testvérei"), ("es", "és")]
            .into_iter()
            .collect();
        let look = |w: &str| m.get(w).map(|s| s.to_string());
        assert_eq!(apply("Jezus testverei?", look), "Jézus testvérei?");
        assert_eq!(apply("Jézus es testverei", look), "Jézus és testvérei");
        assert_eq!(apply("JEZUS a testverei", look), "Jézus a testvérei");
        assert_eq!(keys("Jézus es Jezus, a"), vec!["es", "jezus"]);
        // a form the Bibles lack: stem + the ending that fits its vowels
        let m: HashMap<&str, &str> = [("osei", "ősei"), ("lanyai", "lányai"), ("ferje", "férje")]
            .into_iter()
            .collect();
        let look = |w: &str| m.get(w).map(|s| s.to_string());
        assert_eq!(
            apply("oseirol lanyairol ferjenek", look),
            "őseiről lányairól férjének"
        );
        assert_eq!(keys("oseirol"), vec!["osei", "oseirol"]);
        // a book abbreviation before a number stays; English is detected
        let m: HashMap<&str, &str> = [("kor", "kór"), ("love", "lövé")].into_iter().collect();
        let look = |w: &str| m.get(w).map(|s| s.to_string());
        assert_eq!(apply("Kor 13", look), "Kor 13");
        assert_eq!(apply("kor13", look), "kor13");
        let known = |w: &str| ["love", "a", "men"].contains(&w);
        assert!(english("love your enemies", known));
        assert!(english("Where do blind men call Jesus", known));
        assert!(!english("Jezus a testverei", known));
        assert!(as_typed("Mit mond Pál apostol", known));
        assert!(!as_typed("Mit mond Pal apostol", known));
    }
}
