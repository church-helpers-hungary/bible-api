//! `get_verse_row`, `passage_verse`, `range_label` (plan §3.10). Pure: rows come from `store`.

use serde::Serialize;
use serde_json::Value;
use serde_json::value::RawValue;

use super::books;
use super::error::{ApiError, ApiResult};
use super::headings::title_for;
use super::ids::base_vid;
use super::names::VerseNames;
use super::pyfmt::py_int;

/// Text columns of a verse row as stored (`None` = no row).
#[derive(Debug, Clone, Copy, Default)]
pub struct Texts<'a> {
    pub text: Option<&'a str>,
    pub text_plain: Option<&'a str>,
}

fn is_en(trans: &str) -> bool {
    matches!(trans.to_lowercase().as_str(), "bsb" | "kjv")
}

/// `"{name} {c}:{v}"`, name_en for bsb/kjv else name_hu (the raw book code for an unknown book);
/// the osis itself when it does not have three parts.
pub fn ref_of(osis: &str, trans: &str) -> String {
    let parts: Vec<&str> = osis.split('.').collect();
    if parts.len() != 3 {
        return osis.to_string();
    }
    let name =
        books::by_osis(parts[0]).map_or(
            parts[0],
            |b| if is_en(trans) { b.name_en } else { b.name_hu },
        );
    format!("{name} {}:{}", parts[1], parts[2])
}

/// `get_verse_row()`: field order as Python's dict. `text` is null only where the stored column is.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct VerseRow {
    pub osis: String,
    #[serde(rename = "ref")]
    pub ref_: String,
    pub translation: String,
    pub text: Option<String>,
    pub text_plain: Option<String>,
    pub pericope_title: Option<&'static str>,
}

/// `row` = the stored verse (None when the translation has no such verse: empty strings).
pub fn verse_row(osis: &str, trans: &str, row: Option<Texts>) -> VerseRow {
    let (text, text_plain) = match row {
        None => (Some(String::new()), Some(String::new())),
        Some(t) => (
            t.text.map(str::to_string),
            t.text_plain
                .filter(|s| !s.is_empty())
                .or(t.text)
                .map(str::to_string),
        ),
    };
    VerseRow {
        osis: osis.to_string(),
        ref_: ref_of(osis, trans),
        translation: trans.to_string(),
        text,
        text_plain,
        pericope_title: title_for(osis, trans),
    }
}

/// One aligned word `{surface, strong, pos}`; raw JSON values passed through unchanged.
#[derive(Serialize, Debug)]
pub struct PassageWord<'a> {
    pub surface: &'a RawValue,
    pub strong: Option<&'a RawValue>,
    pub pos: Option<&'a RawValue>,
    /// person / place named by this word (local_api.mark_names, M13); left out when none
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
}

/// `passage_verse()` plus the keys handlers add after it (left out of the JSON when not set).
#[derive(Serialize, Debug)]
pub struct PassageVerse<'a> {
    pub osis: String,
    #[serde(rename = "ref")]
    pub ref_: String,
    pub verse_num: i128,
    pub text: &'a str,
    pub text_plain: &'a str,
    pub words: Vec<PassageWord<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<Option<&'static str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_target: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_hit: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap_before: Option<bool>,
}

/// local_api.ALIGN_MIN_CONF: machine word links below this confidence are not shown.
pub const ALIGN_MIN_CONF: f64 = 0.8;

/// `link_ok(w)`: should this alignment entry ([surface, strong, pos, source, confidence]) be a link?
pub fn link_ok(w: &[Value]) -> bool {
    if w.len() < 5 || !super::verse_words::truthy(&w[1]) {
        return true;
    }
    w[3].as_str() == Some("bsb") || w[4].as_f64().unwrap_or(0.0) >= ALIGN_MIN_CONF
}

fn link_ok_raw(w: &[&RawValue]) -> bool {
    if w.len() < 5 {
        return true;
    }
    let v: Vec<Value> = w
        .iter()
        .map(|r| serde_json::from_str(r.get()).unwrap_or(Value::Null))
        .collect();
    link_ok(&v)
}

/// Parses an alignment `words` JSON (`[[surface, strong, pos, src, conf], ...]`) without copying.
pub fn parse_words(words: &str) -> ApiResult<Vec<Vec<&RawValue>>> {
    serde_json::from_str(words)
        .map_err(|e| ApiError::internal(format!("verse_alignments.words: {e}")))
}

