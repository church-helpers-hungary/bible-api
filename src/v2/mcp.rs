//! MCP server (docs/design/mcp-server.md, M18a): `POST /v2/mcp`, Streamable HTTP, stateless, JSON answers.
//!
//! Pure module (no `worker` imports): JSON-RPC parsing, the tool list, the mapping of a tool call
//! to one v2 route (`plan`), and the shaping of that route's JSON into a compact tool result
//! (`finish`). `mod.rs` runs the planned call through the existing handlers, so validation, the
//! allowlists and both caches are reused unchanged.

use serde_json::{Map, Value, json};

/// Supported protocol versions, newest first. The client's version is echoed when listed here.
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
/// Default translation of the tools (plan §8.1: same as the website).
pub const DEFAULT_TRANSLATION: &str = "rk2011";
/// Cut for long texts (definitions, dictionary articles).
const CLIP: usize = 700;
/// Endpoint path.
pub const PATH: &str = "/v2/mcp";
const SERVER_NAME: &str = "nyiregyhazimetodista-bible";

/// Translation names for the `sources` lines (`/v2/translations`; licences are not shown).
const TRANSLATIONS: [(&str, &str); 10] = [
    ("karoli1908", "Károli Gáspár (1908)"),
    ("rk2011", "Revideált Károli (2011)"),
    ("kjv", "King James Version"),
    ("bsb", "Berean Standard Bible"),
    ("sblgnt", "SBL Greek New Testament / TAGNT"),
    ("wlc", "Westminster Leningrad Codex / TAHOT"),
    ("uf", "Újfordítású Biblia (1990)"),
    ("ruf", "Revideált Új Fordítás (2014)"),
    ("knb", "Káldi-Neovulgata Biblia"),
    ("efo", "Biblia: Egyszerű fordítás (2012)"),
];
/// Original-language chapters fetched per call at most (`original`, `translation` on search).
const MAX_EXTRA_CHAPTERS: usize = 6;
const SRC_WORDS: &str = "Original-language words: STEPBible TAGNT / TAHOT (CC BY 4.0); word alignment: nyiregyhazimetodista.hu bible-research";
const SRC_XREF: &str = "OpenBible.info cross references (CC BY 4.0)";
const SRC_NAMES: &str = "People and places: STEPBible TIPNR (CC BY 4.0); events: Theographic Bible Metadata (CC BY-SA 4.0)";
const SRC_LEXICON: &str =
    "Lexicon: STEPBible (CC BY 4.0); dictionary articles as named in each description's note";

/// The v2 call a tool makes.
#[derive(Debug, Clone, PartialEq)]
pub enum ApiCall {
    /// path under `/v2/...` and the raw query string (already encoded)
    Get { path: String, query: String },
    /// `POST /v2/search` body
    Search { body: Value },
}

/// What `mod.rs` has to do with one incoming message.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// send this JSON-RPC response
    Reply(Value),
    /// notification or response from the client: 202, no body
    Accepted,
    /// run the call, then `finish(id, tool, args, status, body)`
    Call {
        id: Value,
        tool: String,
        args: Map<String, Value>,
        call: ApiCall,
    },
}

fn rpc_result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: &Value, code: i64, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

/// A tool result: compact JSON text, or an error the model can read and correct.
fn tool_text(id: &Value, v: &Value, is_error: bool) -> Value {
    let text = match v {
        Value::String(s) => s.clone(),
        _ => serde_json::to_string(v).unwrap_or_default(),
    };
    rpc_result(
        id,
        json!({"content": [{"type": "text", "text": text}], "isError": is_error}),
    )
}

/// Parse one HTTP body and decide what to do.
pub fn handle_message(body: &[u8]) -> Step {
    let msg: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => return Step::Reply(rpc_error(&Value::Null, -32700, format!("Parse error: {e}"))),
    };
    let Value::Object(obj) = msg else {
        // batches were removed in 2025-06-18; anything else is not a message
        return Step::Reply(rpc_error(
            &Value::Null,
            -32600,
            "Invalid Request: one JSON-RPC object per POST (no batches)",
        ));
    };
    let method = obj.get("method").and_then(Value::as_str);
    let id = obj.get("id").cloned();
    let (Some(method), Some(id)) = (method, id) else {
        // notifications (no id) and client responses (no method) need no answer
        return if method.is_some() || obj.contains_key("result") || obj.contains_key("error") {
            Step::Accepted
        } else {
            Step::Reply(rpc_error(&Value::Null, -32600, "Invalid Request"))
        };
    };
    let params = obj.get("params").cloned().unwrap_or(json!({}));
    match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|v| PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            Step::Reply(rpc_result(
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": SERVER_NAME, "title": "Bible research (nyiregyhazimetodista.hu)", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS,
                }),
            ))
        }
        "ping" => Step::Reply(rpc_result(&id, json!({}))),
        "tools/list" => Step::Reply(rpc_result(&id, json!({"tools": tools()}))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Step::Reply(rpc_error(&id, -32602, "Missing tool name"));
            };
            let args = match params.get("arguments") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(m)) => m.clone(),
                Some(_) => {
                    return Step::Reply(rpc_error(&id, -32602, "arguments must be an object"));
                }
            };
            match plan(name, &args) {
                Ok(call) => Step::Call {
                    id,
                    tool: name.to_string(),
                    args,
                    call,
                },
                Err(PlanError::UnknownTool) => {
                    Step::Reply(rpc_error(&id, -32602, format!("Unknown tool: {name}")))
                }
                // bad argument values go back to the model as a tool error it can fix
                Err(PlanError::Args(m)) => Step::Reply(tool_text(&id, &Value::String(m), true)),
            }
        }
        _ => Step::Reply(rpc_error(
            &id,
            -32601,
            format!("Method not found: {method}"),
        )),
    }
}

const INSTRUCTIONS: &str = "Bible search and study tools over Hungarian (rk2011 default, karoli1908, uf, ruf, knb, efo), English (kjv, bsb), Greek (sblgnt) and Hebrew (wlc) texts, word alignment to Strong's numbers, a lexicon, cross-references and a people/places graph. Verses use OSIS ids (John.3.16, Gen.1.1, 1Cor.13.4). Start with `search` for a question or theme, `get_passage` for a known reference, `word_study` for a Strong's number, `lookup_names` for people, places and family questions. Pick the text with `translation` on any tool (also on search); `get_passage` adds the Greek (NT) or Hebrew (OT) original of every verse as `orig`, search and get_cross_references do with `original: true`. Error messages from the API are in Hungarian. Every answer lists its sources in `sources`.";

// ---- tool definitions ---------------------------------------------------------------------

fn s(desc: &str) -> Value {
    json!({"type": "string", "description": desc})
}

fn tool(name: &str, title: &str, desc: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": desc,
        "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false},
        "annotations": {"title": title, "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false},
    })
}

const TRANS_DESC: &str = "Translation id: rk2011 (default), karoli1908, uf, ruf, knb, efo (Hungarian), kjv, bsb (English), sblgnt (Greek NT), wlc (Hebrew OT).";

