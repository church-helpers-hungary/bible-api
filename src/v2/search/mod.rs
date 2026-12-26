//! `POST /v2/search` (plan §3.9): routing (reference -> lexicon -> vector), response, debug block.

pub mod keyword;
pub mod lexicon;
pub mod reference;
pub mod rrf;
pub mod titles;
pub mod vector;

use serde::Serialize;
use serde_json::{Map, Value};
use worker::D1Database;

use super::error::{ApiError, ApiResult};
use super::fold::{is_decimal, is_word};
use super::store;
use super::validate::SearchRequest;
use super::verse::{PassageVerse, VerseRow};

/// One passage of any route; keys a route does not have are left out.
#[derive(Serialize)]
pub struct Passage<'a> {
    pub rank: usize,
    pub view: &'static str,
    pub title: Option<&'static str>,
    #[serde(rename = "ref")]
    pub ref_: String,
    pub translation: &'static str,
    pub anchor_osis: String,
    pub total_verses: usize,
    pub truncated: bool,
    pub score: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector_cosine: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub best_level: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ranks: Option<Map<String, Value>>,
    pub hit_count: usize,
    pub verses: Vec<PassageVerse<'a>>,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_: Option<&'static str>,
}

#[derive(Serialize)]
pub struct Hit {
    pub verse: VerseRow,
    pub rank: usize,
    pub score: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector_cosine: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pericope_title: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rrf_breakdown: Option<Value>,
}

#[derive(Serialize, Default)]
pub struct Counts {
    pub verse: u32,
    pub window: u32,
    pub pericope: u32,
}

#[derive(Serialize)]
pub struct Weights {
    pub verse: f64,
    pub window: f64,
    pub pericope: f64,
}

#[derive(Serialize)]
pub struct Debug {
    pub embed_time_ms: f64,
    pub qdrant_time_ms: f64,
    pub d1_time_ms: f64,
    /// Not measurable inside a Worker (deviation 3): the real number is cpuTime in Workers Logs.
    pub cpu_time_ms: Option<f64>,
    pub dimensions: u32,
    pub embedder: Option<&'static str>,
    pub fusion_weights: Option<Weights>,
    /// weight of the keyword (BM25) list and the verses it found, in order
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyword_weight: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyword_hits: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phrase_weight: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phrase_hits: Option<Vec<String>>,
    pub title_weight: Option<f64>,
    pub title_source: Option<&'static str>,
    pub sermon_time_ms: Option<f64>,
    pub sermon_min_cos: Option<f64>,
    pub title_hits: Vec<Value>,
    pub retrieval_counts: Counts,
}

#[derive(Serialize)]
pub struct SearchResponse<'a> {
    pub sermon_recommendations: Vec<Value>,
    pub query: &'a str,
    pub route: &'static str,
    pub route_reason: String,
    pub model: &'static str,
    pub lang: &'static str,
    pub total_hits: usize,
    pub hits: Vec<Hit>,
    pub passages: Vec<Passage<'a>>,
    pub named_passages: Vec<Value>,
    pub debug: Debug,
}

/// `re.search(r"\b([GH]\d{1,5})\b", q, re.IGNORECASE)` -> the upper-cased Strong's number.
pub fn find_strong(q: &str) -> Option<String> {
    let s: Vec<char> = q.chars().collect();
    for i in 0..s.len() {
        if !matches!(s[i], 'G' | 'g' | 'H' | 'h') || (i > 0 && is_word(s[i - 1])) {
            continue;
        }
        let mut j = i + 1;
        while j < s.len() && is_decimal(s[j]) {
            j += 1;
        }
        let d = j - i - 1;
        // a shorter digit run would be followed by a digit (no \b); only the full run can match
        if (1..=5).contains(&d) && (j == s.len() || !is_word(s[j])) {
            return Some(s[i..j].iter().collect::<String>().to_uppercase());
        }
    }
    None
}

/// The text translation of a search: rk2011 for hu, bsb for en.
pub fn text_trans(lang: &str) -> &'static str {
    if lang == "hu" { "rk2011" } else { "bsb" }
}