/// `passage_verse(osis, trans)`: None when the verse has no text; `words` from the alignment row of
/// the same id (empty when there is none).
pub fn passage_verse<'a>(
    osis: &str,
    trans: &str,
    row: Option<Texts<'a>>,
    words: Option<&'a str>,
    names: Option<&str>,
) -> ApiResult<Option<PassageVerse<'a>>> {
    let Some(t) = row else { return Ok(None) };
    let text = match t.text {
        Some(s) if !s.is_empty() => s,
        _ => return Ok(None),
    };
    let text_plain = t.text_plain.filter(|s| !s.is_empty()).unwrap_or(text);
    let verse_num = osis
        .split('.')
        .nth(2)
        .and_then(py_int)
        .ok_or_else(|| ApiError::internal(format!("verse number of {osis}")))?;
    let names = VerseNames::parse(osis, base_vid(osis), names)?;
    let words = match words {
        None => Vec::new(),
        Some(w) => parse_words(w)?
            .into_iter()
            .map(|w| -> ApiResult<PassageWord<'a>> {
                let surface = *w
                    .first()
                    .ok_or_else(|| ApiError::internal("empty alignment entry"))?;
                let ok = link_ok_raw(&w);
                let strong_raw = if ok { w.get(1).copied() } else { None };
                let entity = if names.is_empty() || !ok {
                    None
                } else {
                    let strong: Option<String> =
                        w.get(1).and_then(|r| serde_json::from_str(r.get()).ok());
                    let text: String = serde_json::from_str(surface.get()).unwrap_or_default();
                    let conf: Option<f64> =
                        w.get(4).and_then(|r| serde_json::from_str(r.get()).ok());
                    names
                        .entity(strong.as_deref(), &text, conf, trans)
                        .map(str::to_string)
                };
                Ok(PassageWord {
                    surface,
                    strong: strong_raw,
                    pos: w.get(2).copied(),
                    entity,
                })
            })
            .collect::<ApiResult<_>>()?,
    };
    Ok(Some(PassageVerse {
        osis: osis.to_string(),
        ref_: ref_of(osis, trans),
        verse_num,
        text,
        text_plain,
        words,
        title: None,
        is_target: None,
        is_hit: None,
        gap_before: None,
    }))
}

/// `range_label`: "Máté 22:34–40", "Máté 22:34–23:2", "A 1:1–B 2:2" for the first and last ref.
/// None where Python raises (a ref without a space or without ':' in the compared part).
pub fn range_label(first: &str, last: &str) -> Option<String> {
    if first == last {
        return Some(first.to_string());
    }
    let (b1, cv1) = first.rsplit_once(' ')?;
    let (b2, cv2) = last.rsplit_once(' ')?;
    if b1 != b2 {
        return Some(format!("{first}–{last}"));
    }
    let c1 = cv1.split(':').next().unwrap_or(cv1);
    let mut cv2_parts = cv2.split(':');
    let c2 = cv2_parts.next().unwrap_or(cv2);
    let tail = if c1 == c2 { cv2_parts.next()? } else { cv2 };
    Some(format!("{first}–{tail}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs() {
        assert_eq!(ref_of("John.3.16", "rk2011"), "János 3:16");
        assert_eq!(ref_of("John.3.16", "BSB"), "John 3:16");
        assert_eq!(ref_of("Nope.3.16", "kjv"), "Nope 3:16");
        assert_eq!(ref_of("John.3", "kjv"), "John.3");
    }

    #[test]
    fn verse_rows() {
        let r = verse_row("John.3.16", "rk2011", None);
        assert_eq!(
            (r.text.as_deref(), r.text_plain.as_deref()),
            (Some(""), Some(""))
        );
        let r = verse_row(
            "John.3.16",
            "rk2011",
            Some(Texts {
                text: Some("A"),
                text_plain: None,
            }),
        );
        assert_eq!(r.text_plain.as_deref(), Some("A"));
        let r = verse_row(
            "John.3.16",
            "rk2011",
            Some(Texts {
                text: None,
                text_plain: None,
            }),
        );
        assert_eq!((r.text, r.text_plain), (None, None));
    }

    #[test]
    fn passage_words() {
        let w = r#"[["Mert","",null],["úgy","G3779",2,"m",0.9],["x"]]"#;
        let pv = passage_verse(
            "John.3.16",
            "rk2011",
            Some(Texts {
                text: Some("Mert"),
                text_plain: Some(""),
            }),
            Some(w),
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            serde_json::to_string(&pv.words).unwrap(),
            r#"[{"surface":"Mert","strong":"","pos":null},{"surface":"úgy","strong":"G3779","pos":2},{"surface":"x","strong":null,"pos":null}]"#
        );
        assert_eq!(pv.text_plain, "Mert");
        assert!(
            passage_verse(
                "John.3.16",
                "rk2011",
                Some(Texts {
                    text: Some(""),
                    text_plain: None
                }),
                None,
                None
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn range_label_golden() {
        let path = format!(
            "{}/tests/fixtures/v2/range_labels.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let rows: Vec<(String, String, Option<String>)> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        for (a, b, want) in rows {
            assert_eq!(range_label(&a, &b), want, "{a} / {b}");
        }
    }
}
