//! Neo4j over its HTTP Query API (local_api.graph_query, M14): POST {NEO4J_URL}/db/{NEO4J_DB}/query/v2
//! with Basic auth. Config: vars NEO4J_URL (default http://localhost:7474), NEO4J_DB (neo4j),
//! NEO4J_USER (neo4j), secret NEO4J_PASSWORD; without the password the graph is "not configured".
//! Optional NEO4J_ACCESS_CLIENT_ID / NEO4J_ACCESS_CLIENT_SECRET: Cloudflare Access service-token
//! headers for the self-hosted Neo4j behind a tunnel (infra/neo4j.tf).
//! Failures are 503 with local_api's messages (GraphUnavailable).

use serde::Deserialize;
use serde_json::{Map, Value, json};
use worker::wasm_bindgen::JsValue;
use worker::{Env, Fetch, Headers, Method, Request, RequestInit};

use super::error::{ApiError, ApiResult};

pub struct GraphConfig {
    pub url: String,
    pub db: String,
    pub user: String,
    pub password: String,
    /// optional Cloudflare Access service token (NEO4J_ACCESS_CLIENT_ID / _SECRET)
    pub access: Option<(String, String)>,
}

fn secret_or_var(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .map(|s| s.to_string())
        .or_else(|_| env.var(name).map(|v| v.to_string()))
        .ok()
        .filter(|s| !s.is_empty())
}

/// None when NEO4J_PASSWORD is missing (Python: "not configured").
pub fn config(env: &Env) -> Option<GraphConfig> {
    Some(GraphConfig {
        password: secret_or_var(env, "NEO4J_PASSWORD")?,
        url: secret_or_var(env, "NEO4J_URL").unwrap_or_else(|| "http://localhost:7474".into()),
        db: secret_or_var(env, "NEO4J_DB").unwrap_or_else(|| "neo4j".into()),
        user: secret_or_var(env, "NEO4J_USER").unwrap_or_else(|| "neo4j".into()),
        access: secret_or_var(env, "NEO4J_ACCESS_CLIENT_ID")
            .zip(secret_or_var(env, "NEO4J_ACCESS_CLIENT_SECRET")),
    })
}

pub fn not_configured() -> ApiError {
    ApiError::unavailable("A gráf nincs beállítva (graph/.env). / The graph is not configured.")
}

/// The message /v2/names gives when the graph's name tables are missing (name_forms).
pub fn unreachable_plain() -> ApiError {
    ApiError::unavailable("A gráf nem érhető el. / The graph is unreachable.")
}

fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for c in input.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Python's repr() of a JSON value (dicts / lists / str / numbers / None), for "Neo4j error: {errors}".
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            let q = if s.contains('\'') && !s.contains('"') {
                '"'
            } else {
                '\''
            };
            let mut out = String::from(q);
            for c in s.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if c == q => {
                        out.push('\\');
                        out.push(c);
                    }
                    c => out.push(c),
                }
            }
            out.push(q);
            out
        }
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}: {}", py_repr(&Value::String(k.clone())), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[derive(Deserialize)]
struct QueryData {
    fields: Vec<String>,
    values: Vec<Vec<Value>>,
}

#[derive(Deserialize)]
struct QueryResponse {
    data: Option<QueryData>,
    #[serde(default)]
    errors: Option<Value>,
}

/// `graph_query(statement, **params)`: the rows as {field: value} objects.
pub async fn query(
    cfg: Option<&GraphConfig>,
    statement: &str,
    params: Value,
) -> ApiResult<Vec<Map<String, Value>>> {
    let cfg = cfg.ok_or_else(not_configured)?;
    let url = format!("{}/db/{}/query/v2", cfg.url.trim_end_matches('/'), cfg.db);
    let body = serde_json::to_string(&json!({ "statement": statement, "parameters": params }))?;
    let headers = Headers::new();
    headers.set("Content-Type", "application/json")?;
    headers.set("Accept", "application/json")?;
    headers.set(
        "Authorization",
        &format!(
            "Basic {}",
            base64(format!("{}:{}", cfg.user, cfg.password).as_bytes())
        ),
    )?;
    // Cloudflare Access service token in front of the self-hosted Neo4j (infra/neo4j.tf)
    if let Some((id, secret)) = &cfg.access {
        headers.set("CF-Access-Client-Id", id)?;
        headers.set("CF-Access-Client-Secret", secret)?;
    }
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(JsValue::from_str(&body)));
    let req = Request::new_with_init(&url, &init)?;
    let mut resp = super::timing::io(Fetch::Request(req).send())
        .await
        .map_err(|e| {
            ApiError::unavailable(format!(
                "A gráf nem érhető el ({e}). / The graph is unreachable."
            ))
        })?;
    let status = resp.status_code();
    let text = super::timing::io(resp.text()).await.map_err(|e| {
        ApiError::unavailable(format!(
            "A gráf nem érhető el ({e}). / The graph is unreachable."
        ))
    })?;
    if !(200..300).contains(&status) {
        let head: String = text.chars().take(300).collect();
        return Err(ApiError::unavailable(format!(
            "Neo4j error {status}: {head}"
        )));
    }
    let parsed: QueryResponse = serde_json::from_str(&text)
        .map_err(|e| ApiError::unavailable(format!("Neo4j error: {e}")))?;
    if let Some(errs) = parsed
        .errors
        .filter(|e| e.as_array().is_some_and(|a| !a.is_empty()))
    {
        return Err(ApiError::unavailable(format!(
            "Neo4j error: {}",
            py_repr(&errs)
        )));
    }
    let data = parsed
        .data
        .ok_or_else(|| ApiError::unavailable("Neo4j error: no data"))?;
    Ok(data
        .values
        .into_iter()
        .map(|row| {
            data.fields
                .iter()
                .cloned()
                .zip(row)
                .collect::<Map<String, Value>>()
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(base64(b"neo4j:secret"), "bmVvNGo6c2VjcmV0");
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(
            py_repr(&json!([{"code": "Neo.ClientError", "message": "it's bad"}])),
            r#"[{'code': 'Neo.ClientError', 'message': "it's bad"}]"#
        );
        assert_eq!(
            py_repr(&json!({"a": null, "b": true, "c": 1.5})),
            "{'a': None, 'b': True, 'c': 1.5}"
        );
    }
}