pub fn tools() -> Vec<Value> {
    let trans = s(TRANS_DESC);
    let osis = s("OSIS verse id, e.g. John.3.16, Gen.1.1, 1Cor.13.4, Ps.23.1");
    vec![
        tool(
            "search",
            "Search the Bible",
            "Hybrid semantic + keyword search over the Bible for a question, theme or phrase, in Hungarian or English (e.g. \"ne aggódjatok a holnap miatt\", \"love your enemies\"). Also accepts a reference (\"Jn 3,16-18\") or a Strong's number. Returns ranked passages with the matching verses marked hit, curated named passages and related Hungarian sermons. Hungarian queries are answered from rk2011, English ones from bsb, unless `translation` is given.",
            json!({
                "query": s("The question, theme, phrase, reference or Strong's number"),
                "lang": {"type": "string", "enum": ["hu", "en"], "description": "Language of the query (default hu)"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 10, "description": "Passages to return (default 5)"},
                "translation": s("Text of the passages in this translation instead of rk2011 (hu) / bsb (en): karoli1908, rk2011, uf, ruf, knb, efo, kjv, bsb, sblgnt, wlc"),
                "original": {"type": "boolean", "description": "Add the Greek/Hebrew original of each verse as `orig` (default false)"},
            }),
            &["query"],
        ),
        tool(
            "get_passage",
            "Get a passage",
            "The text of a verse, its surroundings, or a whole chapter, with the Greek/Hebrew original of each verse. `reference` is an OSIS verse (John.3.16), an OSIS chapter (John.3) or a free reference in Hungarian or English (\"Jn 3,16-18\", \"1Kor 13\", \"Romans 8:28-30\").",
            json!({
                "reference": s("OSIS verse or chapter id, or a free reference"),
                "translation": trans,
                "scope": {"type": "string", "enum": ["verse", "window", "pericope"], "description": "For an OSIS verse: the verse alone, with its neighbours (window, default) or the whole section (pericope)"},
                "lang": {"type": "string", "enum": ["hu", "en"], "description": "Language of a free reference (default hu)"},
                "original": {"type": "boolean", "description": "Add the Greek (NT) / Hebrew (OT) original of each verse as `orig` (default true)"},
            }),
            &["reference"],
        ),
        tool(
            "get_interlinear",
            "Interlinear verse",
            "A verse word by word: each translated word with the Greek/Hebrew word it renders (Strong's number, lemma, transliteration, original surface form, gloss, morphology) and the person/place entity it names.",
            json!({"osis": osis, "translation": trans}),
            &["osis"],
        ),
        tool(
            "word_study",
            "Word study",
            "A Greek or Hebrew word by Strong's number (G26 = agapē, H2617 = hesed): lemma, transliteration, Hungarian and English glosses and definitions, dictionary articles, how translations render it, Hebrew<->Greek equivalents, occurrence counts by book. Pass `osis` to also get its use in that verse. Strong's numbers have no leading zeros.",
            json!({"strong": s("Strong's number, e.g. G26, H2617"), "osis": s("Optional OSIS verse id where the word occurs")}),
            &["strong"],
        ),
        tool(
            "word_occurrences",
            "Word occurrences",
            "Up to 20 verses using a Strong's number in the given translation. With `like_osis`, ranked by how similar each verse is to that verse's use of the word; otherwise by the word's weight in the verse.",
            json!({"strong": s("Strong's number, e.g. G26"), "like_osis": s("Optional OSIS verse id to rank by similarity to"), "translation": trans}),
            &["strong"],
        ),
        tool(
            "get_cross_references",
            "Cross-references",
            "Passages linked to one or more verses by OpenBible.info's crowd-voted cross-references, ranked by votes, with their text.",
            json!({
                "osis": s("One OSIS verse id or a comma list (John.3.16,John.3.17)"),
                "limit": {"type": "integer", "minimum": 1, "maximum": 20, "description": "Default 5"},
                "translation": trans,
                "original": {"type": "boolean", "description": "Add the Greek/Hebrew original of each verse as `orig` (default false)"},
            }),
            &["osis"],
        ),
        tool(
            "lookup_names",
            "Look up people and places",
            "Finds the people, places and groups a question names and who/what each can be (e.g. several Jakab/James). When the question asks for it, also the graph's exact answer: relatives (\"Dávid fiai\"), how two people are related with the family path (\"hogyan rokona Ruth Dávidnak\"), or the verses naming two people together. Questions in Hungarian work best. Use the returned ids with get_entity.",
            json!({"query": s("The question or name(s)"), "translation": trans}),
            &["query"],
        ),
        tool(
            "get_entity",
            "Person / place details",
            "A person, place, event or group by id (from lookup_names, entities_in_passage or get_interlinear, e.g. Ruth@Rut.1.4-Mat=H7327): summary, family, places, events, dictionary descriptions and up to 10 verses (page with verses_from).",
            json!({
                "id": s("Entity id"),
                "osis": s("Optional verse the reader is at; it is listed first"),
                "verses_from": {"type": "integer", "minimum": 0, "description": "Verse page offset (default 0)"},
                "translation": trans,
            }),
            &["id"],
        ),
        tool(
            "entities_in_passage",
            "Names in a verse",
            "The people, places and groups named in a verse, with the words naming them. Use get_entity for details.",
            json!({"osis": osis, "translation": trans}),
            &["osis"],
        ),
        tool(
            "list_translations",
            "List translations",
            "The available translations: id, language, name and licence.",
            json!({}),
            &[],
        ),
    ]
}

// ---- planning: tool call -> v2 route ------------------------------------------------------

#[derive(Debug, PartialEq)]
pub enum PlanError {
    UnknownTool,
    Args(String),
}

fn arg_str<'a>(args: &'a Map<String, Value>, k: &str) -> Result<Option<&'a str>, PlanError> {
    match args.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.trim()).filter(|s| !s.is_empty())),
        Some(_) => Err(PlanError::Args(format!("`{k}` must be a string"))),
    }
}

fn req_str<'a>(args: &'a Map<String, Value>, k: &str) -> Result<&'a str, PlanError> {
    arg_str(args, k)?.ok_or_else(|| PlanError::Args(format!("`{k}` is required")))
}

fn arg_int(
    args: &Map<String, Value>,
    k: &str,
    min: i64,
    max: i64,
) -> Result<Option<i64>, PlanError> {
    let v = match args.get(k) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        Some(_) => None,
    };
    match v {
        Some(f) if f.fract() == 0.0 && (min as f64..=max as f64).contains(&f) => Ok(Some(f as i64)),
        _ => Err(PlanError::Args(format!(
            "`{k}` must be an integer {min}..{max}"
        ))),
    }
}

fn arg_bool(args: &Map<String, Value>, k: &str) -> Result<Option<bool>, PlanError> {
    match args.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(Value::String(s)) if s == "true" || s == "false" => Ok(Some(s == "true")),
        Some(_) => Err(PlanError::Args(format!("`{k}` must be true or false"))),
    }
}

