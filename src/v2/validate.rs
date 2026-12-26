//! Strict allowlists (plan §8, deviation 6). Runs before any D1, AI or Qdrant call and before the
//! cache lookup. The same rules and messages are in local_api.py's dev-only V2_TRANSLATIONS switch.

use serde_json::Value;

use super::error::{ApiError, ApiResult};
use super::query::Query;

/// Value of the `V2_TRANSLATIONS` var (all ten since M12, 2026-11-17), used when the var is missing.
pub const DEFAULT_TRANSLATIONS: &str = "karoli1908,rk2011,kjv,bsb,sblgnt,wlc,uf,ruf,knb,efo";

#[derive(Debug, Clone)]
pub struct Allowlist(pub Vec<String>);

impl Allowlist {
    pub fn parse(var: &str) -> Self {
        Allowlist(
            var.split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
                .collect(),
        )
    }
    pub fn contains(&self, t: &str) -> bool {
        self.0.iter().any(|x| x == t)
    }
}

/// The `translation` query parameter: absent -> "rk2011"; present (even empty) -> lower-cased and
/// it must be in the allowlist.
pub fn translation(raw_query: &str, allow: &Allowlist) -> ApiResult<String> {
    let q = Query::parse(raw_query, true);
    let Some(v) = q.get("translation") else {
        return Ok("rk2011".to_string());
    };
    let t = v.to_lowercase();
    if allow.contains(&t) {
        Ok(t)
    } else {
        Err(ApiError::bad_request(format!(
            "Ismeretlen vagy nem elérhető fordítás: {t}. Elérhető: {}",
            allow.0.join(", ")
        )))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchRequest {
    pub q: String,
    pub lang: &'static str,
    pub verse: f64,
    pub window: f64,
    pub pericope: f64,
    /// fusion.keyword_weight: weight of the keyword (BM25) list; None = the KEYWORD_WEIGHT var
    pub keyword: Option<f64>,
    /// fusion.phrase_weight: weight of the exact-phrase list; None = the PHRASE_WEIGHT var
    pub phrase: Option<f64>,
    /// restore the accents of a Hungarian query before embedding it (src/v2/accents.rs); off
    /// with `"x": "noaccent"` (measurements)
    pub accents: bool,
}

const BAD_BODY: &str = "Érvénytelen kérés: a törzs nem érvényes JSON objektum.";

/// `POST /v2/search` body: a JSON object; `q` a string (absent/null -> ""), `q` is trimmed;
/// `lang` "hu" | "en" (absent/null -> "hu"); `fusion` null/absent or an object whose
/// `verse_weight` / `window_weight` / `pericope_weight` are finite non-negative numbers
/// (each absent -> 0.50 / 0.25 / 0.25).
pub fn search_body(body: &[u8]) -> ApiResult<SearchRequest> {
    let v: Value = if body.is_empty() {
        Value::Object(Default::default())
    } else {
        serde_json::from_slice(body).map_err(|_| ApiError::bad_request(BAD_BODY))?
    };
    let Value::Object(obj) = v else {
        return Err(ApiError::bad_request(BAD_BODY));
    };
    let q = match obj.get("q") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => {
            return Err(ApiError::bad_request(
                "Érvénytelen kérés: a q mezőnek szövegnek kell lennie.",
            ));
        }
    };
    let lang = match obj.get("lang") {
        None | Some(Value::Null) => "hu",
        Some(Value::String(s)) if s == "hu" => "hu",
        Some(Value::String(s)) if s == "en" => "en",
        Some(Value::String(s)) => return Err(bad_lang(s)),
        Some(other) => return Err(bad_lang(&other.to_string())),
    };
    let mut w = [0.50, 0.25, 0.25];
    let mut keyword = None;
    let mut phrase = None;
    match obj.get("fusion") {
        None | Some(Value::Null) => {}
        Some(Value::Object(f)) => {
            for (i, key) in ["verse_weight", "window_weight", "pericope_weight"]
                .iter()
                .enumerate()
            {
                if let Some(x) = f.get(*key) {
                    match x.as_f64() {
                        Some(n) if x.is_number() && n.is_finite() && n >= 0.0 => w[i] = n,
                        _ => {
                            return Err(ApiError::bad_request(format!(
                                "Érvénytelen fúziós súly: {key}."
                            )));
                        }
                    }
                }
            }
            for (key, slot) in [
                ("keyword_weight", &mut keyword),
                ("phrase_weight", &mut phrase),
            ] {
                if let Some(x) = f.get(key) {
                    match x.as_f64() {
                        Some(n) if n.is_finite() && n >= 0.0 => *slot = Some(n),
                        _ => {
                            return Err(ApiError::bad_request(format!(
                                "Érvénytelen fúziós súly: {key}."
                            )));
                        }
                    }
                }
            }
        }
        Some(_) => {
            return Err(ApiError::bad_request(
                "Érvénytelen kérés: a fusion mezőnek objektumnak kell lennie.",
            ));
        }
    }
    Ok(SearchRequest {
        q: super::pyfmt::py_strip(&q).to_string(),
        lang,
        verse: w[0],
        window: w[1],
        pericope: w[2],
        keyword,
        phrase,
        accents: !matches!(obj.get("x"), Some(Value::String(x)) if x.contains("noaccent")),
    })
}

fn bad_lang(shown: &str) -> ApiError {
    ApiError::bad_request(format!("Ismeretlen nyelv: {shown}. Elérhető: hu, en"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allow() -> Allowlist {
        Allowlist::parse(DEFAULT_TRANSLATIONS)
    }

    #[test]
    fn translations() {
        assert_eq!(translation("", &allow()).unwrap(), "rk2011");
        assert_eq!(translation("scope=x", &allow()).unwrap(), "rk2011");
        assert_eq!(
            translation("translation=RK2011", &allow()).unwrap(),
            "rk2011"
        );
        assert_eq!(
            translation("translation=sblgnt", &allow()).unwrap(),
            "sblgnt"
        );
        let msg = "Ismeretlen vagy nem elérhető fordítás: foo. Elérhető: karoli1908, rk2011, kjv, bsb, sblgnt, wlc, uf, ruf, knb, efo";
        assert_eq!(
            translation("translation=foo", &allow()).unwrap_err(),
            ApiError::bad_request(msg)
        );
        for t in ["uf", "ruf", "knb", "efo", "RUF"] {
            assert!(
                translation(&format!("translation={t}"), &allow()).is_ok(),
                "{t} is launched (M12)"
            );
        }
        // a narrower list still rejects what it does not name
        let six = Allowlist::parse("karoli1908,rk2011,kjv,bsb,sblgnt,wlc");
        assert_eq!(
            translation("translation=ruf", &six).unwrap_err().status,
            400
        );
        assert_eq!(
            translation("translation=", &allow()).unwrap_err().status,
            400
        );
        assert_eq!(
            translation("translation", &allow()).unwrap_err().status,
            400
        );
        assert_eq!(
            translation("translation=foo&translation=bsb", &allow())
                .unwrap_err()
                .status,
            400
        );
    }

    #[test]
    fn search_bodies() {
        let r = search_body(
            br#"{"q":"  szeretet ","lang":"en","fusion":{"verse_weight":1,"window_weight":0}}"#,
        )
        .unwrap();
        assert_eq!(
            (r.q.as_str(), r.lang, r.verse, r.window, r.pericope),
            ("szeretet", "en", 1.0, 0.0, 0.25)
        );
        let d = search_body(b"").unwrap();
        assert_eq!((d.q.as_str(), d.lang), ("", "hu"));
        assert_eq!(
            search_body(br#"{"q":"a","lang":null,"fusion":null}"#)
                .unwrap()
                .lang,
            "hu"
        );
        let e = |b: &[u8]| search_body(b).unwrap_err().message;
        assert_eq!(
            e(br#"{"lang":"de"}"#),
            "Ismeretlen nyelv: de. Elérhető: hu, en"
        );
        assert_eq!(e(br#"{"lang":""}"#), "Ismeretlen nyelv: . Elérhető: hu, en");
        assert_eq!(e(br#"{"lang":1}"#), "Ismeretlen nyelv: 1. Elérhető: hu, en");
        assert_eq!(
            e(br#"{"q":5}"#),
            "Érvénytelen kérés: a q mezőnek szövegnek kell lennie."
        );
        assert_eq!(
            e(br#"{"fusion":{"verse_weight":"x"}}"#),
            "Érvénytelen fúziós súly: verse_weight."
        );
        assert_eq!(
            e(br#"{"fusion":{"window_weight":-1}}"#),
            "Érvénytelen fúziós súly: window_weight."
        );
        assert_eq!(
            e(br#"{"fusion":{"pericope_weight":true}}"#),
            "Érvénytelen fúziós súly: pericope_weight."
        );
        assert_eq!(
            e(br#"{"fusion":[1]}"#),
            "Érvénytelen kérés: a fusion mezőnek objektumnak kell lennie."
        );
        assert_eq!(e(b"{bad"), BAD_BODY);
        assert_eq!(e(b"[1]"), BAD_BODY);
        assert_eq!(e(b"{\"q\":NaN}"), BAD_BODY);
    }
}
