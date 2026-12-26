//! Route `vector` I/O (plan §3.9): Workers AI query embedding and one Qdrant batch search.
//! Errors never echo the API key or the Qdrant URL.

use serde::Deserialize;
use serde_json::json;
use worker::wasm_bindgen::JsValue;
use worker::{Env, Fetch, Headers, Method, Request, RequestInit};

use super::rrf::{LEVELS, QHit};
use super::titles::{TITLE_LIMIT, TitlePoint};
use crate::v2::error::{ApiError, ApiResult};
use serde_json::Value;

pub const MODEL: &str = "@cf/baai/bge-m3";
pub const QDRANT_LIMIT: u32 = 15;
pub const DEFAULT_COLLECTION: &str = "bible_bge_m3_1024";

pub struct QdrantConfig {
    pub url: String,
    pub key: String,
    pub collection: String,
}

fn secret_or_var(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .map(|s| s.to_string())
        .or_else(|_| env.var(name).map(|v| v.to_string()))
        .ok()
        .filter(|s| !s.is_empty())
}

/// None when QDRANT_URL or QDRANT_API_KEY is missing (Python: 503 before any work).
pub fn qdrant_config(env: &Env) -> Option<QdrantConfig> {
    Some(QdrantConfig {
        url: secret_or_var(env, "QDRANT_URL")?
            .trim_end_matches('/')
            .to_string(),
        key: secret_or_var(env, "QDRANT_API_KEY")?,
        collection: secret_or_var(env, "QDRANT_COLLECTION")
            .unwrap_or_else(|| DEFAULT_COLLECTION.into()),
    })
}

fn failed(detail: impl std::fmt::Display) -> ApiError {
    ApiError::unavailable(format!("A vektoros keresés nem sikerült: {detail}"))
}

#[derive(Deserialize)]
struct Embedding {
    data: Vec<Vec<f32>>,
}

/// `@cf/baai/bge-m3` vector of the query (f32, as Workers AI and Qdrant store it).
pub async fn embed(env: &Env, q: &str) -> ApiResult<Vec<f32>> {
    embed_many(env, &[q])
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| failed("Workers AI: empty result"))
}

/// Several texts in one Workers AI call: one vector each, in order.
pub async fn embed_many(env: &Env, texts: &[&str]) -> ApiResult<Vec<Vec<f32>>> {
    let ai = env
        .ai("AI")
        .map_err(|_| failed("Workers AI binding missing"))?;
    // only the await counts as I/O in the dev timing (the JS -> Rust conversion of 1,024 numbers
    // happens inside run() and is counted with it; it is small)
    // Workers AI now and then answers "8007: Cog prediction failed"; one more try usually works
    let mut tries = 0;
    let out: Embedding = loop {
        tries += 1;
        match crate::v2::timing::io(ai.run(MODEL, json!({ "text": texts }))).await {
            Ok(v) => break v,
            Err(_) if tries < 3 => continue,
            Err(e) => return Err(failed(format!("Workers AI: {e}"))),
        }
    };
    if out.data.len() != texts.len() {
        return Err(failed("Workers AI: wrong number of vectors"));
    }
    Ok(out.data)
}

/// One search of the batch body; `vec_json` is the query vector already formatted as JSON.
fn one_search(vec_json: &str, src: &str, lvl: &str) -> String {
    // "params": {"exact": true}: a full scan, true cosines, the same answer every time
    // (local_api QDRANT_MODE = "exact", the default since 2026-11-16)
    format!(
        "{{\"vector\":{vec_json},\"limit\":{QDRANT_LIMIT},\
         \"with_payload\":{{\"include\":[\"verse_ids\",\"heading\"]}},\"with_vector\":false,\
         \"params\":{{\"exact\":true}},\
         \"filter\":{{\"must\":[{{\"key\":\"lang\",\"match\":{{\"value\":\"{src}\"}}}},\
         {{\"key\":\"level\",\"match\":{{\"value\":\"{lvl}\"}}}}]}}}}"
    )
}