fn enc(s: &str) -> String {
    urlencoding::encode(s).into_owned()
}

/// `&translation=<t>` when given; the API validates it against the allowlist.
fn trans_q(args: &Map<String, Value>) -> Result<String, PlanError> {
    let t = arg_str(args, "translation")?.unwrap_or(DEFAULT_TRANSLATION);
    Ok(format!("translation={}", enc(&t.to_lowercase())))
}

/// `[1-3]?[A-Za-z]+(\.\d+){n}`
fn osis_parts(s: &str, n: usize) -> bool {
    let s = s.strip_prefix(['1', '2', '3']).unwrap_or(s);
    let mut parts = s.split('.');
    let book = parts.next().unwrap_or("");
    if book.is_empty() || !book.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    let rest: Vec<&str> = parts.collect();
    rest.len() == n
        && rest
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn osis_arg<'a>(args: &'a Map<String, Value>, k: &str) -> Result<&'a str, PlanError> {
    let o = req_str(args, k)?;
    if osis_parts(o, 2) {
        Ok(o)
    } else {
        Err(PlanError::Args(format!(
            "`{k}` must be an OSIS verse id like John.3.16 (got {o:?}); use get_passage or search for free references"
        )))
    }
}

fn strong_arg(args: &Map<String, Value>) -> Result<String, PlanError> {
    let s = req_str(args, "strong")?.to_uppercase();
    let ok = s.len() > 1
        && matches!(s.as_bytes()[0], b'G' | b'H')
        && s[1..].bytes().all(|b| b.is_ascii_alphanumeric());
    if ok {
        Ok(s)
    } else {
        Err(PlanError::Args(format!(
            "`strong` must look like G26 or H2617 (got {s:?})"
        )))
    }
}

fn lang_arg(args: &Map<String, Value>) -> Result<&'static str, PlanError> {
    match arg_str(args, "lang")? {
        None | Some("hu") => Ok("hu"),
        Some("en") => Ok("en"),
        Some(l) => Err(PlanError::Args(format!(
            "`lang` must be hu or en (got {l:?})"
        ))),
    }
}

fn get(path: String, query: String) -> ApiCall {
    ApiCall::Get { path, query }
}

pub fn plan(tool: &str, args: &Map<String, Value>) -> Result<ApiCall, PlanError> {
    Ok(match tool {
        "search" => {
            let q = req_str(args, "query")?;
            arg_int(args, "limit", 1, 10)?;
            arg_bool(args, "original")?;
            if let Some(t) = arg_str(args, "translation")?
                && !TRANSLATIONS
                    .iter()
                    .any(|(id, _)| t.eq_ignore_ascii_case(id))
            {
                return Err(PlanError::Args(format!("Unknown translation: {t}")));
            }
            ApiCall::Search {
                body: json!({"q": q, "lang": lang_arg(args)?}),
            }
        }
        "get_passage" => {
            let r = req_str(args, "reference")?;
            arg_bool(args, "original")?;
            let t = trans_q(args)?;
            let scope = arg_str(args, "scope")?.unwrap_or("window");
            if !matches!(scope, "verse" | "window" | "pericope") {
                return Err(PlanError::Args(format!(
                    "`scope` must be verse, window or pericope (got {scope:?})"
                )));
            }
            if osis_parts(r, 2) {
                if scope == "verse" {
                    get(format!("/v2/verses/{r}/words"), t)
                } else {
                    get(
                        format!("/v2/verses/{r}/context"),
                        format!("scope={scope}&{t}"),
                    )
                }
            } else if osis_parts(r, 1) {
                let (book, ch) = r.rsplit_once('.').unwrap_or((r, ""));
                get(format!("/v2/read/{book}/{ch}"), t)
            } else {
                ApiCall::Search {
                    body: json!({"q": r, "lang": lang_arg(args)?}),
                }
            }
        }
        "get_interlinear" | "entities_in_passage" => {
            let o = osis_arg(args, "osis")?;
            get(format!("/v2/verses/{o}/words"), trans_q(args)?)
        }
        "word_study" => {
            let s = strong_arg(args)?;
            let q = match arg_str(args, "osis")? {
                Some(o) => format!("osis={}", enc(o)),
                None => String::new(),
            };
            get(format!("/v2/words/{s}"), q)
        }
        "word_occurrences" => {
            let s = strong_arg(args)?;
            let mut q = trans_q(args)?;
            if let Some(o) = arg_str(args, "like_osis")? {
                q = format!("from={}&{q}", enc(o));
            }
            get(format!("/v2/words/{s}/occurrences"), q)
        }
        "get_cross_references" => {
            let o = req_str(args, "osis")?;
            let list: Vec<&str> = o
                .split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .collect();
            if list.is_empty() || !list.iter().all(|x| osis_parts(x, 2)) {
                return Err(PlanError::Args(format!(
                    "`osis` must be OSIS verse ids like John.3.16, comma separated (got {o:?})"
                )));
            }
            let limit = arg_int(args, "limit", 1, 20)?.unwrap_or(5);
            arg_bool(args, "original")?;
            get(
                "/v2/related".into(),
                format!(
                    "osis={}&limit={limit}&{}",
                    enc(&list.join(",")),
                    trans_q(args)?
                ),
            )
        }
        "lookup_names" => {
            let q = req_str(args, "query")?;
            get(
                "/v2/names".into(),
                format!("q={}&{}", enc(q), trans_q(args)?),
            )
        }
        "get_entity" => {
            let id = req_str(args, "id")?;
            let from = arg_int(args, "verses_from", 0, 100_000)?.unwrap_or(0);
            let mut q = format!("vfrom={from}&vn=10&{}", trans_q(args)?);
            if let Some(o) = arg_str(args, "osis")? {
                q = format!("osis={}&{q}", enc(o));
            }
            get(format!("/v2/entities/{}", enc(id)), q)
        }
        "list_translations" => get("/v2/translations".into(), String::new()),
        _ => return Err(PlanError::UnknownTool),
    })
}

// ---- shaping: v2 JSON -> compact tool result ----------------------------------------------

/// Drop nulls, empty strings, empty arrays and empty objects, recursively.
pub fn compact(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .map(|(k, v)| (k, compact(v)))
                .filter(|(_, v)| !is_empty(v))
                .collect(),
        ),
        Value::Array(a) => Value::Array(
            a.into_iter()
                .map(compact)
                .filter(|v| !is_empty(v))
                .collect(),
        ),
        v => v,
    }
}

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty(),
        _ => false,
    }
}

fn clip(v: &Value, n: usize) -> Value {
    match v.as_str() {
        Some(s) if s.chars().count() > n => {
            let mut t: String = s.chars().take(n).collect();
            t.push('…');
            Value::String(t)
        }
        _ => v.clone(),
    }
}