/// Routes the validated request. `now` gives wall-clock ms (advances across I/O on Workers).
/// Search settings from Worker vars / secrets.
pub struct SearchConfig {
    /// CROSS_LANG_WEIGHT (default 0.75; 0 turns the other-language searches off).
    pub clw: f64,
    pub qdrant: Option<vector::QdrantConfig>,
    /// SERMON_MIN_COS var (default 0.65); 0 or above 1 turns sermon recommendations off
    pub sermon_min_cos: f64,
    /// KEYWORD_WEIGHT var (default keyword::WEIGHT); 0 turns the keyword leg off
    pub keyword_weight: f64,
    /// PHRASE_WEIGHT var (default keyword::PHRASE_WEIGHT); 0 turns the exact-phrase list off
    pub phrase_weight: f64,
}

pub async fn search(
    env: &worker::Env,
    db: &D1Database,
    req: &SearchRequest,
    scfg: &SearchConfig,
    now: fn() -> f64,
) -> ApiResult<Vec<u8>> {
    let t0 = now();
    let q = req.q.as_str();
    let trans = text_trans(req.lang);
    let strong = find_strong(q);
    let mut out = SearchResponse {
        sermon_recommendations: Vec::new(),
        query: q,
        route: "",
        route_reason: String::new(),
        model: "bge-m3",
        lang: req.lang,
        total_hits: 0,
        hits: Vec::new(),
        passages: Vec::new(),
        named_passages: Vec::new(),
        debug: Debug {
            embed_time_ms: 0.0,
            qdrant_time_ms: 0.0,
            d1_time_ms: 0.0,
            cpu_time_ms: None,
            dimensions: 1024,
            embedder: None,
            fusion_weights: None,
            keyword_weight: None,
            keyword_hits: None,
            phrase_weight: None,
            phrase_hits: None,
            title_weight: None,
            title_source: None,
            sermon_time_ms: None,
            sermon_min_cos: None,
            title_hits: Vec::new(),
            retrieval_counts: Counts::default(),
        },
    };
    // reference rows must outlive the response (passages borrow their text)
    let ref_rows;
    let lex_rows;
    let vec_rows;
    let fused;
    let secs;
    let (mut embed_ms, mut qdrant_ms) = (0.0, 0.0);
    let mut done = false;
    if !q.is_empty()
        && strong.is_none()
        && let Some(r) = reference::fetch(db, q, trans).await?
    {
        {
            ref_rows = r;
            let (passages, hits) = reference::assemble(&ref_rows, trans)?;
            if !passages.is_empty() {
                out.route = "reference";
                out.route_reason = "Igehely → a megadott versek".into();
                out.passages = passages;
                out.hits = hits;
                done = true;
            }
        }
    }
    if !done && let Some(st) = &strong {
        lex_rows = super::occurrences::strong_occurrences(db, st, None, 10, trans).await?;
        out.route = "lexicon";
        out.route_reason =
            format!("Strong-szám ({st}) → konkordancia, a szó TF-IDF súlya szerint rendezve");
        let (passages, hits) = lexicon::assemble(&lex_rows, trans)?;
        out.passages = passages;
        out.hits = hits;
        done = true;
    }
    if !done {
        // vector: three levels x (query language + other language), weighted RRF
        if q.is_empty() {
            return Err(ApiError::bad_request("Üres keresés."));
        }
        let Some(qc) = &scfg.qdrant else {
            return Err(ApiError::unavailable(
                "A vektoros index nincs beállítva (QDRANT_URL / QDRANT_API_KEY hiányzik).",
            ));
        };
        super::timing::mark("validate+route");
        let srcs = rrf::sources(req.lang, scfg.clw);
        let kw = req.keyword.unwrap_or(scfg.keyword_weight);
        let pw = req.phrase.unwrap_or(scfg.phrase_weight);
        let t = now();
        // the keyword search (D1) runs while the query is embedded
        // the vector reads Hungarian typed without accents badly: "Jezus testverei" -> "Jézus testvérei"
        // (the hu_forms read runs beside the keyword search, before the embedding)
        let embed = async {
            let qv = if req.lang == "hu" && req.accents {
                super::accents::restore(db, q).await
            } else {
                q.to_string()
            };
            vector::embed(env, &qv).await
        };
        let (vecq, kw_hits) = futures_util::future::join(embed, async {
            if kw > 0.0 || pw > 0.0 {
                keyword::search(db, q, req.lang, trans).await
            } else {
                Ok((Vec::new(), Vec::new()))
            }
        })
        .await;
        let vecq = vecq?;
        // without verse_fts (or on a D1 error) the search falls back to the vector legs alone
        let (phrase_hits, kw_hits) = kw_hits.unwrap_or_else(|e| {
            worker::console_error!("keyword search: {}", e.message);
            (Vec::new(), Vec::new())
        });
        embed_ms = now() - t;
        super::timing::mark("embed");
        let t = now();
        // the Bible batch (text levels + titles) and the sermon search run side by side
        let (found, (sermons, sermon_ms)) = futures_util::future::join(
            vector::search(qc, &vecq, &srcs),
            vector::sermons(qc, &vecq, scfg.sermon_min_cos, now),
        )
        .await;
        let found = found?;
        qdrant_ms = now() - t;
        super::timing::mark("qdrant");
        let title_hits = titles::title_hits(&found.titles, q);
        let (title_verses, named) = title_data(db, &title_hits, trans).await?;
        let mut f = rrf::fuse(
            &found.levels,
            req.lang,
            &srcs,
            [req.verse, req.window, req.pericope],
        );
        f.add_titles(&title_hits, &title_verses);
        if pw > 0.0 {
            f.add_keywords(&phrase_hits, pw);
        }
        if kw > 0.0 {
            f.add_keywords(&kw_hits, kw);
        }
        f.sort();
        fused = f;
        if fused.sorted.is_empty() {
            return Err(ApiError::unavailable(
                "A vektoros index nem adott találatot (Qdrant hiba vagy üres válasz).",
            ));
        }
        secs = super::passages::sections(&fused.sorted, trans);
        super::timing::mark("fuse");
        vec_rows = super::passages::fetch(db, &fused, &secs, trans).await?;
        super::timing::mark("passages_fetch");
        let (passages, hits) = super::passages::assemble(&vec_rows, &fused, &secs, trans)?;
        super::timing::mark("assemble");
        out.route = "vector";
        out.route_reason = if kw > 0.0 || pw > 0.0 {
            "Hibrid keresés: vektor három szinten (vers + ablak + perikópa) + kulcsszó (BM25, pontos kifejezés), súlyozott RRF fúzióval"
        } else {
            "Vektoros keresés három szinten (vers + ablak + perikópa), súlyozott RRF fúzióval"
        }
        .into();
        out.passages = passages;
        out.hits = hits;
        out.debug.embedder = Some("Workers AI");
        out.debug.fusion_weights = Some(Weights {
            verse: req.verse,
            window: req.window,
            pericope: req.pericope,
        });
        out.debug.keyword_weight = Some(kw);
        out.debug.keyword_hits = Some(kw_hits);
        out.debug.phrase_weight = Some(pw);
        out.debug.phrase_hits = Some(phrase_hits);
        out.sermon_recommendations = sermons;
        out.named_passages = named;
        out.debug.title_weight = Some(titles::TITLE_WEIGHT);
        out.debug.title_source = (!found.titles.is_empty()).then_some("qdrant");
        out.debug.sermon_time_ms = sermon_ms;
        out.debug.sermon_min_cos = Some(scfg.sermon_min_cos);
        out.debug.title_hits = title_hits
            .iter()
            .map(|t| serde_json::json!({"kind": t.kind, "label": t.label, "cos": super::pyfmt::round_py(t.cos, 3)}))
            .collect();
        out.debug.retrieval_counts = Counts {
            verse: vector::QDRANT_LIMIT,
            window: vector::QDRANT_LIMIT,
            pericope: vector::QDRANT_LIMIT,
        };
    }
    out.total_hits = out.hits.len();
    let total = now() - t0;
    out.debug.embed_time_ms = super::pyfmt::round_py(embed_ms, 1);
    out.debug.qdrant_time_ms = super::pyfmt::round_py(qdrant_ms, 1);
    out.debug.d1_time_ms = super::pyfmt::round_py((total - embed_ms - qdrant_ms).max(0.0), 1);
    let bytes = serde_json::to_vec(&out)?;
    super::timing::mark("serialize");
    Ok(bytes)
}

