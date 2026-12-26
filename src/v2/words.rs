//! `GET /v2/words/{strong}[?osis=&pos=]` (plan §3.3, §3.4). One D1 batch.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use worker::D1Database;

use super::data::clean_glosses::clean_gloss;
use super::definition::format_definition;
use super::error::{ApiError, ApiResult};
use super::fold::strip_non_word_edges;
use super::ids::{ROW, base_vid, bindable, strong_id, trans_ord};
use super::morph::{Parsing, describe};
use super::pyfmt::{py_int, py_isdigit, py_strip_chars};
use super::query::Query;
use super::store::{self, TokensRow, WordsRow};
use super::validate::Allowlist;
use super::verse::ref_of;
use super::verse_words::{SURFACE_STRIP, key, truthy};

/// Python's TRANSLATION_LABELS order; only allowlisted ids are used (deviation 6).
const TRANSLATION_LABELS: [(&str, &str); 8] = [
    ("rk2011", "RK2011"),
    ("ruf", "RUF"),
    ("uf", "UF"),
    ("efo", "EFO"),
    ("karoli1908", "Károli 1908"),
    ("knb", "KNB"),
    ("kjv", "KJV"),
    ("bsb", "BSB"),
];

#[derive(Deserialize)]
struct LexFull {
    lemma: Value,
    translit: Value,
    translit_alt: Value,
    gloss_en: Value,
    def_en: Option<String>,
    gloss_hu: Value,
    gloss_hu_source: Value,
}

#[derive(Deserialize)]
struct IndexRow {
    occurrences: Value,
    verse_count: Value,
    by_book: Option<String>,
}

/// word_hu (M13, bible-research/v2db/build_word_hu.py): precomputed Hungarian parts of the answer
#[derive(Deserialize)]
struct WordHu {
    gloss_mt: Option<String>,
    definition_hu: Option<String>,
    descriptions: Option<String>,
}

/// word_links (bible-research/v2db/build_word_links.py): Greek and Hebrew words joined through the
/// Septuagint, both directions, ready to send
#[derive(Deserialize)]
struct LinksRow {
    links: Option<String>,
}

#[derive(Deserialize)]
struct RenderRow {
    rk2011: Option<String>,
    bsb: Option<String>,
}

#[derive(Serialize)]
struct HereTranslation {
    id: &'static str,
    label: &'static str,
    text: String,
}

#[derive(Serialize)]
struct Here {
    osis: String,
    #[serde(rename = "ref")]
    ref_: String,
    surface: String,
    translit: Value,
    parsing: Parsing,
    gloss: Value,
    translations: Vec<HereTranslation>,
}

#[derive(Serialize)]
struct Renderings {
    rk2011: Box<RawValue>,
    bsb: Box<RawValue>,
}

#[derive(Serialize)]
struct WordResponse {
    strong: String,
    lemma: Value,
    translit: Value,
    pos: &'static str,
    gloss_en: Value,
    definition_en: String,
    descriptions: Box<RawValue>,
    here: Option<Here>,
    renderings: Renderings,
    /// the other Testament's words: Hebrew words a Greek word translates in the Septuagint, or the
    /// Greek words a Hebrew word is translated with
    equivalents: Box<RawValue>,
    gloss_hu: Value,
    gloss_hu_source: Value,
    definition_hu: String,
    is_machine_hu: bool,
    total_occurrences: Value,
    total_verses: Value,
    distribution_by_book: Box<RawValue>,
}

/// `a or b or ...` over JSON values, Python truthiness.
fn or(vals: &[&Value]) -> Value {
    vals.iter()
        .find(|v| truthy(v))
        .map(|v| (*v).clone())
        .unwrap_or_else(|| vals.last().map_or(Value::Null, |v| (*v).clone()))
}

fn raw(js: Option<String>, empty: &str) -> ApiResult<Box<RawValue>> {
    let s = js
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| empty.to_string());
    RawValue::from_string(s).map_err(|e| ApiError::internal(format!("stored JSON: {e}")))
}