fn pick(v: &Value, keys: &[&str]) -> Value {
    let mut m = Map::new();
    for k in keys {
        if let Some(x) = v.get(*k) {
            m.insert((*k).to_string(), x.clone());
        }
    }
    Value::Object(m)
}

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v.get(k)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn translation_source(id: &str) -> Option<String> {
    TRANSLATIONS
        .iter()
        .find(|(t, _)| *t == id)
        .map(|(t, name)| format!("{name} ({t})"))
}

fn sources(translations: &[&str], extra: &[&str]) -> Value {
    let mut out: Vec<String> = Vec::new();
    for t in translations {
        if let Some(s) = translation_source(t)
            && !out.contains(&s)
        {
            out.push(s);
        }
    }
    out.extend(extra.iter().map(|s| s.to_string()));
    json!(out)
}

/// A verse of a passage / context / chapter: osis, text, and a flag when it is the hit/target.
fn verse_line(v: &Value, flag: &str) -> Value {
    let mut m = pick(v, &["osis", "text"]);
    if v.get(flag).and_then(Value::as_bool) == Some(true)
        && let Value::Object(o) = &mut m
    {
        o.insert("hit".into(), json!(true));
    }
    m
}

fn search_shape(v: &Value, limit: usize) -> (Value, Vec<String>) {
    let mut trans: Vec<String> = Vec::new();
    let passages: Vec<Value> = arr(v, "passages")
        .iter()
        .take(limit)
        .map(|p| {
            if let Some(t) = p.get("translation").and_then(Value::as_str)
                && !trans.iter().any(|x| x == t)
            {
                trans.push(t.to_string());
            }
            let mut o = pick(
                p,
                &[
                    "rank",
                    "ref",
                    "title",
                    "translation",
                    "anchor_osis",
                    "total_verses",
                    "truncated",
                    "match",
                ],
            );
            o["verses"] = arr(p, "verses")
                .iter()
                .map(|x| verse_line(x, "is_hit"))
                .collect();
            o
        })
        .collect();
    let named: Vec<Value> = arr(v, "named_passages")
        .iter()
        .map(|n| {
            json!({
                "name": n.get("name"),
                "ranges": arr(n, "ranges").iter().map(|r| pick(r, &["ref", "start", "end"])).collect::<Vec<_>>(),
            })
        })
        .collect();
    let sermons: Vec<Value> = arr(v, "sermon_recommendations")
        .iter()
        .take(3)
        .map(|x| {
            let mut o = pick(
                x,
                &[
                    "title",
                    "author",
                    "date",
                    "url",
                    "bible_references",
                    "machine_translated",
                ],
            );
            o["snippet"] = clip(x.get("snippet").unwrap_or(&Value::Null), 300);
            o
        })
        .collect();
    let out = json!({
        "query": v.get("query"),
        "route": v.get("route"),
        "route_reason": v.get("route_reason"),
        "passages": passages,
        "named_passages": named,
        "sermons": sermons,
    });
    (out, trans)
}

fn arg_translation(args: &Map<String, Value>) -> String {
    args.get("translation")
        .and_then(Value::as_str)
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| DEFAULT_TRANSLATION.to_string())
}

