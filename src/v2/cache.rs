//! Edge cache for v2 GET responses (plan §10): Cache API (`caches.default`), key = request URL plus
//! `DATA_VERSION`, switch `GET_CACHE=on|off` (anything but `on` is off). Every v2 response carries
//! `x-v2-cache: hit | miss | off`. Only 200 responses are stored.

use worker::{Cache, Context, Response, Result};

pub const HEADER: &str = "x-v2-cache";
pub const MAX_AGE: &str = "public, max-age=86400";

/// Cache key URL: the request URL with `DATA_VERSION` appended as a query parameter, so bumping the
/// version after a data load makes old entries unreachable.
pub fn key_url(url: &str, data_version: &str) -> String {
    let base = url.split('#').next().unwrap_or(url);
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}__dv={}", urlencoding::encode(data_version))
}

/// Body + status + content type of a response, as a fresh (mutable) response.
async fn rebuild(mut r: Response) -> Result<Response> {
    let status = r.status_code();
    let ctype = r.headers().get("Content-Type")?;
    let body = r.bytes().await?;
    let mut out = Response::from_bytes(body)?.with_status(status);
    if let Some(ct) = ctype {
        out.headers_mut().set("Content-Type", &ct)?;
    }
    Ok(out)
}

pub async fn lookup(key: &str) -> Result<Option<Response>> {
    match Cache::default().get(key, false).await? {
        Some(r) => {
            let mut out = rebuild(r).await?;
            out.headers_mut().set("Cache-Control", MAX_AGE)?;
            out.headers_mut().set(HEADER, "hit")?;
            Ok(Some(out))
        }
        None => Ok(None),
    }
}

/// Marks a computed response as `miss` and stores a copy (after the response is sent) when it is a
/// 200; anything else is `off` and not stored.
pub fn store(ctx: &Context, key: String, mut resp: Response) -> Result<Response> {
    let no_store = resp
        .headers()
        .get("Cache-Control")?
        .is_some_and(|v| v.contains("no-store"));
    if resp.status_code() != 200 || no_store {
        resp.headers_mut().set(HEADER, "off")?;
        return Ok(resp);
    }
    resp.headers_mut().set("Cache-Control", MAX_AGE)?;
    resp.headers_mut().set(HEADER, "miss")?;
    let copy = resp.cloned()?;
    ctx.wait_until(async move {
        if let Err(e) = Cache::default().put(key.as_str(), copy).await {
            worker::console_error!("v2 cache put failed: {e}");
        }
    });
    Ok(resp)
}

/// Synthetic GET key for a search (Cache API stores GETs only): sha256 of the canonical JSON.
pub fn search_key_url(canonical: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(canonical.to_string().as_bytes());
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    format!("https://api.nyiregyhazimetodista.hu/__cache/v2/search/{hex}")
}

/// A cached search: the stored body with the embed / Qdrant / D1 timings set to 0 (no such work
/// was done for this request), `x-v2-cache: hit`.
pub async fn lookup_search(key: &str) -> Result<Option<Response>> {
    let Some(mut r) = Cache::default().get(key, false).await? else {
        return Ok(None);
    };
    let body = r.bytes().await?;
    let mut v: serde_json::Value =
        serde_json::from_slice(&body).map_err(|e| worker::Error::RustError(e.to_string()))?;
    if let Some(d) = v.get_mut("debug").and_then(|d| d.as_object_mut()) {
        for k in ["embed_time_ms", "qdrant_time_ms", "d1_time_ms"] {
            d.insert(k.into(), serde_json::Value::from(0));
        }
    }
    let mut out = Response::from_bytes(
        serde_json::to_vec(&v).map_err(|e| worker::Error::RustError(e.to_string()))?,
    )?;
    out.headers_mut()
        .set("Content-Type", "application/json; charset=utf-8")?;
    out.headers_mut().set(HEADER, "hit")?;
    Ok(Some(out))
}

/// Stores a 200 search answer for `ttl` seconds (the copy carries max-age for the Cache API; the
/// response to the browser gets no-store from the caller).
pub fn store_search(ctx: &Context, key: String, mut resp: Response, ttl: u32) -> Result<Response> {
    if resp.status_code() != 200 {
        resp.headers_mut().set(HEADER, "off")?;
        return Ok(resp);
    }
    resp.headers_mut().set(HEADER, "miss")?;
    let mut copy = resp.cloned()?;
    copy.headers_mut()
        .set("Cache-Control", &format!("public, max-age={ttl}"))?;
    ctx.wait_until(async move {
        if let Err(e) = Cache::default().put(key.as_str(), copy).await {
            worker::console_error!("v2 search cache put failed: {e}");
        }
    });
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_keys() {
        let a = search_key_url(&serde_json::json!({"q": "szeretet", "lang": "hu"}));
        let b = search_key_url(&serde_json::json!({"lang": "hu", "q": "szeretet"}));
        assert_eq!(a, b);
        assert!(
            a.starts_with("https://api.nyiregyhazimetodista.hu/__cache/v2/search/")
                && a.len() == 54 + 64
        );
        assert_ne!(
            a,
            search_key_url(&serde_json::json!({"q": "szeretet", "lang": "en"}))
        );
    }

    #[test]
    fn keys() {
        assert_eq!(
            key_url("https://a.b/v2/books", "dev"),
            "https://a.b/v2/books?__dv=dev"
        );
        assert_eq!(
            key_url("https://a.b/v2/read/John?translation=bsb#x", "2026-11-14"),
            "https://a.b/v2/read/John?translation=bsb&__dv=2026-11-14"
        );
    }
}
