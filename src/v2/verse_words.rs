//! `GET /v2/verses/{osis}/words?translation=` (plan §3.7): the interlinear words of one verse.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Map, Value};
use worker::D1Database;

use super::books;
use super::data::clean_glosses::clean_gloss;
use super::error::{ApiError, ApiResult};
use super::fold::strip_non_word_edges;
use super::ids::{ROW, bindable, row_id, strong_id, trans_ord};
use super::names::VerseNames;
use super::pyfmt::{py_int, py_strip_chars};
use super::store::{self, LexRow, TextRow, TokensRow, WordsRow};
use super::verse::{Texts, VerseRow, verse_row};

#[derive(serde::Deserialize)]
struct NamesRow {
    names: Option<String>,
}

/// Characters Python strips from an original-language surface form.
pub const SURFACE_STRIP: &str = ".,;:·׃ \u{2019}\u{201d}\u{201c}";

/// Python truthiness of a JSON value.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Dict key with Python's equality for the values that occur as token positions (1 == 1.0).
#[derive(PartialEq, Eq, Hash, Clone, Debug)]
pub enum Key {
    Num(u64),
    Str(String),
    Other(String),
}

pub fn key(v: &Value) -> Key {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(x) => Key::Num((x + 0.0).to_bits()),
            None => Key::Other(n.to_string()),
        },
        Value::Bool(b) => Key::Num(if *b { 1.0f64 } else { 0.0f64 }.to_bits()),
        Value::String(s) => Key::Str(s.clone()),
        other => Key::Other(other.to_string()),
    }
}

#[derive(Serialize)]
struct Response {
    #[serde(flatten)]
    row: VerseRow,
    words: Vec<Map<String, Value>>,
}

fn s(v: &str) -> Value {
    Value::String(v.to_string())
}

fn parse_list(js: &str, what: &str) -> ApiResult<Vec<Vec<Value>>> {
    serde_json::from_str(js).map_err(|e| ApiError::internal(format!("{what}: {e}")))
}