/// Shape a successful v2 answer for `tool`. `Err` = a tool error message for the model.
pub fn shape(tool: &str, args: &Map<String, Value>, v: &Value) -> Result<Value, String> {
    let t = arg_translation(args);
    let tr = |v: &Value| {
        v.get("translation")
            .and_then(Value::as_str)
            .unwrap_or(&t)
            .to_string()
    };
    let out = match tool {
        "search" => {
            let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(5) as usize;
            let (mut o, trans) = search_shape(v, limit);
            let refs: Vec<&str> = trans.iter().map(String::as_str).collect();
            o["sources"] = sources(&refs, &[]);
            o
        }
        "get_passage" => {
            if v.get("passages").is_some() {
                // free reference through the search's reference route
                if v.get("route").and_then(Value::as_str) != Some("reference") {
                    return Err(format!(
                        "Not recognised as a Bible reference: {:?}. Use an OSIS id (John.3.16, John.3) or the search tool.",
                        args.get("reference").and_then(Value::as_str).unwrap_or("")
                    ));
                }
                let (s, trans) = search_shape(v, 10);
                let refs: Vec<&str> = trans.iter().map(String::as_str).collect();
                json!({"passages": s["passages"], "sources": sources(&refs, &[])})
            } else if v.get("target_osis").is_some() {
                let mut o = pick(
                    v,
                    &["target_osis", "scope", "translation", "title", "range"],
                );
                o["verses"] = arr(v, "verses")
                    .iter()
                    .map(|x| verse_line(x, "is_target"))
                    .collect();
                o["sources"] = sources(&[&tr(v)], &[]);
                o
            } else if v.get("book").is_some() {
                let mut o = json!({
                    "book": pick(&v["book"], &["osis", "name_hu", "name_en"]),
                    "chapter": v.get("chapter"),
                    "chapters": v.get("chapters"),
                    "translation": v.get("translation"),
                });
                o["verses"] = arr(v, "verses")
                    .iter()
                    .map(|x| verse_line(x, "_"))
                    .collect();
                o["sources"] = sources(&[&tr(v)], &[]);
                o
            } else {
                let mut o = pick(v, &["osis", "ref", "translation", "pericope_title", "text"]);
                o["sources"] = sources(&[&tr(v)], &[]);
                o
            }
        }
        "get_interlinear" => {
            let mut o = pick(v, &["osis", "ref", "translation", "pericope_title", "text"]);
            o["words"] = arr(v, "words")
                .iter()
                .map(|w| {
                    let mut x = pick(
                        w,
                        &[
                            "surface", "strong", "lemma", "translit", "gloss", "en", "morph",
                            "entity",
                        ],
                    );
                    if let Some(s) = w.pointer("/orig/surface") {
                        x["orig"] = s.clone();
                    }
                    if w.get("is_machine").and_then(Value::as_bool) == Some(true) {
                        x["machine_aligned"] = json!(true);
                    }
                    x
                })
                .collect();
            o["sources"] = sources(
                &[
                    &tr(v),
                    if v["osis"].as_str().is_some_and(is_nt) {
                        "sblgnt"
                    } else {
                        "wlc"
                    },
                ],
                &[SRC_WORDS],
            );
            o
        }
        "entities_in_passage" => {
            let mut seen: Vec<Value> = Vec::new();
            for w in arr(v, "words") {
                let Some(e) = w.get("entity").and_then(Value::as_str) else {
                    continue;
                };
                let surface = w.get("surface").cloned().unwrap_or(Value::Null);
                if let Some(x) = seen.iter_mut().find(|x| x["id"] == e) {
                    if let Some(a) = x["words"].as_array_mut()
                        && !a.contains(&surface)
                    {
                        a.push(surface);
                    }
                } else {
                    seen.push(json!({"id": e, "strong": w.get("strong"), "lemma": w.get("lemma"), "words": [surface]}));
                }
            }
            json!({
                "osis": v.get("osis"), "ref": v.get("ref"), "translation": v.get("translation"),
                "entities": seen,
                "sources": sources(&[&tr(v)], &[SRC_NAMES]),
            })
        }
        "word_study" => {
            let mut o = pick(
                v,
                &[
                    "strong",
                    "lemma",
                    "translit",
                    "pos",
                    "gloss_hu",
                    "gloss_en",
                    "is_machine_hu",
                    "here",
                    "equivalents",
                    "total_occurrences",
                    "total_verses",
                    "distribution_by_book",
                ],
            );
            o["definition_hu"] = clip(v.get("definition_hu").unwrap_or(&Value::Null), CLIP);
            o["definition_en"] = clip(v.get("definition_en").unwrap_or(&Value::Null), CLIP);
            o["descriptions"] = arr(v, "descriptions")
                .iter()
                .map(|d| {
                    let mut x = pick(d, &["source", "title", "title_hu", "note", "url"]);
                    x["text"] = clip(d.get("text").unwrap_or(&Value::Null), CLIP);
                    x["text_hu"] = clip(d.get("text_hu").unwrap_or(&Value::Null), CLIP);
                    x
                })
                .collect();
            if let Some(Value::Object(r)) = v.get("renderings") {
                o["renderings"] = Value::Object(
                    r.iter()
                        .map(|(k, a)| {
                            (
                                k.clone(),
                                json!(
                                    a.as_array().map(|a| a
                                        .iter()
                                        .take(8)
                                        .cloned()
                                        .collect::<Vec<_>>())
                                ),
                            )
                        })
                        .collect(),
                );
            }
            o["sources"] = json!([SRC_LEXICON]);
            o
        }
        "word_occurrences" => {
            let verses: Vec<Value> = v
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|x| pick(x, &["osis", "ref", "text", "identical_form"]))
                .collect();
            json!({
                "strong": args.get("strong"), "translation": t, "like_osis": args.get("like_osis"),
                "verses": verses,
                "sources": sources(&[&t], &[SRC_WORDS]),
            })
        }
        "get_cross_references" => {
            let items: Vec<Value> = arr(v, "items")
                .iter()
                .map(|i| {
                    let mut x = pick(i, &["osis", "to_end", "ref", "section", "votes"]);
                    x["verses"] = arr(i, "verses")
                        .iter()
                        .map(|y| verse_line(y, "_"))
                        .collect();
                    x
                })
                .collect();
            json!({"items": items, "sources": sources(&[&t], &[SRC_XREF])})
        }
        "lookup_names" => {
            let mut o = pick(
                v,
                &[
                    "names",
                    "answer",
                    "graph_answer",
                    "suggestions",
                    "answer_held_back",
                ],
            );
            o["sources"] = sources(&[&t], &[SRC_NAMES]);
            o
        }
        "get_entity" => {
            let mut o = v.clone();
            if let Value::Object(m) = &mut o {
                for k in ["summary", "summary_hu", "article"] {
                    if let Some(x) = m.get(k) {
                        let c = clip(x, CLIP * 2);
                        m.insert(k.into(), c);
                    }
                }
                if let Some(Value::Array(ds)) = m.get_mut("descriptions") {
                    for d in ds.iter_mut() {
                        for k in ["text", "text_hu"] {
                            if let Some(x) = d.get(k) {
                                d[k] = clip(x, CLIP);
                            }
                        }
                    }
                }
                if let Some(Value::Array(vs)) = m.get_mut("verses") {
                    vs.truncate(10);
                    let from = args.get("verses_from").and_then(Value::as_i64).unwrap_or(0);
                    let total = v.get("verse_count").and_then(Value::as_i64).unwrap_or(0);
                    let next = from + vs.len() as i64;
                    if next < total && !vs.is_empty() {
                        m.insert("next_verses_from".into(), json!(next));
                    }
                }
                m.insert("sources".into(), sources(&[&t], &[SRC_NAMES]));
            }
            o
        }
        "list_translations" => Value::Array(
            v.as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|x| pick(x, &["id", "lang", "name", "has_words"]))
                .collect(),
        ),
        _ => return Err(format!("Unknown tool: {tool}")),
    };
    // the context / read routes answer 200 with no verses for a verse that does not exist
    if tool == "get_passage"
        && out
            .get("verses")
            .is_some_and(|v| v.as_array().is_some_and(Vec::is_empty))
    {
        return Err(format!(
            "No verses found for {:?}. Check the book id, chapter and verse (OSIS, e.g. John.3.16).",
            args.get("reference").and_then(Value::as_str).unwrap_or("")
        ));
    }
    Ok(compact(out))
}

/// OSIS book of the New Testament (for the interlinear's original-text source line).
fn is_nt(osis: &str) -> bool {
    const NT: [&str; 27] = [
        "Matt", "Mark", "Luke", "John", "Acts", "Rom", "1Cor", "2Cor", "Gal", "Eph", "Phil", "Col",
        "1Thess", "2Thess", "1Tim", "2Tim", "Titus", "Phlm", "Heb", "Jas", "1Pet", "2Pet", "1John",
        "2John", "3John", "Jude", "Rev",
    ];
    NT.contains(&osis.split('.').next().unwrap_or(""))
}

/// What a follow-up chapter read is for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Extra {
    /// the passage text in the asked translation (search answers in rk2011 / bsb only)
    Replace,
    /// the Greek / Hebrew original, added as `orig`
    Orig,
}

/// A shaped answer that still needs chapter reads (`calls`) before it is complete.
#[derive(Debug)]
pub struct Pending {
    id: Value,
    shaped: Value,
    replace: Option<String>,
    kinds: Vec<Extra>,
    pub calls: Vec<ApiCall>,
}

#[derive(Debug)]
pub enum First {
    Reply(Value),
    Pending(Pending),
}

