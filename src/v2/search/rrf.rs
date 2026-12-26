//! Weighted RRF fusion of the Qdrant results (plan §3.9 step 4), exactly Python's loop: same
//! summation order, insertion-ordered maps (ties), stable descending sort.

use std::collections::HashMap;

use serde::Deserialize;

pub const LEVELS: [&str; 3] = ["verse", "window", "pericope"];

#[derive(Deserialize, Debug, Clone, Default)]
pub struct Payload {
    #[serde(default)]
    pub verse_ids: Option<Vec<String>>,
    #[serde(default)]
    pub heading: Option<String>,
}

/// One Qdrant point (score + the payload fields used).
#[derive(Deserialize, Debug, Clone)]
pub struct QHit {
    pub score: f64,
    #[serde(default)]
    pub payload: Option<Payload>,
}

/// Per verse: best cosine, heading (first non-empty one of the query language), and per level
/// the best rank and summed contribution, in the order levels first contributed.
#[derive(Debug, Clone, PartialEq)]
pub struct Detail {
    pub cos: f64,
    pub heading: Option<String>,
    pub ranks: Vec<(&'static str, i64)>,
    pub scores: Vec<(&'static str, f64)>,
    /// part of a short named passage that clearly matched (title channel, M13)
    pub named: bool,
}

impl Detail {
    pub fn rank(&self, lvl: &str) -> Option<i64> {
        self.ranks.iter().find(|(l, _)| *l == lvl).map(|(_, r)| *r)
    }
    pub fn score(&self, lvl: &str) -> Option<f64> {
        self.scores.iter().find(|(l, _)| *l == lvl).map(|(_, s)| *s)
    }
    pub fn has(&self, lvl: &str) -> bool {
        self.rank(lvl).is_some()
    }
    /// `max(text_scores, key=text_scores.get)`: the first text level (not "title") with the
    /// largest contribution; "pericope" when only the title channel found the verse.
    pub fn best_level(&self) -> &'static str {
        let mut best: Option<(&'static str, f64)> = None;
        // the keyword list counts as the verse level (it finds single verses)
        for &(l, x) in self.scores.iter().filter(|(l, _)| *l != "title") {
            let s = (if l == "keyword" { "verse" } else { l }, x);
            if best.is_none_or(|b| s.1 > b.1) {
                best = Some(s);
            }
        }
        best.map_or("pericope", |b| b.0)
    }
}

pub struct Fused {
    /// Verses with their fused score: in first-seen order until `sort()`, then descending (stable).
    pub sorted: Vec<(String, f64)>,
    pub details: HashMap<String, Detail>,
    at: HashMap<String, usize>,
}

impl Fused {
    /// Fourth channel (titles): every verse of a matched title's ranges is raised as if the whole
    /// range had been found at that rank. `verses[i]` = the rk2011 verses of `titles[i]` (ranges
    /// in order, duplicates removed).
    pub fn add_titles(&mut self, titles: &[super::titles::TitleHit], verses: &[Vec<String>]) {
        use super::titles::{NAMED_MARK_MAX, TITLE_STRONG, TITLE_WEIGHT};
        for (rank, t) in titles.iter().enumerate() {
            let contrib =
                (if t.strong { TITLE_STRONG } else { TITLE_WEIGHT }) / (60.0 + rank as f64 + 1.0);
            let vs = verses.get(rank).map(Vec::as_slice).unwrap_or(&[]);
            let mark = t.strong && vs.len() <= NAMED_MARK_MAX;
            for v in vs {
                match self.at.get(v) {
                    Some(&i) => self.sorted[i].1 += contrib,
                    None => {
                        self.at.insert(v.clone(), self.sorted.len());
                        self.sorted.push((v.clone(), 0.0 + contrib));
                    }
                }
                let d = self.details.entry(v.clone()).or_insert_with(|| Detail {
                    cos: t.cos,
                    heading: None,
                    ranks: Vec::new(),
                    scores: Vec::new(),
                    named: false,
                });
                let r = rank as i64 + 1;
                match d.ranks.iter_mut().find(|(l, _)| *l == "title") {
                    Some((_, x)) => *x = (*x).min(r),
                    None => d.ranks.push(("title", r)),
                }
                match d.scores.iter_mut().find(|(l, _)| *l == "title") {
                    Some((_, x)) => *x += contrib,
                    None => d.scores.push(("title", 0.0 + contrib)),
                }
                if mark {
                    d.named = true;
                }
            }
        }
    }

    /// Keyword leg (BM25 over verse_fts, search/keyword.rs): one more ranked list in the RRF sum,
    /// `weight / (60 + rank)` per verse. A verse only the keywords found gets cosine 0.
    pub fn add_keywords(&mut self, verses: &[String], weight: f64) {
        for (rank, v) in verses.iter().enumerate() {
            let contrib = weight / (60.0 + rank as f64 + 1.0);
            match self.at.get(v) {
                Some(&i) => self.sorted[i].1 += contrib,
                None => {
                    self.at.insert(v.clone(), self.sorted.len());
                    self.sorted.push((v.clone(), 0.0 + contrib));
                }
            }
            let d = self.details.entry(v.clone()).or_insert_with(|| Detail {
                cos: 0.0,
                heading: None,
                ranks: Vec::new(),
                scores: Vec::new(),
                named: false,
            });
            let r = rank as i64 + 1;
            match d.ranks.iter_mut().find(|(l, _)| *l == "keyword") {
                Some((_, x)) => *x = (*x).min(r),
                None => d.ranks.push(("keyword", r)),
            }
            match d.scores.iter_mut().find(|(l, _)| *l == "keyword") {
                Some((_, x)) => *x += contrib,
                None => d.scores.push(("keyword", 0.0 + contrib)),
            }
        }
    }

    /// `sorted(verse_rrf.items(), key=score, reverse=True)`: stable.
    pub fn sort(&mut self) {
        self.sorted
            .sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        self.at.clear();
    }
}

/// The query-language and other-language sources: `[(lang, 1.0)] + [(other, clw)] if clw > 0`.
pub fn sources(lang: &'static str, clw: f64) -> Vec<(&'static str, f64)> {
    let other = if lang == "hu" { "en" } else { "hu" };
    let mut v = vec![(lang, 1.0)];
    if clw > 0.0 {
        v.push((other, clw));
    }
    v
}

/// `results[k]` = the hits of search k, k over sources x levels in that order. The result is in
/// first-seen order: call `add_titles` (optional) and then `sort`.
pub fn fuse(
    results: &[Vec<QHit>],
    lang: &str,
    srcs: &[(&'static str, f64)],
    weights: [f64; 3],
) -> Fused {
    let mut order: Vec<(String, f64)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut details: HashMap<String, Detail> = HashMap::new();
    let mut k = 0;
    for &(src, scale) in srcs {
        for (li, &lvl) in LEVELS.iter().enumerate() {
            let weight = weights[li];
            let hits = results.get(k).map(Vec::as_slice).unwrap_or(&[]);
            k += 1;
            for (rank, h) in hits.iter().enumerate() {
                let cos = h.score;
                let empty = Payload::default();
                let p = h.payload.as_ref().unwrap_or(&empty);
                let heading = if src == lang { p.heading.clone() } else { None };
                let contrib = scale * weight / (60.0 + rank as f64 + 1.0);
                for v in p.verse_ids.iter().flatten() {
                    match at.get(v) {
                        Some(&i) => order[i].1 += contrib,
                        None => {
                            at.insert(v.clone(), order.len());
                            order.push((v.clone(), 0.0 + contrib));
                        }
                    }
                    let d = details.entry(v.clone()).or_insert_with(|| Detail {
                        cos,
                        heading: heading.clone(),
                        ranks: Vec::new(),
                        scores: Vec::new(),
                        named: false,
                    });
                    let r = rank as i64 + 1;
                    match d.ranks.iter_mut().find(|(l, _)| *l == lvl) {
                        Some((_, x)) => *x = (*x).min(r),
                        None => d.ranks.push((lvl, r)),
                    }
                    match d.scores.iter_mut().find(|(l, _)| *l == lvl) {
                        Some((_, x)) => *x += contrib,
                        None => d.scores.push((lvl, 0.0 + contrib)),
                    }
                    if heading.as_deref().is_some_and(|h| !h.is_empty())
                        && d.heading.as_deref().is_none_or(str::is_empty)
                    {
                        d.heading = heading.clone();
                    }
                    if cos > d.cos {
                        d.cos = cos;
                    }
                }
            }
        }
    }
    Fused {
        sorted: order,
        details,
        at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn hit(score: f64, ids: &[&str], heading: Option<&str>) -> QHit {
        QHit {
            score,
            payload: Some(Payload {
                verse_ids: Some(ids.iter().map(|s| s.to_string()).collect()),
                heading: heading.map(Into::into),
            }),
        }
    }

    #[test]
    fn small_fusion() {
        let res = vec![
            vec![
                hit(0.9, &["John.3.16"], Some("A")),
                hit(0.8, &["John.3.17"], None),
            ],
            vec![hit(0.7, &["John.3.15", "John.3.16", "John.3.17"], None)],
            vec![],
            vec![hit(0.95, &["John.3.17"], Some("other-lang heading"))],
            vec![],
            vec![],
        ];
        let mut f = fuse(&res, "hu", &sources("hu", 0.75), [0.5, 0.25, 0.25]);
        f.sort();
        // John.3.17: verse rank 2 + window + the other language's verse rank 1
        assert_eq!(f.sorted[0].0, "John.3.17");
        let d = &f.details["John.3.17"];
        assert_eq!(d.cos, 0.95);
        assert_eq!(d.heading, None); // only query-language headings
        assert_eq!(d.rank("verse"), Some(1)); // min over both sources
        assert_eq!(d.best_level(), "verse");
        assert_eq!(f.details["John.3.16"].heading.as_deref(), Some("A"));
    }

    /// Python's search_qdrant_rrf on recorded Qdrant results (tests/fixtures/v2/rrf_replay.json).
    #[test]
    fn rrf_replay() {
        let path = format!(
            "{}/tests/fixtures/v2/rrf_replay.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let cases: Vec<Value> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(cases.len() >= 20);
        for c in cases {
            let lang: &'static str = if c["lang"] == "hu" { "hu" } else { "en" };
            let w = &c["weights"];
            let weights = [
                w[0].as_f64().unwrap(),
                w[1].as_f64().unwrap(),
                w[2].as_f64().unwrap(),
            ];
            let results: Vec<Vec<QHit>> = serde_json::from_value(c["results"].clone()).unwrap();
            let mut f = fuse(
                &results,
                lang,
                &sources(lang, c["clw"].as_f64().unwrap()),
                weights,
            );
            f.sort();
            let want: Vec<(String, f64)> = serde_json::from_value(c["sorted"].clone()).unwrap();
            assert_eq!(f.sorted, want, "{}", c["q"]);
            for (osis, d) in c["details"].as_object().unwrap() {
                let got = &f.details[osis];
                assert_eq!(got.cos, d["cos"].as_f64().unwrap(), "{} {osis}", c["q"]);
                assert_eq!(
                    got.heading.as_deref(),
                    d["heading"].as_str(),
                    "{} {osis}",
                    c["q"]
                );
                let ranks: Vec<(String, i64)> = serde_json::from_value(d["ranks"].clone()).unwrap();
                let scores: Vec<(String, f64)> =
                    serde_json::from_value(d["scores"].clone()).unwrap();
                assert_eq!(
                    got.ranks
                        .iter()
                        .map(|(l, r)| (l.to_string(), *r))
                        .collect::<Vec<_>>(),
                    ranks
                );
                assert_eq!(
                    got.scores
                        .iter()
                        .map(|(l, s)| (l.to_string(), *s))
                        .collect::<Vec<_>>(),
                    scores
                );
            }
        }
    }
}
