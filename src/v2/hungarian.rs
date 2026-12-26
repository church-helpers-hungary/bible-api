//! `local_api.add_hungarian` for graph answers (M14): beside every English text that has a machine
//! translation, brief -> brief_hu, summary -> summary_hu, an event's English title -> name_hu.
//! The translations come from the D1 table `hu_en` (en stripped -> hu), built by
//! bible-research/v2db/build_graph_d1.py for every entity brief / summary and event title.
//! The description rule (text -> text_hu / title_hu) is applied at build time (entity_desc,
//! word_hu), so it is not repeated here.

use std::collections::{BTreeSet, HashMap};

use serde::Deserialize;
use serde_json::{Map, Value};
use worker::D1Database;
use worker::wasm_bindgen::JsValue;

use super::error::ApiResult;
use super::pyfmt::py_strip;
use super::store;

fn is_event(o: &Map<String, Value>) -> bool {
    o.get("kind").and_then(Value::as_str) == Some("event")
        || o.get("id")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with("event:"))
}

fn truthy_str(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn falsy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => !b,
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        Some(Value::Object(o)) => o.is_empty(),
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
    }
}

/// The (stripped) English texts `apply` may look up.
pub fn needs(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Array(a) => a.iter().for_each(|x| needs(x, out)),
        Value::Object(o) => {
            for k in ["brief", "summary"] {
                if let Some(s) = truthy_str(o.get(k))
                    && !o.contains_key(&format!("{k}_hu"))
                {
                    push(s, out);
                }
            }
            if is_event(o)
                && let Some(s) = truthy_str(o.get("name_en"))
                && falsy(o.get("name_hu"))
            {
                push(s, out);
            }
            o.values().for_each(|x| needs(x, out));
        }
        _ => {}
    }
}

fn push(s: &str, out: &mut BTreeSet<String>) {
    let t = py_strip(s);
    if !t.is_empty() {
        out.insert(t.to_string());
    }
}

fn hu<'a>(map: &'a HashMap<String, String>, en: &str) -> Option<&'a String> {
    map.get(py_strip(en))
}

/// Adds the `_hu` keys from `map` (add_hungarian without the description rule).
pub fn apply(v: &mut Value, map: &HashMap<String, String>) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(|x| apply(x, map)),
        Value::Object(o) => {
            for k in ["brief", "summary"] {
                let key = format!("{k}_hu");
                if let Some(s) = truthy_str(o.get(k))
                    && !o.contains_key(&key)
                    && let Some(t) = hu(map, s)
                {
                    let t = t.clone();
                    o.insert(key, Value::String(t));
                }
            }
            if is_event(o)
                && let Some(s) = truthy_str(o.get("name_en"))
                && falsy(o.get("name_hu"))
                && let Some(t) = hu(map, s)
            {
                let t = t.clone();
                o.insert("name_hu".into(), Value::String(t));
            }
            o.values_mut().for_each(|x| apply(x, map));
        }
        _ => {}
    }
}

#[derive(Deserialize)]
struct HuRow {
    en: String,
    hu: String,
}

/// The statement that reads the translations of `texts` (None when there is nothing to look up).
pub fn stmt(
    db: &D1Database,
    texts: &BTreeSet<String>,
) -> ApiResult<Option<worker::D1PreparedStatement>> {
    if texts.is_empty() {
        return Ok(None);
    }
    let list = serde_json::to_string(texts)?;
    Ok(Some(store::stmt(
        db,
        "SELECT en, hu FROM hu_en WHERE en IN (SELECT value FROM json_each(?1))",
        &[JsValue::from_str(&list)],
    )?))
}

pub fn map_of(r: &worker::D1Result) -> ApiResult<HashMap<String, String>> {
    Ok(store::rows::<HuRow>(r)?
        .into_iter()
        .map(|x| (x.en, x.hu))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rules() {
        let mut v = json!({
            "id": "David@x", "kind": "person", "brief": " king ", "summary": "",
            "events": [{"id": "event:1", "name_en": "Flood", "start_year": null},
                       {"id": "event:2", "name_en": "Nope"}],
            "parts": [{"id": "x", "kind": "event", "name_en": "Flood", "name_hu": "Özönvíz!"}],
        });
        let mut need = BTreeSet::new();
        needs(&v, &mut need);
        assert_eq!(
            need.into_iter().collect::<Vec<_>>(),
            vec!["Flood", "Nope", "king"]
        );
        let map: HashMap<String, String> = [("king", "király"), ("Flood", "Özönvíz")]
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        apply(&mut v, &map);
        assert_eq!(v["brief_hu"], "király");
        assert!(v.get("summary_hu").is_none());
        assert_eq!(v["events"][0]["name_hu"], "Özönvíz");
        assert!(v["events"][1].get("name_hu").is_none());
        assert_eq!(v["parts"][0]["name_hu"], "Özönvíz!");
    }
}