/// Every verse object (`osis` + `text`) in a shaped answer, in order.
fn verse_objects_mut<'a>(v: &'a mut Value, out: &mut Vec<&'a mut Map<String, Value>>) {
    match v {
        Value::Object(m) => {
            if m.get("osis").is_some_and(Value::is_string)
                && m.get("text").is_some_and(Value::is_string)
            {
                out.push(m);
            } else {
                for x in m.values_mut() {
                    verse_objects_mut(x, out);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| verse_objects_mut(x, out)),
        _ => {}
    }
}

/// Distinct `Book.C` chapters of the verses, in order.
fn chapters(shaped: &mut Value) -> Vec<(String, String)> {
    let mut vs = Vec::new();
    verse_objects_mut(shaped, &mut vs);
    let mut out: Vec<(String, String)> = Vec::new();
    for v in vs {
        let o = v["osis"].as_str().unwrap_or("");
        let mut it = o.split('.');
        if let (Some(b), Some(c), Some(_)) = (it.next(), it.next(), it.next()) {
            let k = (b.to_string(), c.to_string());
            if !out.contains(&k) {
                out.push(k);
            }
        }
    }
    out
}

fn is_original(t: &str) -> bool {
    t == "sblgnt" || t == "wlc"
}

/// The follow-up reads a shaped answer needs: the asked translation for search answers, the
/// original text when `original` is on (default on for get_passage).
fn extras(
    tool: &str,
    args: &Map<String, Value>,
    shaped: &mut Value,
) -> (Option<String>, Vec<Extra>, Vec<ApiCall>) {
    let via_search =
        tool == "search" || (tool == "get_passage" && shaped.get("passages").is_some());
    let asked = args
        .get("translation")
        .and_then(Value::as_str)
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty());
    let shown = if via_search {
        shaped
            .pointer("/passages/0/translation")
            .and_then(Value::as_str)
            .map(str::to_string)
    } else {
        Some(arg_translation(args))
    };
    let replace = asked.filter(|t| via_search && Some(t) != shown.as_ref());
    let default_orig = tool == "get_passage";
    let final_t = replace.clone().or(shown).unwrap_or_default();
    let orig = matches!(tool, "search" | "get_passage" | "get_cross_references")
        && args
            .get("original")
            .and_then(|v| v.as_bool().or(v.as_str().map(|s| s == "true")))
            .unwrap_or(default_orig)
        && !is_original(&final_t);
    let (mut kinds, mut calls) = (Vec::new(), Vec::new());
    if replace.is_none() && !orig {
        return (None, kinds, calls);
    }
    for (b, c) in chapters(shaped).into_iter().take(MAX_EXTRA_CHAPTERS) {
        let path = format!("/v2/read/{b}/{c}");
        if let Some(t) = &replace {
            kinds.push(Extra::Replace);
            calls.push(get(path.clone(), format!("translation={}", enc(t))));
        }
        if orig {
            let t = if is_nt(&b) { "sblgnt" } else { "wlc" };
            kinds.push(Extra::Orig);
            calls.push(get(path, format!("translation={t}")));
        }
    }
    (replace, kinds, calls)
}