#[derive(serde::Deserialize)]
struct RangeRow {
    k: f64,
    id: f64,
}

/// The title channel's D1 part, one statement: for every title hit its rk2011 verses (ranges in
/// order, duplicates removed: section_osis_list over each range) and, for the clear ("strong")
/// matches, `named_passages` in the text translation (local_api.named_passages).
async fn title_data(
    db: &D1Database,
    hits: &[titles::TitleHit],
    trans: &'static str,
) -> ApiResult<(Vec<Vec<String>>, Vec<Value>)> {
    use super::ids::{ROW, base_vid, bindable, osis_of, trans_ord};
    use worker::wasm_bindgen::JsValue;
    // (title index, 0 = rk2011 verses / 1 = text-translation range j), [lo, hi]
    let mut keys: Vec<(usize, Option<usize>)> = Vec::new();
    let mut pairs: Vec<[i64; 2]> = Vec::new();
    let mut push = |i: usize, j: Option<usize>, t: &str, s: &str, e: &str| {
        let base = trans_ord(t) * ROW;
        let (lo, hi) = (base + base_vid(s), base + base_vid(e));
        if bindable(lo).is_some() && bindable(hi).is_some() {
            keys.push((i, j));
            pairs.push([lo as i64, hi as i64]);
        }
    };
    for (i, h) in hits.iter().enumerate() {
        for (s, e) in &h.ranges {
            push(i, None, "rk2011", s, e);
        }
        if h.strong {
            for (j, (s, e)) in h.ranges.iter().enumerate() {
                push(i, Some(j), trans, s, e);
            }
        }
    }
    let mut verses: Vec<Vec<String>> = vec![Vec::new(); hits.len()];
    let mut ranges: Vec<Vec<Vec<String>>> = hits
        .iter()
        .map(|h| vec![Vec::new(); h.ranges.len()])
        .collect();
    if !pairs.is_empty() {
        let r = store::batch(
            db,
            vec![store::stmt(
                db,
                "SELECT r.key AS k, v.id AS id FROM json_each(?1) r \
                 JOIN verses v ON v.id BETWEEN r.value ->> 0 AND r.value ->> 1 ORDER BY r.key, v.id",
                &[JsValue::from_str(&serde_json::to_string(&pairs)?)],
            )?],
        )
        .await?;
        for row in store::rows::<RangeRow>(&r[0])? {
            let (i, j) = keys[row.k as usize];
            let osis = osis_of(row.id as i128);
            match j {
                None => verses[i].push(osis),
                Some(j) => ranges[i][j].push(osis),
            }
        }
    }
    for v in &mut verses {
        let mut seen = std::collections::HashSet::new();
        v.retain(|o| seen.insert(o.clone()));
    }
    let mut named = Vec::new();
    for (i, h) in hits.iter().enumerate() {
        if !h.strong {
            continue;
        }
        let name = super::data::named_passages::named_passage_name(&h.id)
            .and_then(|(hu, en)| if trans != "bsb" { hu } else { en })
            .map(str::to_string)
            .unwrap_or_else(|| h.label.clone());
        let rs: Vec<Value> = ranges[i]
            .iter()
            .filter(|ids| !ids.is_empty())
            .map(|ids| {
                let (a, b) = (&ids[0], &ids[ids.len() - 1]);
                let label = super::verse::range_label(
                    &super::verse::ref_of(a, trans),
                    &super::verse::ref_of(b, trans),
                );
                serde_json::json!({"start": a, "end": b, "verses": ids.len(), "ref": label})
            })
            .collect();
        if !rs.is_empty() {
            named.push(serde_json::json!({
                "id": h.id, "name": name, "score": super::pyfmt::round_py(h.cos, 3), "ranges": rs,
            }));
        }
    }
    Ok((verses, named))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strong_detection() {
        assert_eq!(find_strong("agapé G26"), Some("G26".into()));
        assert_eq!(find_strong("g26 love"), Some("G26".into()));
        assert_eq!(find_strong("h3068"), Some("H3068".into()));
        assert_eq!(find_strong("G123456"), None);
        assert_eq!(find_strong("xG26"), None);
        assert_eq!(find_strong("éG26"), None);
        assert_eq!(find_strong("G26x"), None);
        assert_eq!(find_strong("(G26)"), Some("G26".into()));
        assert_eq!(find_strong("G26 H1"), Some("G26".into()));
        assert_eq!(find_strong("G0026"), Some("G0026".into()));
        assert_eq!(find_strong("G"), None);
    }
}