/// `word_in_verse()`: the word at one place of the text (None when the verse has no tokens or no
/// token with this Strong's number).
fn word_in_verse(
    strong: &str,
    osis: &str,
    pos: Option<i128>,
    tokens: Option<&TokensRow>,
    aligns: &[WordsRow],
    labels: &[(&'static str, &'static str)],
    vid: i128,
) -> ApiResult<Option<Here>> {
    let Some(row) = tokens else { return Ok(None) };
    let toks: Vec<Vec<Value>> = serde_json::from_str(row.tokens.as_deref().unwrap_or("null"))
        .map_err(|e| ApiError::internal(format!("verse_tokens.tokens: {e}")))?;
    let is_strong = |t: &Vec<Value>| t.get(4).and_then(Value::as_str) == Some(strong);
    let pos_eq = |t: &Vec<Value>| match (pos, t.first()) {
        (Some(p), Some(v)) => key(v) == key(&Value::from(p as i64)),
        _ => false,
    };
    let Some(tok) = toks
        .iter()
        .find(|t| pos_eq(t) && is_strong(t))
        .or_else(|| toks.iter().find(|t| is_strong(t)))
    else {
        return Ok(None);
    };
    let mut translations = Vec::new();
    for (tid, label) in labels {
        let id = trans_ord(tid) * ROW + vid;
        let Some(al) = aligns.iter().find(|a| a.id as i128 == id) else {
            continue;
        };
        let ws: Vec<Vec<Value>> = serde_json::from_str(al.words.as_deref().unwrap_or("null"))
            .map_err(|e| ApiError::internal(format!("verse_alignments.words: {e}")))?;
        let words: Vec<&str> = ws
            .iter()
            .filter(|w| {
                w.len() > 2
                    && key(&w[2]) == key(&tok[0])
                    && w[1].as_str() == Some(strong)
                    && super::verse::link_ok(w)
            })
            .map(|w| strip_non_word_edges(w[0].as_str().unwrap_or("")))
            .collect();
        if !words.is_empty() {
            translations.push(HereTranslation {
                id: tid,
                label,
                text: words.join(" "),
            });
        }
    }
    let parsing = describe(
        tok.get(5).and_then(Value::as_str),
        row.lang.as_deref().unwrap_or(""),
    )
    .map_err(|_| ApiError::internal(format!("morph code {:?}", tok.get(5))))?;
    Ok(Some(Here {
        osis: osis.to_string(),
        ref_: ref_of(osis, "rk2011"),
        surface: py_strip_chars(
            tok.get(1).and_then(Value::as_str).unwrap_or(""),
            SURFACE_STRIP,
        )
        .to_string(),
        translit: tok.get(6).cloned().unwrap_or(Value::Null),
        parsing,
        gloss: tok.get(7).cloned().unwrap_or(Value::Null),
        translations,
    }))
}

