//! v2 API (port of bible-research/scripts/local_api.py, plan docs/design/v2-port.md).
//!
//! `handle()` is called from `main` for every path under `/v2/`; CORS headers are added by `main`.
//! The pure modules (books, ids, pyfmt, query, validate, data, ...) do not use the `worker` crate,
//! so the logic can move to a non-Worker server unchanged (plan §11); only this file, `cache`,
//! `lists` and `store` touch Worker APIs.

pub mod accents;
pub mod books;
pub mod cache;
pub mod context;
pub mod definition;
pub mod entities;
#[allow(dead_code)]
#[rustfmt::skip]
pub mod data;
pub mod error;
pub mod fold;
pub mod graph;
pub mod graph_names;
pub mod headings;
pub mod hungarian;
pub mod ids;
pub mod lists;
pub mod mcp;
pub mod morph;
pub mod names;
pub mod occurrences;
pub mod passages;
pub mod pyfmt;
pub mod query;
pub mod read;
pub mod reference;
pub mod related;
pub mod search;
pub mod store;
pub mod timing;
pub mod validate;
pub mod verse;
pub mod verse_words;
pub mod words;

use serde::Serialize;
use worker::{Context, Env, Method, Request, Response, Result};

use error::{ApiError, ApiResult};
use validate::Allowlist;

pub const DB_BINDING: &str = "BIBLE_V2";

/// Per-request configuration from Worker vars. Switches fail closed (anything but "on" is off).
pub struct Config {
    pub allow: Allowlist,
    pub get_cache: bool,
    pub search_cache: bool,
    pub search_cache_ttl: u32,
    pub data_version: String,
    /// Dev-only `x-v2-timing` header (V2_TIMING=on): handler wall time minus time awaiting D1 /
    /// cache, a local stand-in for `cpuTime` (workerd's clocks advance during compute locally).
    pub timing: bool,
}

fn var(env: &Env, name: &str) -> Option<String> {
    env.var(name).ok().map(|v| v.to_string())
}

impl Config {
    pub fn from_env(env: &Env) -> Self {
        Config {
            allow: Allowlist::parse(
                &var(env, "V2_TRANSLATIONS")
                    .unwrap_or_else(|| validate::DEFAULT_TRANSLATIONS.into()),
            ),
            get_cache: var(env, "GET_CACHE").as_deref() == Some("on"),
            search_cache: var(env, "SEARCH_CACHE").as_deref() == Some("on"),
            search_cache_ttl: var(env, "SEARCH_CACHE_TTL")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(86_400),
            data_version: var(env, "DATA_VERSION").unwrap_or_else(|| "dev".into()),
            timing: var(env, "V2_TIMING").as_deref() == Some("on"),
        }
    }
}

/// GET routes, matched in the order of Python's `do_GET`.
#[derive(Debug, PartialEq)]
pub enum Route {
    Read {
        book: String,
        chapter: Option<String>,
    },
    Translations,
    Books,
    EvalQuestions,
    Word(String),
    Occurrences(String),
    Context(String),
    VerseWords(String),
    Related,
    Names,
    Entity(String),
}

fn is_alnum(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn is_osis_chars(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
}

impl Route {
    pub fn parse(path: &str) -> Option<Route> {
        if let Some(rest) = path.strip_prefix("/v2/read/") {
            let (book, ch) = match rest.split_once('/') {
                Some((b, c)) => (b, Some(c)),
                None => (rest, None),
            };
            if is_alnum(book)
                && ch.is_none_or(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit()))
            {
                return Some(Route::Read {
                    book: book.into(),
                    chapter: ch.map(Into::into),
                });
            }
        }
        match path {
            "/v2/translations" => return Some(Route::Translations),
            "/v2/books" => return Some(Route::Books),
            "/v2/eval/questions" => return Some(Route::EvalQuestions),
            _ => {}
        }
        if let Some(rest) = path.strip_prefix("/v2/words/") {
            if is_alnum(rest) {
                return Some(Route::Word(rest.into()));
            }
            if let Some(s) = rest.strip_suffix("/occurrences")
                && is_alnum(s)
            {
                return Some(Route::Occurrences(s.into()));
            }
        }
        if let Some(rest) = path.strip_prefix("/v2/verses/") {
            if let Some(o) = rest.strip_suffix("/context")
                && is_osis_chars(o)
            {
                return Some(Route::Context(o.into()));
            }
            if let Some(o) = rest.strip_suffix("/words")
                && is_osis_chars(o)
            {
                return Some(Route::VerseWords(o.into()));
            }
        }
        match path {
            "/v2/related" => return Some(Route::Related),
            "/v2/names" => return Some(Route::Names),
            _ => {}
        }
        if let Some(rest) = path.strip_prefix("/v2/entities/")
            && !rest.is_empty()
        {
            return Some(Route::Entity(query::unquote(rest)));
        }
        None
    }

    fn takes_translation(&self) -> bool {
        matches!(
            self,
            Route::Read { .. }
                | Route::Occurrences(_)
                | Route::Context(_)
                | Route::VerseWords(_)
                | Route::Related
                | Route::Names
                | Route::Entity(_)
        )
    }
}