/// The title points (local_api.qdrant_titles): level = "title", 60 closest, exact.
fn title_search(vec_json: &str) -> String {
    format!(
        "{{\"vector\":{vec_json},\"limit\":{TITLE_LIMIT},\
         \"with_payload\":{{\"include\":[\"kind\",\"title_id\",\"label\",\"text\",\"lang\",\"ranges\"]}},\
         \"with_vector\":false,\"params\":{{\"exact\":true}},\
         \"filter\":{{\"must\":[{{\"key\":\"level\",\"match\":{{\"value\":\"title\"}}}}]}}}}"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn search_body_shape() {
        let v = serde_json::to_string(&[0.5f32, -0.25]).unwrap();
        let b: serde_json::Value =
            serde_json::from_str(&super::one_search(&v, "hu", "window")).unwrap();
        assert_eq!(
            b,
            serde_json::json!({"vector": [0.5, -0.25], "limit": 15,
                "with_payload": {"include": ["verse_ids", "heading"]}, "with_vector": false,
                "params": {"exact": true},
                "filter": {"must": [{"key": "lang", "match": {"value": "hu"}},
                                    {"key": "level", "match": {"value": "window"}}]}})
        );
    }
}

#[derive(Deserialize)]
struct BatchResponse {
    result: Vec<Box<serde_json::value::RawValue>>,
}

/// Text-level hits (sources x levels, Python's job order) and the title points.
pub struct Found {
    pub levels: Vec<Vec<QHit>>,
    pub titles: Vec<TitlePoint>,
}

/// One `points/search/batch` call: the searches in Python's job order (sources x levels), then the
/// title search. All-or-nothing (deviation 2): any non-200 answer fails the search.
pub async fn search(
    cfg: &QdrantConfig,
    vector: &[f32],
    srcs: &[(&'static str, f64)],
) -> ApiResult<Found> {
    // The 1,024-float vector is formatted once and spliced into each search (formatting it six
    // times through serde_json::Value was the largest CPU item of the vector route).
    let vec_json = serde_json::to_string(vector)?;
    let mut parts = Vec::with_capacity(srcs.len() * LEVELS.len());
    for (src, _) in srcs {
        for lvl in LEVELS {
            parts.push(one_search(&vec_json, src, lvl));
        }
    }
    parts.push(title_search(&vec_json));
    let n_searches = parts.len();
    let body = format!("{{\"searches\":[{}]}}", parts.join(","));
    let headers = Headers::new();
    headers.set("Content-Type", "application/json")?;
    headers.set("api-key", &cfg.key)?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(JsValue::from_str(&body)));
    let url = format!(
        "{}/collections/{}/points/search/batch",
        cfg.url, cfg.collection
    );
    let req = Request::new_with_init(&url, &init)?;
    let mut resp = crate::v2::timing::io(Fetch::Request(req).send())
        .await
        .map_err(|_| failed("Qdrant nem érhető el"))?;
    if resp.status_code() != 200 {
        return Err(failed(format!("Qdrant HTTP {}", resp.status_code())));
    }
    let text = crate::v2::timing::io(resp.text())
        .await
        .map_err(|_| failed("Qdrant válasz nem olvasható"))?;
    let parsed: BatchResponse =
        serde_json::from_str(&text).map_err(|e| failed(format!("Qdrant válasz: {e}")))?;
    if parsed.result.len() != n_searches {
        return Err(failed("Qdrant: hiányos válasz"));
    }
    let mut levels = Vec::with_capacity(n_searches - 1);
    let mut titles = Vec::new();
    for (i, r) in parsed.result.iter().enumerate() {
        if i + 1 < n_searches {
            levels.push(
                serde_json::from_str(r.get()).map_err(|e| failed(format!("Qdrant válasz: {e}")))?,
            );
        } else {
            titles =
                serde_json::from_str(r.get()).map_err(|e| failed(format!("Qdrant címek: {e}")))?;
        }
    }
    Ok(Found { levels, titles })
}

pub const SERMON_COLLECTION: &str = "sermons_bge_m3_1024";
/// Default of the SERMON_MIN_COS var (local_api: 0.65, measured; PLAN_sermons.md)
pub const SERMON_MIN_COS: f64 = 0.65;
pub const SERMON_MAX: usize = 3;

#[derive(Deserialize)]
struct SermonHit {
    score: f64,
    payload: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
struct SermonResponse {
    result: Vec<SermonHit>,
}

/// local_api.sermon_recommendations: sermons with a chunk at least SERMON_MIN_COS close, best chunk
/// per sermon, closest first. Never fails the search: any error gives an empty list (and no
/// sermon time). Returns (recommendations, sermon_time_ms when the request was answered).
pub async fn sermons(
    cfg: &QdrantConfig,
    vector: &[f32],
    min_cos: f64,
    now: fn() -> f64,
) -> (Vec<Value>, Option<f64>) {
    if !(0.0 < min_cos && min_cos <= 1.0) {
        return (Vec::new(), None);
    }
    let t = now();
    let run = async {
        let vec_json = serde_json::to_string(vector).ok()?;
        let body = format!(
            "{{\"vector\":{vec_json},\"limit\":30,\"with_payload\":true,\"score_threshold\":{},\
             \"params\":{{\"hnsw_ef\":256,\"quantization\":{{\"rescore\":true,\"oversampling\":3.0}}}}}}",
            min_cos - 0.05
        );
        let headers = Headers::new();
        headers.set("Content-Type", "application/json").ok()?;
        headers.set("api-key", &cfg.key).ok()?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(JsValue::from_str(&body)));
        let url = format!("{}/collections/{SERMON_COLLECTION}/points/search", cfg.url);
        let req = Request::new_with_init(&url, &init).ok()?;
        let mut resp = crate::v2::timing::io(Fetch::Request(req).send())
            .await
            .ok()?;
        let status = resp.status_code();
        let text = crate::v2::timing::io(resp.text()).await.ok()?;
        Some((status, text))
    };
    let Some((status, text)) = run.await else {
        return (Vec::new(), None);
    };
    let ms = crate::v2::pyfmt::round_py(now() - t, 1);
    let mut hits = if status == 200 {
        serde_json::from_str::<SermonResponse>(&text)
            .map(|r| r.result)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    // Qdrant applies score_threshold to the int8 estimate before re-scoring: the bar again here
    hits.retain(|h| h.score >= min_cos);
    (sermon_recs(hits), Some(ms))
}

fn sermon_recs(hits: Vec<SermonHit>) -> Vec<Value> {
    let mut out: Vec<serde_json::Map<String, Value>> = Vec::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for h in hits {
        let p = &h.payload;
        let id = p
            .get("sermon_id")
            .map(|v| v.to_string())
            .unwrap_or_default();
        if let Some(&i) = seen.get(&id) {
            let n = out[i]
                .get("matching_chunks")
                .and_then(Value::as_i64)
                .unwrap_or(1)
                + 1;
            out[i].insert("matching_chunks".into(), Value::from(n));
            continue;
        }
        if out.len() >= SERMON_MAX {
            continue;
        }
        let g = |k: &str| p.get(k).cloned().unwrap_or(Value::Null);
        let refs = match p.get("bible_references") {
            Some(v) if crate::v2::verse_words::truthy(v) => v.clone(),
            _ => Value::Array(Vec::new()),
        };
        let mut rec = serde_json::Map::new();
        rec.insert("sermon_id".into(), g("sermon_id"));
        rec.insert("author".into(), g("author"));
        rec.insert("title".into(), g("title"));
        rec.insert("date".into(), g("date"));
        rec.insert("url".into(), g("url"));
        rec.insert("lang".into(), g("lang"));
        rec.insert("series".into(), g("series"));
        rec.insert("bible_references".into(), refs);
        rec.insert(
            "machine_translated".into(),
            Value::Bool(
                p.get("machine_translated")
                    .is_some_and(crate::v2::verse_words::truthy),
            ),
        );
        rec.insert("snippet".into(), g("text"));
        rec.insert("chunk".into(), g("chunk"));
        rec.insert("chunks_in_sermon".into(), g("chunks_in_sermon"));
        rec.insert(
            "score".into(),
            Value::from(crate::v2::pyfmt::round_py(h.score, 3)),
        );
        rec.insert("matching_chunks".into(), Value::from(1));
        seen.insert(id, out.len());
        out.push(rec);
    }
    out.into_iter().map(Value::Object).collect()
}