pub async fn get(
    db: &D1Database,
    path_strong: &str,
    raw_query: &str,
    allow: &Allowlist,
) -> ApiResult<Vec<u8>> {
    let strong = path_strong.to_uppercase();
    let not_found = || ApiError::not_found(format!("Strong code {strong} not found"));
    let sid = strong_id(&strong).ok_or_else(not_found)? as i128;
    let q = Query::parse(raw_query, false);
    let osis = q.get("osis").unwrap_or("");
    let pos = q.get("pos").filter(|p| py_isdigit(p)).and_then(py_int);
    let labels: Vec<(&'static str, &'static str)> = TRANSLATION_LABELS
        .iter()
        .copied()
        .filter(|(t, _)| allow.contains(t))
        .collect();

    let vid = if osis.is_empty() { 0 } else { base_vid(osis) };
    let mut stmts = vec![
        store::ids_stmt(
            db,
            "lemma, translit, translit_alt, gloss_en, def_en, gloss_hu, gloss_hu_source",
            "lexicon",
            &[sid],
        )?,
        store::ids_stmt(
            db,
            "occurrences, verse_count, by_book",
            "strong_index",
            &[sid],
        )?,
        store::ids_stmt(db, "rk2011, bsb", "strong_renderings", &[sid])?,
        store::ids_stmt(
            db,
            "gloss_mt, definition_hu, descriptions",
            "word_hu",
            &[sid],
        )?,
        store::ids_stmt(db, "links", "word_links", &[sid])?,
    ];
    let place = vid != 0 && bindable(vid).is_some();
    if place {
        let ids: Vec<i128> = labels
            .iter()
            .map(|(t, _)| trans_ord(t) * ROW + vid)
            .filter(|&i| bindable(i).is_some())
            .collect();
        stmts.push(store::ids_stmt(
            db,
            "id, lang, tokens",
            "verse_tokens",
            &[vid],
        )?);
        stmts.push(store::ids_stmt(db, "id, words", "verse_alignments", &ids)?);
    }
    let res = store::batch(db, stmts).await?;
    let lex: Vec<LexFull> = store::rows(&res[0])?;
    let Some(lex) = lex.into_iter().next() else {
        return Err(not_found());
    };
    let idx: Option<IndexRow> = store::rows(&res[1])?.into_iter().next();
    let rend: Option<RenderRow> = store::rows(&res[2])?.into_iter().next();
    let hu: Option<WordHu> = store::rows(&res[3])?.into_iter().next();
    let links: Option<LinksRow> = store::rows(&res[4])?.into_iter().next();
    let (gloss_mt, definition_hu, descriptions) = hu.map_or((None, None, None), |h| {
        (h.gloss_mt, h.definition_hu, h.descriptions)
    });

    let here = if osis.is_empty() {
        None
    } else if place {
        let tokens: Vec<TokensRow> = store::rows(&res[5])?;
        let aligns: Vec<WordsRow> = store::rows(&res[6])?;
        word_in_verse(&strong, osis, pos, tokens.first(), &aligns, &labels, vid)?
    } else {
        None
    };

    let (gloss_hu, is_machine, source) = match clean_gloss(&strong) {
        Some(g) => (Value::String(g.into()), false, Value::Null),
        None => {
            // no stored gloss: the machine-translated English gloss (M13)
            let mt = gloss_mt.map_or(Value::Null, Value::String);
            let g = or(&[&lex.gloss_hu, &mt, &Value::String(String::new())]);
            let machine = truthy(&g) && lex.gloss_hu_source.as_str() != Some("reviewed");
            (g, machine, lex.gloss_hu_source.clone())
        }
    };
    let (rk, bsb) = rend.map_or((None, None), |r| (r.rk2011, r.bsb));
    let (occ, verses, by_book) = match idx {
        Some(i) => (i.occurrences, i.verse_count, i.by_book),
        None => (Value::from(0), Value::from(0), None),
    };
    let resp = WordResponse {
        pos: if strong.starts_with('H') {
            "Héber szó"
        } else {
            "Görög szó"
        },
        lemma: lex.lemma,
        translit: or(&[
            &lex.translit,
            &lex.translit_alt,
            &Value::String(String::new()),
        ]),
        gloss_en: or(&[&lex.gloss_en, &Value::String(String::new())]),
        definition_en: format_definition(lex.def_en.as_deref()),
        descriptions: raw(descriptions, "[]")?,
        here,
        renderings: Renderings {
            rk2011: raw(rk, "[]")?,
            bsb: raw(bsb, "[]")?,
        },
        equivalents: raw(links.and_then(|l| l.links), "[]")?,
        gloss_hu,
        gloss_hu_source: source,
        definition_hu: definition_hu.unwrap_or_default(),
        is_machine_hu: is_machine,
        total_occurrences: occ,
        total_verses: verses,
        distribution_by_book: raw(by_book, "{}")?,
        strong,
    };
    Ok(serde_json::to_vec(&resp)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn python_or() {
        assert_eq!(or(&[&json!(null), &json!(""), &json!("")]), json!(""));
        assert_eq!(or(&[&json!(""), &json!("b"), &json!("")]), json!("b"));
        assert_eq!(or(&[&json!("a"), &json!("b")]), json!("a"));
    }
}