/// JSON body with Python's content type.
pub fn json_response<T: Serialize + ?Sized>(status: u16, value: &T) -> Result<Response> {
    let body = serde_json::to_vec(value).map_err(|e| worker::Error::RustError(e.to_string()))?;
    let mut r = Response::from_bytes(body)?.with_status(status);
    r.headers_mut()
        .set("Content-Type", "application/json; charset=utf-8")?;
    Ok(r)
}

/// 200 with an already serialised JSON body.
pub fn bytes_response(body: Vec<u8>) -> Result<Response> {
    let mut r = Response::from_bytes(body)?;
    r.headers_mut()
        .set("Content-Type", "application/json; charset=utf-8")?;
    Ok(r)
}

fn error_response(e: &ApiError) -> Result<Response> {
    json_response(e.status, &serde_json::json!({ "error": e.message }))
}

/// Entry point for `/v2/*`.
pub async fn handle(mut req: Request, env: Env, ctx: &Context) -> Result<Response> {
    let cfg = Config::from_env(&env);
    let t0 = timing::start();
    let mut resp = match req.method() {
        _ if req.path() == mcp::PATH => mcp_handle(&mut req, &env, &cfg, ctx).await?,
        Method::Get => get(&req, &env, &cfg, ctx).await?,
        Method::Post => {
            let r = match req.path().as_str() {
                "/v2/search" => post_search(&mut req, &env, &cfg, ctx).await,
                _ => Err(ApiError::endpoint_not_found()),
            };
            let mut r = match r {
                Ok(r) => r,
                Err(e) => error_response(&e)?,
            };
            // the browser must not cache POST answers itself (plan §10)
            r.headers_mut().set("Cache-Control", "no-store")?;
            r
        }
        _ => error_response(&ApiError::new(501, "Unsupported method"))?,
    };
    if resp.headers().get(cache::HEADER)?.is_none() {
        resp.headers_mut().set(cache::HEADER, "off")?;
    }
    if cfg.timing {
        resp.headers_mut().set("x-v2-timing", &timing::header(t0))?;
    }
    Ok(resp)
}

