//! Person / place names in a verse (local_api.mark_names, M13): adds `entity` to a word when the
//! verse names an entity with the word's Strong's number and the word really is the name
//! (`is_name_word`). Data: the `verse_names` row of the verse (bible-research/v2db/build_names.py
//! from the graph), `{strong: [entity_id, name prefix]}`.

use std::collections::HashMap;

use serde::Deserialize;

use super::data::names::NAME_STOP_EN;
use super::error::{ApiError, ApiResult};
use super::fold::{fold, is_word};
use super::ids::osis_of;

#[derive(Deserialize, Debug, Clone)]
pub struct Name {
    pub entity: String,
    /// fold(name_hu) without spaces, first 4 chars; None when the entity has no Hungarian name
    pub prefix: Option<String>,
}

/// One verse's names, keyed by Strong's number.
#[derive(Debug, Default)]
pub struct VerseNames(pub HashMap<String, Name>);

impl VerseNames {
    /// The names of the verse `osis`, from its `verse_names` row. Python keys the table by the
    /// canonical OSIS string, so a non-canonical spelling of the same verse gets none.
    pub fn parse(osis: &str, vid: i128, row: Option<&str>) -> ApiResult<VerseNames> {
        let Some(js) = row else {
            return Ok(VerseNames::default());
        };
        if osis_of(vid) != osis {
            return Ok(VerseNames::default());
        }
        let raw: HashMap<String, (String, Option<String>)> = serde_json::from_str(js)
            .map_err(|e| ApiError::internal(format!("verse_names.names: {e}")))?;
        Ok(VerseNames(
            raw.into_iter()
                .map(|(s, (entity, prefix))| (s, Name { entity, prefix }))
                .collect(),
        ))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `entity` for a word with this Strong's number, surface and alignment confidence.
    pub fn entity(
        &self,
        strong: Option<&str>,
        surface: &str,
        conf: Option<f64>,
        trans: &str,
    ) -> Option<&str> {
        let n = self.0.get(strong.filter(|s| !s.is_empty())?)?;
        is_name_word(surface, conf, trans, n.prefix.as_deref()).then_some(n.entity.as_str())
    }
}

fn folded_nospace(s: &str) -> String {
    fold(s).chars().filter(|&c| c != ' ').collect()
}

/// local_api.is_name_word. English (bsb/kjv): a capitalised word that is not a function word.
/// Other languages: the word starts like the entity's name, or it is capitalised and the link is
/// confident (>= 0.8).
pub fn is_name_word(surface: &str, conf: Option<f64>, trans: &str, prefix: Option<&str>) -> bool {
    let word = surface.trim_start_matches(|c: char| !is_word(c)); // re.sub(r"^\W+", "", surface)
    let Some(first) = word.chars().next() else {
        return false;
    };
    if matches!(trans, "bsb" | "kjv") {
        return first.is_uppercase()
            && NAME_STOP_EN
                .binary_search(&folded_nospace(word).as_str())
                .is_err();
    }
    if let Some(p) = prefix
        && folded_nospace(word).starts_with(p)
    {
        return true;
    }
    first.is_uppercase() && conf.unwrap_or(0.0) >= 0.8
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn stop_words_sorted() {
        assert!(NAME_STOP_EN.windows(2).all(|w| w[0] < w[1]));
    }

    /// Python's is_name_word on 12k real alignment words with a name entry + synthetic edge cases.
    #[test]
    fn name_words_golden() {
        let path = format!(
            "{}/tests/fixtures/v2/name_words.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let rows: Vec<(String, Value, String, Option<String>, bool)> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(rows.len() > 10_000);
        for (surface, conf, trans, prefix, want) in rows {
            let got = is_name_word(&surface, conf.as_f64(), &trans, prefix.as_deref());
            assert_eq!(got, want, "{surface:?} {conf} {trans} {prefix:?}");
        }
    }

    #[test]
    fn canonical_osis_only() {
        let row = r#"{"H1732":["David@x","davi"]}"#;
        let n = VerseNames::parse("Ruth.4.17", 8_004_017, Some(row)).unwrap();
        assert_eq!(
            n.entity(Some("H1732"), "Dávidnak", None, "rk2011"),
            Some("David@x")
        );
        assert_eq!(n.entity(Some("H1732"), "of", None, "bsb"), None);
        assert_eq!(n.entity(Some(""), "Dávid", None, "rk2011"), None);
        assert!(
            VerseNames::parse("Ruth.04.17", 8_004_017, Some(row))
                .unwrap()
                .is_empty()
        );
    }
}