/// First step for a finished primary call (`status`, `body` from the v2 handler): the reply, or
/// the shaped answer with the chapter reads still to run.
pub fn first(id: &Value, tool: &str, args: &Map<String, Value>, status: u16, body: &[u8]) -> First {
    let parsed: Option<Value> = serde_json::from_slice(body).ok();
    if status >= 400 {
        let msg = parsed
            .as_ref()
            .and_then(|v| v.get("error"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("API error {status}"));
        return First::Reply(tool_text(
            id,
            &Value::String(format!("{msg} (HTTP {status})")),
            true,
        ));
    }
    let Some(v) = parsed else {
        return First::Reply(tool_text(
            id,
            &Value::String("API answer was not JSON".into()),
            true,
        ));
    };
    let mut shaped = match shape(tool, args, &v) {
        Ok(out) => out,
        Err(m) => return First::Reply(tool_text(id, &Value::String(m), true)),
    };
    let (replace, kinds, calls) = extras(tool, args, &mut shaped);
    if calls.is_empty() {
        return First::Reply(tool_text(id, &shaped, false));
    }
    First::Pending(Pending {
        id: id.clone(),
        shaped,
        replace,
        kinds,
        calls,
    })
}

/// Merge the chapter reads (same order as `p.calls`) into the shaped answer. A failed read only
/// leaves its verses without `orig` / in the first translation.
pub fn complete(p: Pending, results: Vec<(u16, Vec<u8>)>) -> Value {
    let (mut repl, mut orig): (Map<String, Value>, Map<String, Value>) = (Map::new(), Map::new());
    let mut orig_used: Vec<&str> = Vec::new();
    for (kind, (status, body)) in p.kinds.iter().zip(results) {
        if status >= 400 {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };
        let target = if *kind == Extra::Replace {
            &mut repl
        } else {
            &mut orig
        };
        for x in arr(&v, "verses") {
            if let (Some(o), Some(t)) = (x.get("osis").and_then(Value::as_str), x.get("text")) {
                target.insert(o.to_string(), t.clone());
            }
        }
        if *kind == Extra::Orig {
            let t = if v["translation"] == "sblgnt" {
                "sblgnt"
            } else {
                "wlc"
            };
            if !orig_used.contains(&t) {
                orig_used.push(t);
            }
        }
    }
    let mut shaped = p.shaped;
    {
        let mut vs = Vec::new();
        verse_objects_mut(&mut shaped, &mut vs);
        for v in vs {
            let o = v["osis"].as_str().unwrap_or("").to_string();
            if let Some(t) = repl.get(&o) {
                v.insert("text".into(), t.clone());
            }
            if let Some(t) = orig.get(&o) {
                v.insert("orig".into(), t.clone());
            }
        }
    }
    let mut src: Vec<Value> = shaped["sources"].as_array().cloned().unwrap_or_default();
    if let Some(t) = &p.replace
        && !repl.is_empty()
    {
        if let Some(Value::Array(ps)) = shaped.get_mut("passages") {
            for x in ps.iter_mut() {
                x["translation"] = json!(t);
            }
        }
        // search answers name only their translation(s): swap them for the asked one
        src = vec![json!(translation_source(t))];
    }
    for t in orig_used {
        let line = json!(translation_source(t));
        if !src.contains(&line) {
            src.push(line);
        }
    }
    shaped["sources"] = Value::Array(src);
    tool_text(&p.id, &shaped, false)
}

/// The JSON-RPC response when no chapter reads are made (tests; `first` + `complete` otherwise).
pub fn finish(
    id: &Value,
    tool: &str,
    args: &Map<String, Value>,
    status: u16,
    body: &[u8],
) -> Value {
    match first(id, tool, args, status, body) {
        First::Reply(v) => v,
        First::Pending(p) => complete(p, Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let p = format!("{}/tests/fixtures/mcp/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}"))
    }

    fn args(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    fn reply(body: Value) -> Value {
        match handle_message(body.to_string().as_bytes()) {
            Step::Reply(v) => v,
            s => panic!("expected a reply, got {s:?}"),
        }
    }

    /// Run a fixture through `finish`; returns (text, isError, text length).
    fn run(tool: &str, a: Value, fx: &str, status: u16) -> (Value, bool, usize) {
        let r = finish(&json!(1), tool, &args(a), status, &fixture(fx));
        let text = r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        let err = r["result"]["isError"].as_bool().unwrap();
        let v = serde_json::from_str(&text).unwrap_or(Value::String(text.clone()));
        (v, err, text.len())
    }

    #[test]
    fn initialize_negotiates_version() {
        let r = reply(
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
        );
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r["id"], 1);
        assert!(r["result"]["capabilities"]["tools"].is_object());
        let r = reply(
            json!({"jsonrpc":"2.0","id":"a","method":"initialize","params":{"protocolVersion":"2024-11-05"}}),
        );
        assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
        assert_eq!(r["id"], "a");
    }

    #[test]
    fn notifications_and_errors() {
        let n = json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string();
        assert_eq!(handle_message(n.as_bytes()), Step::Accepted);
        assert_eq!(
            reply(json!([{"jsonrpc":"2.0","id":1,"method":"ping"}]))["error"]["code"],
            -32600
        );
        assert_eq!(
            reply(json!({"jsonrpc":"2.0","id":1,"method":"nope"}))["error"]["code"],
            -32601
        );
        assert_eq!(
            reply(json!({"jsonrpc":"2.0","id":1,"method":"ping"}))["result"],
            json!({})
        );
        let Step::Reply(r) = handle_message(b"{not json") else {
            panic!()
        };
        assert_eq!(r["error"]["code"], -32700);
        let r = reply(
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"nope","arguments":{}}}),
        );
        assert_eq!(r["error"]["code"], -32602);
        // bad argument -> tool error the model can read
        let r = reply(
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_interlinear","arguments":{"osis":"Jn 3,16"}}}),
        );
        assert_eq!(r["result"]["isError"], true);
    }

    #[test]
    fn tools_list_is_complete() {
        let r = reply(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));
        let names: Vec<&str> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 10);
        for t in r["result"]["tools"].as_array().unwrap() {
            let name = t["name"].as_str().unwrap();
            assert_eq!(t["inputSchema"]["type"], "object", "{name}");
            // every required argument is a declared property
            for req in t["inputSchema"]["required"].as_array().unwrap() {
                assert!(
                    t["inputSchema"]["properties"]
                        .get(req.as_str().unwrap())
                        .is_some(),
                    "{name}"
                );
            }
            // every tool plans with its required arguments filled in
            let mut a = Map::new();
            for req in t["inputSchema"]["required"].as_array().unwrap() {
                let k = req.as_str().unwrap();
                let v = match k {
                    "strong" => "G26",
                    "osis" => "John.3.16",
                    "id" => "Ruth@Rut.1.4-Mat=H7327",
                    _ => "John.3",
                };
                a.insert(k.into(), json!(v));
            }
            assert!(plan(name, &a).is_ok(), "{name}");
        }
    }

    #[test]
    fn plans() {
        let p = |t: &str, a: Value| plan(t, &args(a));
        assert_eq!(
            p("get_passage", json!({"reference": "John.3.16"})),
            Ok(get(
                "/v2/verses/John.3.16/context".into(),
                "scope=window&translation=rk2011".into()
            ))
        );
        assert_eq!(
            p(
                "get_passage",
                json!({"reference": "John.3.16", "scope": "verse", "translation": "KJV"})
            ),
            Ok(get(
                "/v2/verses/John.3.16/words".into(),
                "translation=kjv".into()
            ))
        );
        assert_eq!(
            p("get_passage", json!({"reference": "1Cor.13"})),
            Ok(get("/v2/read/1Cor/13".into(), "translation=rk2011".into()))
        );
        assert_eq!(
            p("get_passage", json!({"reference": "Jn 3,16-18"})),
            Ok(ApiCall::Search {
                body: json!({"q": "Jn 3,16-18", "lang": "hu"})
            })
        );
        assert!(matches!(
            p(
                "get_passage",
                json!({"reference": "John.3.16", "scope": "x"})
            ),
            Err(PlanError::Args(_))
        ));
        assert_eq!(
            p("word_study", json!({"strong": "g26", "osis": "John.3.16"})),
            Ok(get("/v2/words/G26".into(), "osis=John.3.16".into()))
        );
        assert!(matches!(
            p("word_study", json!({"strong": "agape"})),
            Err(PlanError::Args(_))
        ));
        assert_eq!(
            p(
                "word_occurrences",
                json!({"strong": "G26", "like_osis": "John.3.16"})
            ),
            Ok(get(
                "/v2/words/G26/occurrences".into(),
                "from=John.3.16&translation=rk2011".into()
            ))
        );
        assert_eq!(
            p(
                "get_cross_references",
                json!({"osis": "John.3.16, John.3.17", "limit": 3})
            ),
            Ok(get(
                "/v2/related".into(),
                "osis=John.3.16%2CJohn.3.17&limit=3&translation=rk2011".into()
            ))
        );
        assert!(matches!(
            p(
                "get_cross_references",
                json!({"osis": "John.3.16", "limit": 50})
            ),
            Err(PlanError::Args(_))
        ));
        assert_eq!(
            p("lookup_names", json!({"query": "Ruth és Dávid"})),
            Ok(get(
                "/v2/names".into(),
                "q=Ruth%20%C3%A9s%20D%C3%A1vid&translation=rk2011".into()
            ))
        );
        assert_eq!(
            p(
                "get_entity",
                json!({"id": "Ruth@Rut.1.4-Mat=H7327", "verses_from": 10})
            ),
            Ok(get(
                "/v2/entities/Ruth%40Rut.1.4-Mat%3DH7327".into(),
                "vfrom=10&vn=10&translation=rk2011".into()
            ))
        );
        assert!(matches!(
            p("search", json!({"query": 5})),
            Err(PlanError::Args(_))
        ));
        assert!(matches!(
            p("search", json!({"query": "x", "lang": "de"})),
            Err(PlanError::Args(_))
        ));
        assert_eq!(p("nope", json!({})), Err(PlanError::UnknownTool));
    }

    #[test]
    fn shapes_are_small_and_sourced() {
        let cases: [(&str, Value, &str); 13] = [
            (
                "search",
                json!({"query": "ne aggódjatok"}),
                "search_hu.json",
            ),
            (
                "search",
                json!({"query": "love your enemies", "lang": "en"}),
                "search_en.json",
            ),
            (
                "get_passage",
                json!({"reference": "Jn 3,16-18"}),
                "search_ref.json",
            ),
            (
                "get_passage",
                json!({"reference": "John.3.16"}),
                "context.json",
            ),
            ("get_passage", json!({"reference": "John.3"}), "read.json"),
            (
                "get_passage",
                json!({"reference": "John.3.16", "scope": "verse"}),
                "verse_words.json",
            ),
            (
                "get_interlinear",
                json!({"osis": "John.3.16"}),
                "verse_words.json",
            ),
            (
                "entities_in_passage",
                json!({"osis": "John.3.16"}),
                "verse_words.json",
            ),
            ("word_study", json!({"strong": "G26"}), "word.json"),
            (
                "word_occurrences",
                json!({"strong": "G26", "like_osis": "John.3.16"}),
                "occurrences.json",
            ),
            (
                "get_cross_references",
                json!({"osis": "John.3.16"}),
                "related.json",
            ),
            (
                "lookup_names",
                json!({"query": "hogyan rokona Ruth Dávidnak"}),
                "names.json",
            ),
            (
                "get_entity",
                json!({"id": "Ruth@Rut.1.4-Mat=H7327"}),
                "entity.json",
            ),
        ];
        for (tool, a, fx) in cases {
            let (v, err, len) = run(tool, a, fx, 200);
            assert!(!err, "{tool} {fx}: {v}");
            assert!(len < 12_000, "{tool} {fx}: {len} bytes");
            let text = v.to_string();
            assert!(!text.contains("text_plain"), "{tool} {fx}");
            assert!(!text.contains("rrf_breakdown"), "{tool} {fx}");
            assert!(
                v["sources"].as_array().is_some_and(|s| !s.is_empty()),
                "{tool} {fx}"
            );
        }
    }

    #[test]
    fn shape_details() {
        let (v, _, _) = run(
            "search",
            json!({"query": "x", "limit": 2}),
            "search_hu.json",
            200,
        );
        assert_eq!(v["passages"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["passages"][0]["verses"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|x| x["hit"] == true)
                .count()
                > 0,
            true
        );
        assert_eq!(v["sources"][0], "Revideált Károli (2011) (rk2011)");
        let (v, _, _) = run("lookup_names", json!({"query": "x"}), "names.json", 200);
        assert_eq!(v["graph_answer"]["path"].as_array().unwrap().len(), 4);
        let (v, _, _) = run(
            "entities_in_passage",
            json!({"osis": "John.3.1"}),
            "verse_words_names.json",
            200,
        );
        assert!(
            v["entities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["id"].as_str().unwrap().starts_with("Nicodemus"))
        );
        let (v, _, _) = run("get_entity", json!({"id": "x"}), "entity.json", 200);
        assert_eq!(v["verses"].as_array().unwrap().len(), 10);
        assert_eq!(v["next_verses_from"], 10);
        // a free text that is not a reference
        let (v, err, _) = run(
            "get_passage",
            json!({"reference": "szeretet"}),
            "search_hu.json",
            200,
        );
        assert!(err && v.as_str().unwrap().contains("Not recognised"));
        // a verse that does not exist: the API answers 200 with no verses
        let none =
            br#"{"target_osis":"John.99.1","scope":"window","translation":"rk2011","verses":[]}"#;
        let r = finish(
            &json!(1),
            "get_passage",
            &args(json!({"reference": "John.99.1"})),
            200,
            none,
        );
        assert_eq!(r["result"]["isError"], true);
    }

    #[test]
    fn no_translation_licences() {
        let (v, _, _) = run("list_translations", json!({}), "translations.json", 200);
        assert!(!v.to_string().contains("license"));
        for (tool, a, fx) in [
            ("search", json!({"query": "x"}), "search_hu.json"),
            (
                "get_passage",
                json!({"reference": "John.3.16"}),
                "context.json",
            ),
        ] {
            let (v, _, _) = run(tool, a, fx, 200);
            let src = v["sources"].to_string();
            assert!(
                !src.contains('©') && !src.contains("Public domain") && !src.contains("CC0"),
                "{src}"
            );
        }
    }

    fn pending(tool: &str, a: Value, fx: &str) -> Pending {
        match first(&json!(1), tool, &args(a), 200, &fixture(fx)) {
            First::Pending(p) => p,
            First::Reply(r) => panic!("expected follow-ups, got {r}"),
        }
    }

    fn text_of(r: &Value) -> Value {
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn get_passage_adds_the_original() {
        let p = pending(
            "get_passage",
            json!({"reference": "John.3.16"}),
            "context.json",
        );
        assert_eq!(
            p.calls,
            vec![get("/v2/read/John/3".into(), "translation=sblgnt".into())]
        );
        let r = complete(p, vec![(200, fixture("read_john3_sblgnt.json"))]);
        let v = text_of(&r);
        assert!(
            v["verses"][1]["orig"]
                .as_str()
                .unwrap()
                .starts_with("οὕτως")
        );
        assert_eq!(v["sources"][1], "SBL Greek New Testament / TAGNT (sblgnt)");
        // off, or already the original: one call only, no follow-ups
        for a in [
            json!({"reference": "John.3.16", "original": false}),
            json!({"reference": "John.3.16", "translation": "sblgnt"}),
        ] {
            assert!(matches!(
                first(
                    &json!(1),
                    "get_passage",
                    &args(a),
                    200,
                    &fixture("context.json")
                ),
                First::Reply(_)
            ));
        }
        // a whole chapter: one read of the same chapter; an OT book reads wlc
        let p = pending("get_passage", json!({"reference": "John.3"}), "read.json");
        assert_eq!(
            p.calls,
            vec![get("/v2/read/John/3".into(), "translation=sblgnt".into())]
        );
        let mut ot = json!({"verses": [{"osis": "Ps.23.1", "text": "x"}]});
        let (_, _, calls) = extras("get_passage", &args(json!({"reference": "Ps.23"})), &mut ot);
        assert_eq!(
            calls,
            vec![get("/v2/read/Ps/23".into(), "translation=wlc".into())]
        );
        // a failed read leaves the answer as it was
        let p = pending(
            "get_passage",
            json!({"reference": "John.3.16"}),
            "context.json",
        );
        let v = text_of(&complete(p, vec![(503, b"{}".to_vec())]));
        assert!(v["verses"][1].get("orig").is_none());
    }

    #[test]
    fn search_in_another_translation() {
        // search answers in rk2011; translation=kjv swaps the text, original adds the Greek
        let p = pending(
            "get_passage",
            json!({"reference": "Jn 3,16-18", "translation": "kjv", "original": true}),
            "search_ref.json",
        );
        assert_eq!(p.calls.len(), 2);
        let r = complete(
            p,
            vec![
                (200, fixture("read_john3_kjv.json")),
                (200, fixture("read_john3_sblgnt.json")),
            ],
        );
        let v = text_of(&r);
        let verse = &v["passages"][0]["verses"][0];
        assert!(
            verse["text"]
                .as_str()
                .unwrap()
                .starts_with("For God so loved"),
            "{verse}"
        );
        assert!(verse["orig"].as_str().unwrap().starts_with("οὕτως"));
        assert_eq!(v["passages"][0]["translation"], "kjv");
        assert_eq!(
            v["sources"],
            json!([
                "King James Version (kjv)",
                "SBL Greek New Testament / TAGNT (sblgnt)"
            ])
        );
        // plain search: no follow-ups
        assert!(matches!(
            first(
                &json!(1),
                "search",
                &args(json!({"query": "x"})),
                200,
                &fixture("search_hu.json")
            ),
            First::Reply(_)
        ));
        // at most MAX_EXTRA_CHAPTERS reads
        let p = pending(
            "search",
            json!({"query": "x", "limit": 10, "original": true}),
            "search_hu.json",
        );
        assert!(p.calls.len() <= MAX_EXTRA_CHAPTERS);
        assert!(matches!(
            plan("search", &args(json!({"query": "x", "translation": "foo"}))),
            Err(PlanError::Args(_))
        ));
    }

    #[test]
    fn api_errors_become_tool_errors() {
        let r = finish(
            &json!(7),
            "word_study",
            &Map::new(),
            404,
            br#"{"error":"Ismeretlen Strong-szam"}"#,
        );
        assert_eq!(r["result"]["isError"], true);
        assert_eq!(r["id"], 7);
        assert!(
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("HTTP 404")
        );
    }
}