/// `/v2/mcp` (docs/design/mcp-server.md): POST only, one JSON-RPC message per request, JSON answers. A tool call
/// runs the existing GET / search handler in-process on the public URL, so validation, allowlists
/// and both caches (keys included) are the same as for the website.
async fn mcp_handle(req: &mut Request, env: &Env, cfg: &Config, ctx: &Context) -> Result<Response> {
    if req.method() != Method::Post {
        let mut r = json_response(
            405,
            &serde_json::json!({"error": "POST JSON-RPC messages to this endpoint"}),
        )?;
        r.headers_mut().set("Allow", "POST, OPTIONS")?;
        return Ok(r);
    }
    let body = req.bytes().await?;
    let mut resp = match mcp::handle_message(&body) {
        mcp::Step::Accepted => Response::empty()?.with_status(202),
        mcp::Step::Reply(v) => json_response(200, &v)?,
        mcp::Step::Call {
            id,
            tool,
            args,
            call,
        } => {
            let mut url = req.url()?;
            let mut inner = match call {
                mcp::ApiCall::Get { path, query } => {
                    url.set_path(&path);
                    url.set_query(Some(query.as_str()).filter(|q| !q.is_empty()));
                    get(&Request::new(url.as_str(), Method::Get)?, env, cfg, ctx).await?
                }
                mcp::ApiCall::Search { body } => {
                    url.set_path("/v2/search");
                    url.set_query(None);
                    let mut init = worker::RequestInit::new();
                    init.with_method(Method::Post).with_body(Some(
                        worker::wasm_bindgen::JsValue::from_str(&body.to_string()),
                    ));
                    let mut r = Request::new_with_init(url.as_str(), &init)?;
                    match post_search(&mut r, env, cfg, ctx).await {
                        Ok(r) => r,
                        Err(e) => error_response(&e)?,
                    }
                }
            };
            let status = inner.status_code();
            let bytes = inner.bytes().await?;
            match mcp::first(&id, &tool, &args, status, &bytes) {
                mcp::First::Reply(v) => json_response(200, &v)?,
                mcp::First::Pending(p) => {
                    // chapter reads for `orig` / the asked translation (GETs, cached like the site's)
                    let mut results = Vec::with_capacity(p.calls.len());
                    for c in &p.calls {
                        let mcp::ApiCall::Get { path, query } = c else {
                            continue;
                        };
                        let mut u = req.url()?;
                        u.set_path(path);
                        u.set_query(Some(query.as_str()).filter(|q| !q.is_empty()));
                        let mut r =
                            get(&Request::new(u.as_str(), Method::Get)?, env, cfg, ctx).await?;
                        results.push((r.status_code(), r.bytes().await?));
                    }
                    json_response(200, &mcp::complete(p, results))?
                }
            }
        }
    };
    resp.headers_mut().set("Cache-Control", "no-store")?;
    Ok(resp)
}

/// `POST /v2/search`: validation first (before any D1, AI or Qdrant call), then the routes.
async fn post_search(
    req: &mut Request,
    env: &Env,
    cfg: &Config,
    ctx: &Context,
) -> ApiResult<Response> {
    let body = req.bytes().await?;
    let sreq = validate::search_body(&body)?;
    let scfg = search::SearchConfig {
        clw: var(env, "CROSS_LANG_WEIGHT")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0.75),
        qdrant: search::vector::qdrant_config(env),
        sermon_min_cos: var(env, "SERMON_MIN_COS")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(search::vector::SERMON_MIN_COS),
        keyword_weight: var(env, "KEYWORD_WEIGHT")
            .and_then(|v| v.trim().parse().ok())
            .filter(|w: &f64| w.is_finite() && *w >= 0.0)
            .unwrap_or(search::keyword::WEIGHT),
        phrase_weight: var(env, "PHRASE_WEIGHT")
            .and_then(|v| v.trim().parse().ok())
            .filter(|w: &f64| w.is_finite() && *w >= 0.0)
            .unwrap_or(search::keyword::PHRASE_WEIGHT),
    };
    // search cache (SEARCH_CACHE=on): the key covers everything that changes the answer
    let key = cfg.search_cache.then(|| {
        cache::search_key_url(&serde_json::json!({
            "q": sreq.q, "lang": sreq.lang, "w": [sreq.verse, sreq.window, sreq.pericope],
            "kw": sreq.keyword.unwrap_or(scfg.keyword_weight),
            "pw": sreq.phrase.unwrap_or(scfg.phrase_weight), "fts": 1, "acc": sreq.accents,
            "clw": scfg.clw, "sermon_min_cos": scfg.sermon_min_cos, "collection": scfg.qdrant.as_ref().map(|c| c.collection.as_str()),
            "model": search::vector::MODEL, "limit": search::vector::QDRANT_LIMIT, "dv": cfg.data_version,
        }))
    });
    if let Some(k) = &key
        && let Some(hit) = timing::io(cache::lookup_search(k)).await?
    {
        return Ok(hit);
    }
    let out = search::search(env, &db(env)?, &sreq, &scfg, timing::now).await?;
    let resp = bytes_response(out)?;
    Ok(match key {
        Some(k) => cache::store_search(ctx, k, resp, cfg.search_cache_ttl)?,
        None => resp,
    })
}

