//! Title channel of the vector search (local_api.title_hits / search_qdrant_rrf, M13): passage
//! titles (curated named passages + section headings, Qdrant points with level = "title") close
//! to the query raise every verse of their range; a clear match on a short named passage marks
//! its verses as hits. Pure: the Qdrant points come in, the hits go out.

use std::collections::HashMap;

use serde::Deserialize;

use crate::v2::fold::fold;

pub const TITLE_WEIGHT: f64 = 0.25;
pub const TITLE_MIN: f64 = 0.70;
pub const TITLE_SHOW: f64 = 0.85;
pub const TITLE_STRONG: f64 = 4.0;
pub const NAMED_MARK_MAX: usize = 30;
pub const TITLE_TOP: usize = 5;
/// Points asked from Qdrant (local_api.qdrant_titles: limit 60, exact).
pub const TITLE_LIMIT: u32 = 60;

/// local_api._TITLE_STOP (compared with folded words, so "és" never matches; kept as Python has it)
const TITLE_STOP: [&str; 16] = [
    "a", "az", "és", "egy", "the", "of", "and", "in", "on", "to", "for", "is", "van", "hol", "mit",
    "ki",
];

#[derive(Deserialize, Debug, Clone)]
pub struct TitlePayload {
    pub kind: String,
    pub title_id: String,
    pub label: String,
    pub text: String,
    pub ranges: Vec<(String, String)>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct TitlePoint {
    pub score: f64,
    pub payload: TitlePayload,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TitleHit {
    pub kind: String,
    pub id: String,
    pub label: String,
    pub matched: String,
    pub cos: f64,
    pub ranges: Vec<(String, String)>,
    pub strong: bool,
}

/// `_title_words`: words of fold(text) with 3+ characters that are not stop words.
pub fn title_words(text: &str) -> Vec<String> {
    fold(text)
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit())) // \w+ on fold()'s [a-z0-9 ]
        .filter(|w| w.chars().count() >= 3 && !TITLE_STOP.contains(w))
        .map(str::to_string)
        .collect()
}

fn prefix(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// `_covers`: every word of the name appears in the query (same first 5 letters), and the name is
/// most of the query.
pub fn covers(q_words: &[String], name: &str) -> bool {
    let n_words = title_words(name);
    if n_words.is_empty() || q_words.len() > n_words.len() + 2 {
        return false;
    }
    n_words.iter().all(|w| {
        q_words.iter().any(|q| {
            let m = 5.min(q.chars().count()).min(w.chars().count());
            prefix(q, m) == prefix(w, m)
        })
    })
}

#[derive(Hash, PartialEq, Eq)]
enum Key {
    Id(String),
    Range(String, String),
}

/// `title_hits(q_vec, query)` on the points Qdrant returned (best first).
pub fn title_hits(cands: &[TitlePoint], query: &str) -> Vec<TitleHit> {
    if TITLE_WEIGHT <= 0.0 {
        return Vec::new();
    }
    let q_words = title_words(query);
    let mut out: Vec<TitleHit> = Vec::new();
    let mut seen: HashMap<Key, usize> = HashMap::new();
    for c in cands {
        let (cos, it) = (c.score, &c.payload);
        if cos < TITLE_MIN {
            break;
        }
        let key = if it.kind == "curated" {
            Key::Id(it.title_id.clone())
        } else {
            match it.ranges.first() {
                Some((s, e)) => Key::Range(s.clone(), e.clone()),
                None => continue, // Python would raise; such points do not occur
            }
        };
        let strong = it.kind == "curated" && (cos >= TITLE_SHOW || covers(&q_words, &it.text));
        if let Some(&i) = seen.get(&key) {
            if strong {
                out[i].strong = true;
            }
            continue;
        }
        if out.len() >= TITLE_TOP {
            continue;
        }
        seen.insert(key, out.len());
        out.push(TitleHit {
            kind: it.kind.clone(),
            id: it.title_id.clone(),
            label: it.label.clone(),
            matched: it.text.clone(),
            cos,
            ranges: it.ranges.clone(),
            strong,
        });
    }
    if out
        .iter()
        .any(|t| t.kind == "curated" && t.cos >= TITLE_SHOW)
    {
        for t in &mut out {
            t.strong = t.kind == "curated" && t.cos >= TITLE_SHOW;
        }
    }
    // clear matches first, then by cosine (stable, as Python's sort)
    out.sort_by(|a, b| {
        (!a.strong).cmp(&!b.strong).then(
            b.cos
                .partial_cmp(&a.cos)
                .unwrap_or(std::cmp::Ordering::Equal),
        )
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_cover() {
        assert_eq!(title_words("A Hegyi beszéd"), vec!["hegyi", "beszed"]);
        let q = title_words("Jézus hegyi beszéde");
        assert!(covers(&q, "A Hegyi beszéd"));
        assert!(!covers(&title_words("szeretet"), "A Hegyi beszéd"));
        assert!(!covers(&q, ""));
    }

    /// Python's title_hits on the recorded Qdrant title points of 25 queries.
    #[test]
    fn title_replay() {
        let path = format!(
            "{}/tests/fixtures/v2/title_replay.json",
            env!("CARGO_MANIFEST_DIR")
        );
        // recorded titles of copyrighted translations: local only (docs/LICENSED_DATA.md)
        let Ok(raw) = std::fs::read_to_string(&path) else {
            eprintln!("skipped: {path} is not in the public repository");
            return;
        };
        let cases: Vec<serde_json::Value> = serde_json::from_str(&raw).unwrap();
        assert_eq!(cases.len(), 25);
        for c in cases {
            let q = c["q"].as_str().unwrap();
            let cands: Vec<TitlePoint> = serde_json::from_value(c["cands"].clone()).unwrap();
            let got = title_hits(&cands, q);
            let want = c["hits"].as_array().unwrap();
            assert_eq!(got.len(), want.len(), "{q}");
            for (g, w) in got.iter().zip(want) {
                assert_eq!(g.id, w["id"].as_str().unwrap(), "{q}");
                assert_eq!(g.kind, w["kind"].as_str().unwrap(), "{q}");
                assert_eq!(g.label, w["label"].as_str().unwrap(), "{q}");
                assert_eq!(g.matched, w["matched"].as_str().unwrap(), "{q}");
                assert_eq!(g.cos, w["cos"].as_f64().unwrap(), "{q}");
                assert_eq!(g.strong, w["strong"].as_bool().unwrap(), "{q} {}", g.id);
                let ranges: Vec<(String, String)> =
                    serde_json::from_value(w["ranges"].clone()).unwrap();
                assert_eq!(g.ranges, ranges, "{q}");
            }
        }
    }
}