pub async fn get(db: &D1Database, osis: &str, trans: &str) -> ApiResult<Vec<u8>> {
    // Python defaults kept: unknown book -> ord 40, missing chapter / verse -> 1. A part that is
    // not an integer makes Python raise (500, no body); here it is a 400 (deviation 1).
    let parts: Vec<&str> = osis.split('.').collect();
    let bad = || ApiError::bad_request(format!("Invalid OSIS: {osis}"));
    let b_ord = books::by_osis(parts[0]).map_or(40, |b| b.ord as i128);
    let ch = match parts.get(1) {
        Some(p) => py_int(p).ok_or_else(bad)?,
        None => 1,
    };
    let v = match parts.get(2) {
        Some(p) => py_int(p).ok_or_else(bad)?,
        None => 1,
    };
    let vid = b_ord * 1_000_000 + ch * 1_000 + v;
    let align_id = trans_ord(trans) * ROW + vid;
    let bsb_id = (!matches!(trans, "bsb" | "kjv")).then(|| trans_ord("bsb") * ROW + vid);
    let verse_id = row_id(trans, osis);

    let ok = |i: i128| bindable(i).map(|_| i);
    let align_ids: Vec<i128> = [Some(align_id), bsb_id]
        .into_iter()
        .flatten()
        .filter_map(ok)
        .collect();
    let token_ids: Vec<i128> = ok(vid).into_iter().collect();
    let verse_ids: Vec<i128> = verse_id.and_then(ok).into_iter().collect();
    let res = store::batch(
        db,
        vec![
            store::ids_stmt(db, "id, words", "verse_alignments", &align_ids)?,
            store::ids_stmt(db, "id, lang, tokens", "verse_tokens", &token_ids)?,
            store::ids_stmt(db, "id, text, text_plain", "verses", &verse_ids)?,
            store::ids_stmt(db, "id, names", "verse_names", &token_ids)?,
        ],
    )
    .await?;
    let aligns: Vec<WordsRow> = store::rows(&res[0])?;
    let tokens: Vec<TokensRow> = store::rows(&res[1])?;
    let texts: Vec<TextRow> = store::rows(&res[2])?;
    let names_rows: Vec<NamesRow> = store::rows(&res[3])?;

    let row = verse_id.and_then(|i| texts.iter().find(|r| r.id as i128 == i));
    let v_row = verse_row(
        osis,
        trans,
        row.map(|r| Texts {
            text: r.text.as_deref(),
            text_plain: r.text_plain.as_deref(),
        }),
    );
    let tok_list: Option<Vec<Vec<Value>>> = match tokens.first().and_then(|t| t.tokens.as_deref()) {
        Some(js) => Some(parse_list(js, "verse_tokens.tokens")?),
        None => None,
    };
    let find_words = |id: i128| -> ApiResult<Option<Vec<Vec<Value>>>> {
        match aligns.iter().find(|r| r.id as i128 == id) {
            Some(r) => Ok(Some(parse_list(
                r.words.as_deref().unwrap_or("null"),
                "verse_alignments.words",
            )?)),
            None => Ok(None),
        }
    };
    let align = find_words(align_id)?;

    // original-language word of every token position, and the BSB's own English words for it
    let mut orig_by_pos: HashMap<Key, Value> = HashMap::new();
    for t in tok_list.iter().flatten() {
        let mut m = Map::new();
        m.insert(
            "surface".into(),
            s(py_strip_chars(t[1].as_str().unwrap_or(""), SURFACE_STRIP)),
        );
        m.insert("translit".into(), t.get(6).cloned().unwrap_or(Value::Null));
        orig_by_pos.insert(key(&t[0]), Value::Object(m));
    }
    let mut bsb_by_pos: HashMap<Key, Vec<String>> = HashMap::new();
    if let Some(id) = bsb_id {
        for bw in find_words(id)?.iter().flatten() {
            if bw.len() > 2 && !bw[2].is_null() {
                let word = strip_non_word_edges(bw[0].as_str().unwrap_or(""));
                if !word.is_empty() {
                    bsb_by_pos
                        .entry(key(&bw[2]))
                        .or_default()
                        .push(word.to_string());
                }
            }
        }
    }

    let mut words = Vec::new();
    if let Some(raw) = align {
        // lexicon rows for the distinct Strong's numbers of the verse, in one statement
        let mut sids: Vec<i128> = raw
            .iter()
            .filter_map(|w| w.get(1).and_then(Value::as_str).and_then(strong_id))
            .map(|i| i as i128)
            .collect();
        sids.sort();
        sids.dedup();
        let lex: Vec<LexRow> = if sids.is_empty() {
            Vec::new()
        } else {
            let r = store::batch(
                db,
                vec![store::ids_stmt(
                    db,
                    "id, lemma, translit, gloss_en, gloss_hu",
                    "lexicon",
                    &sids,
                )?],
            )
            .await?;
            store::rows(&r[0])?
        };
        for (idx, w) in raw.iter().enumerate() {
            let strong = w
                .get(1)
                .filter(|x| truthy(x) && super::verse::link_ok(w))
                .cloned();
            let conf = w.get(4).cloned().unwrap_or(Value::Null);
            let src = w.get(3).and_then(Value::as_str).unwrap_or("m");
            let is_mach = strong.is_some() && src != "bsb";
            let (mut lemma, mut translit, mut gloss) = (Value::Null, Value::Null, Value::Null);
            if let Some(st) = strong.as_ref().and_then(Value::as_str) {
                if let Some(g) = clean_gloss(st) {
                    gloss = s(g);
                }
                if let Some(l) = strong_id(st).and_then(|i| lex.iter().find(|l| l.id as i64 == i)) {
                    lemma = l.lemma.clone();
                    translit = l.translit.clone();
                    if !truthy(&gloss) {
                        gloss = match (&l.gloss_hu, &l.gloss_en) {
                            (Some(h), _) if !h.is_empty() => s(h),
                            (_, Some(e)) => s(e),
                            (_, None) => Value::Null,
                        };
                    }
                }
            }
            let tpos = w.get(2).filter(|p| !p.is_null());
            let mut m = Map::new();
            m.insert("pos".into(), Value::from(idx));
            m.insert("token_pos".into(), w.get(2).cloned().unwrap_or(Value::Null));
            m.insert(
                "orig".into(),
                tpos.and_then(|p| orig_by_pos.get(&key(p)).cloned())
                    .unwrap_or(Value::Null),
            );
            m.insert(
                "en".into(),
                s(&tpos
                    .and_then(|p| bsb_by_pos.get(&key(p)))
                    .map(|v| v.join(" "))
                    .unwrap_or_default()),
            );
            let surface = w.first().cloned().unwrap_or(Value::Null);
            m.insert("surface".into(), surface.clone());
            m.insert("surface_plain".into(), surface);
            m.insert("lemma".into(), lemma);
            m.insert("strong".into(), strong.unwrap_or(Value::Null));
            m.insert("morph".into(), Value::Null);
            m.insert("translit".into(), translit);
            m.insert("gloss".into(), gloss);
            m.insert("is_machine".into(), Value::Bool(is_mach));
            m.insert("confidence".into(), conf);
            words.push(m);
        }
    } else if let Some(toks) = tok_list {
        for t in toks {
            let g = |i: usize| t.get(i).cloned().unwrap_or(Value::Null);
            let mut m = Map::new();
            for (k, i) in [
                ("pos", 0),
                ("surface", 1),
                ("surface_plain", 2),
                ("lemma", 3),
                ("strong", 4),
                ("morph", 5),
                ("translit", 6),
                ("gloss", 7),
            ] {
                m.insert(k.into(), g(i));
            }
            m.insert("is_machine".into(), Value::Bool(false));
            m.insert("confidence".into(), Value::from(1.0));
            words.push(m);
        }
    }
    // person / place names (mark_names on the whole list, aligned words or original tokens)
    let names = VerseNames::parse(
        osis,
        vid,
        names_rows.first().and_then(|r| r.names.as_deref()),
    )?;
    if !names.is_empty() {
        for m in &mut words {
            let strong = m.get("strong").and_then(Value::as_str);
            let surface = m.get("surface").and_then(Value::as_str).unwrap_or("");
            let conf = m.get("confidence").and_then(Value::as_f64);
            if let Some(e) = names.entity(strong, surface, conf, trans) {
                let e = Value::String(e.to_string());
                m.insert("entity".into(), e);
            }
        }
    }
    Ok(serde_json::to_vec(&Response { row: v_row, words })?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn python_truthiness_and_keys() {
        assert!(
            !truthy(&json!(""))
                && !truthy(&json!(null))
                && !truthy(&json!(0))
                && truthy(&json!("G1"))
        );
        assert_eq!(key(&json!(1)), key(&json!(1.0)));
        assert_ne!(key(&json!(1)), key(&json!("1")));
    }
}