async fn get(req: &Request, env: &Env, cfg: &Config, ctx: &Context) -> Result<Response> {
    let url = req.url()?;
    let raw_query = url.query().unwrap_or("");
    let Some(route) = Route::parse(url.path()) else {
        return error_response(&ApiError::endpoint_not_found());
    };
    // Validation first: invalid input never reaches D1 or the cache.
    let trans = if route.takes_translation() {
        match validate::translation(raw_query, &cfg.allow) {
            Ok(t) => t,
            Err(e) => return error_response(&e),
        }
    } else {
        String::new()
    };
    let key = cfg
        .get_cache
        .then(|| cache::key_url(url.as_str(), &cfg.data_version));
    if let Some(k) = &key
        && let Some(hit) = timing::io(cache::lookup(k)).await?
    {
        return Ok(hit);
    }
    let resp = match compute(&route, raw_query, &trans, env, cfg).await {
        Ok(r) => r,
        Err(e) => error_response(&e)?,
    };
    match key {
        Some(k) => cache::store(ctx, k, resp),
        None => Ok(resp),
    }
}

fn db(env: &Env) -> ApiResult<worker::D1Database> {
    Ok(env.d1(DB_BINDING)?)
}

async fn compute(
    route: &Route,
    raw_query: &str,
    trans: &str,
    env: &Env,
    cfg: &Config,
) -> ApiResult<Response> {
    let ok = |r: Result<Response>| r.map_err(ApiError::from);
    match route {
        Route::Translations => ok(json_response(
            200,
            &lists::translations(&db(env)?, &cfg.allow).await?,
        )),
        Route::Books => ok(json_response(200, &lists::books())),
        Route::EvalQuestions => ok(json_response(200, &lists::eval_questions(&db(env)?).await?)),
        Route::Read {
            book,
            chapter: None,
        } => ok(bytes_response(read::book(&db(env)?, book, trans).await?)),
        Route::Read {
            book,
            chapter: Some(c),
        } => ok(bytes_response(
            read::chapter(&db(env)?, book, c, trans).await?,
        )),
        Route::Word(strong) => ok(bytes_response(
            words::get(&db(env)?, strong, raw_query, &cfg.allow).await?,
        )),
        Route::Occurrences(strong) => ok(bytes_response(
            occurrences::get(&db(env)?, strong, raw_query, trans).await?,
        )),
        Route::Context(osis) => ok(bytes_response(
            context::get(&db(env)?, osis, raw_query, trans).await?,
        )),
        Route::VerseWords(osis) => ok(bytes_response(
            verse_words::get(&db(env)?, osis, trans).await?,
        )),
        Route::Related => ok(bytes_response(
            related::get(&db(env)?, graph::config(env).as_ref(), raw_query, trans).await?,
        )),
        Route::Entity(id) => ok(bytes_response(
            entities::get(&db(env)?, graph::config(env).as_ref(), id, raw_query, trans).await?,
        )),
        Route::Names => {
            let (body, cacheable) = graph_names::get(
                env,
                &db(env)?,
                graph::config(env).as_ref(),
                raw_query,
                trans,
            )
            .await?;
            let mut r = bytes_response(body)?;
            if !cacheable {
                // Workers AI failed: the router verdict and suggestions are missing; do not keep that
                r.headers_mut().set("Cache-Control", "no-store")?;
            }
            Ok(r)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_match_python_regexes() {
        let r = |p: &str| Route::parse(p);
        assert_eq!(
            r("/v2/read/John"),
            Some(Route::Read {
                book: "John".into(),
                chapter: None
            })
        );
        assert_eq!(
            r("/v2/read/John/3"),
            Some(Route::Read {
                book: "John".into(),
                chapter: Some("3".into())
            })
        );
        assert_eq!(r("/v2/read/John/"), None);
        assert_eq!(r("/v2/read/John/3a"), None);
        assert_eq!(r("/v2/read/Jo-hn"), None);
        assert_eq!(r("/v2/translations"), Some(Route::Translations));
        assert_eq!(r("/v2/translations/"), None);
        assert_eq!(r("/v2/words/G26"), Some(Route::Word("G26".into())));
        assert_eq!(
            r("/v2/words/G26/occurrences"),
            Some(Route::Occurrences("G26".into()))
        );
        assert_eq!(r("/v2/words//occurrences"), None);
        assert_eq!(
            r("/v2/verses/John.3.16/context"),
            Some(Route::Context("John.3.16".into()))
        );
        assert_eq!(
            r("/v2/verses/John.3.16/words"),
            Some(Route::VerseWords("John.3.16".into()))
        );
        assert_eq!(r("/v2/verses/John 3/words"), None);
        assert_eq!(r("/v2/nope"), None);
    }
}
