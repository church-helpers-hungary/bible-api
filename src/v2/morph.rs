//! Port of bible-research/scripts/morph.py: grammar codes spelled out in Hungarian and English.
//! Python's string semantics are kept exactly, including `"" in "abc"` being true; where Python
//! raises (IndexError on a few malformed codes) this returns `Err`, never panics.

use serde::Serialize;

use super::data::morph_labels::label;
use super::pyfmt::py_strip;

#[derive(Serialize, Debug, PartialEq, Clone)]
pub struct Parsing {
    pub code: String,
    pub hu: String,
    pub en: String,
}

/// Python raised where this is returned.
#[derive(Debug, PartialEq)]
pub struct MorphError;

type Out = Vec<(&'static str, &'static str)>;
type R<T> = Result<T, MorphError>;

/// Char-indexed view with Python slice semantics.
#[derive(Clone, Copy)]
struct S<'a>(&'a [char]);

impl<'a> S<'a> {
    fn len(self) -> usize {
        self.0.len()
    }
    /// `s[a:b]` (clamped, like Python).
    fn sl(self, a: usize, b: usize) -> S<'a> {
        let n = self.0.len();
        let (a, b) = (a.min(n), b.min(n));
        S(if a < b { &self.0[a..b] } else { &[] })
    }
    fn from(self, a: usize) -> S<'a> {
        self.sl(a, usize::MAX)
    }
    /// `s[i]`; IndexError -> Err.
    fn at(self, i: usize) -> R<char> {
        self.0.get(i).copied().ok_or(MorphError)
    }
    fn string(self) -> String {
        self.0.iter().collect()
    }
    /// Python `self in set` for a str of length 0 or more: substring test.
    fn in_(self, set: &str) -> bool {
        set.contains(&self.string())
    }
    fn eq(self, s: &str) -> bool {
        self.string() == s
    }
}

fn add(out: &mut Out, key: &str) {
    if let Some(l) = label(key) {
        out.push(l);
    }
}

fn pgn(out: &mut Out, s: S) {
    for &ch in s.0 {
        if "123".contains(ch) {
            add(out, &format!("p_{ch}"));
        } else if "mfbc".contains(ch) && label(&format!("g_{}", ch.to_ascii_uppercase())).is_some()
        {
            add(out, &format!("g_{}", ch.to_ascii_uppercase()));
        } else if "spd".contains(ch) {
            add(out, &format!("n_{}", ch.to_ascii_uppercase()));
        }
    }
}

fn greek(code: &str) -> R<Out> {
    let mut out = Out::new();
    let first = code.split(" + ").next().unwrap_or("");
    let code = py_strip(first);
    let parts: Vec<Vec<char>> = code.split('-').map(|p| p.chars().collect()).collect();
    let part = |i: usize| S(&parts[i]);
    let pos = part(0).string();
    add(&mut out, &pos);
    let in_list = |list: &[&str]| list.contains(&pos.as_str());
    if pos == "V" && parts.len() > 1 {
        let p1 = part(1);
        let skip = p1.0.iter().take_while(|&&c| c == '2').count();
        let tvm = p1.from(skip); // lstrip("2")
        if tvm.len() >= 3 {
            add(&mut out, &format!("t_{}", tvm.at(0)?));
            add(&mut out, &format!("v_{}", tvm.at(1)?));
            add(&mut out, &format!("m_{}", tvm.at(2)?));
        }
        if parts.len() > 2 {
            let rest = part(2);
            if tvm.sl(2, 3).eq("P") && rest.len() >= 3 {
                add(&mut out, &format!("c_{}", rest.at(0)?));
                add(&mut out, &format!("n_{}", rest.at(1)?));
                add(&mut out, &format!("g_{}", rest.at(2)?));
            } else if rest.len() >= 2 {
                add(&mut out, &format!("n_{}", rest.at(1)?));
                add(&mut out, &format!("p_{}", rest.at(0)?));
            }
        }
    } else if parts.len() > 1 && in_list(&["N", "A", "T", "R", "C", "D", "K", "I", "X", "Q"]) {
        let cng = part(1);
        if cng.len() >= 3 && "NGDAV".contains(cng.at(0)?) {
            add(&mut out, &format!("c_{}", cng.at(0)?));
            add(&mut out, &format!("n_{}", cng.at(1)?));
            add(&mut out, &format!("g_{}", cng.at(2)?));
        }
        for i in 2..parts.len() {
            add(&mut out, &format!("x_{}", part(i).string()));
        }
    } else if parts.len() > 1 && in_list(&["P", "F", "S"]) {
        let mut body = part(1);
        if body.sl(0, 1).in_("123") {
            add(&mut out, &format!("p_{}", body.at(0)?));
            body = body.from(1);
            if pos == "S" && body.sl(0, 1).in_("SP") {
                body = body.from(1);
            }
        }
        if body.len() >= 2 && "NGDAV".contains(body.at(0)?) {
            add(&mut out, &format!("c_{}", body.at(0)?));
            add(&mut out, &format!("n_{}", body.at(1)?));
            if body.len() >= 3 {
                add(&mut out, &format!("g_{}", body.at(2)?));
            }
        }
    } else {
        for i in 1..parts.len() {
            add(&mut out, &format!("x_{}", part(i).string()));
        }
    }
    Ok(out)
}

fn hebrew_part(part: S, aramaic: bool) -> R<Out> {
    let mut out = Out::new();
    if part.len() == 0 {
        return Ok(out);
    }
    let head = part.at(0)?;
    let p12 = part.sl(1, 2).string();
    if head == 'V' && part.len() >= 3 {
        out.push(label("V").ok_or(MorphError)?);
        add(
            &mut out,
            &format!("{}{}", if aramaic { "as_" } else { "hs_" }, part.at(1)?),
        );
        add(&mut out, &format!("hf_{}", part.at(2)?));
        let rest = part.from(3);
        if "rs".contains(part.at(2)?) && rest.len() > 0 {
            pgn(&mut out, rest.sl(0, 2));
            add(&mut out, &format!("s_{}", rest.sl(2, 3).string()));
        } else {
            pgn(&mut out, rest);
        }
    } else if head == 'N' {
        add(&mut out, &format!("h_N{p12}"));
        if p12 == "p" {
            let p23 = part.sl(2, 3);
            if p23.in_("mf") {
                add(&mut out, &format!("g_{}", part.at(2)?.to_ascii_uppercase()));
            } else if p23.eq("l") {
                out.push(label("x_L").ok_or(MorphError)?);
            } else if p23.eq("t") {
                out.push(label("x_T").ok_or(MorphError)?);
            }
        } else {
            pgn(&mut out, part.sl(2, 4));
            add(&mut out, &format!("s_{}", part.sl(4, 5).string()));
        }
    } else if head == 'A' {
        add(&mut out, &format!("h_A{p12}"));
        pgn(&mut out, part.sl(2, 4));
        add(&mut out, &format!("s_{}", part.sl(4, 5).string()));
    } else if head == 'P' {
        add(&mut out, &format!("h_P{p12}"));
        pgn(&mut out, part.from(2));
    } else if head == 'S' {
        add(&mut out, &format!("h_S{p12}"));
        pgn(&mut out, part.from(2));
    } else if head == 'T' {
        add(&mut out, &format!("h_T{p12}"));
    } else if head == 'R' {
        add(&mut out, if p12 == "d" { "h_Rd" } else { "h_R" });
    } else if matches!(head, 'C' | 'c' | 'D') {
        add(&mut out, &format!("h_{head}"));
    }
    Ok(out)
}

/// `describe(code, lang)`: lang "grc" is Greek, anything else Hebrew/Aramaic.
pub fn describe(code: Option<&str>, lang: &str) -> Result<Parsing, MorphError> {
    let code = py_strip(code.unwrap_or(""));
    if code.is_empty() {
        return Ok(Parsing {
            code: String::new(),
            hu: String::new(),
            en: String::new(),
        });
    }
    let groups: Vec<Out> = if lang == "grc" {
        vec![greek(code)?]
    } else {
        let chars: Vec<char> = code.chars().collect();
        let aramaic = chars.first() == Some(&'A');
        let rest: String = chars.iter().skip(1).collect();
        let mut gs = Vec::new();
        for p in rest.split('/') {
            let pc: Vec<char> = p.chars().collect();
            let g = hebrew_part(S(&pc), aramaic)?;
            if !g.is_empty() {
                gs.push(g);
            }
        }
        gs
    };
    let join = |pick: fn(&(&'static str, &'static str)) -> &'static str| {
        groups
            .iter()
            .map(|g| g.iter().map(pick).collect::<Vec<_>>().join(", "))
            .collect::<Vec<_>>()
            .join(" + ")
    };
    Ok(Parsing {
        code: code.to_string(),
        hu: join(|x| x.0),
        en: join(|x| x.1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn examples() {
        let d = describe(Some("V-FAI-2S"), "grc").unwrap();
        assert_eq!(
            d.en,
            "verb, future, active, indicative, singular, 2nd person"
        );
        let d = describe(Some("HR/Ncfsa"), "hbo").unwrap();
        assert_eq!(
            d.en,
            "preposition + noun, feminine, singular, absolute state"
        );
        assert_eq!(describe(None, "grc").unwrap().code, "");
    }

    /// Every distinct (morph code, lang) of verse_tokens against Python's describe().
    #[test]
    fn morph_golden() {
        let path = format!(
            "{}/tests/fixtures/v2/morph.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let rows: Vec<(String, String, Value)> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(rows.len() > 4000);
        for (code, lang, want) in rows {
            let got = describe(Some(&code), &lang);
            if want.get("error").is_some() {
                assert_eq!(got, Err(MorphError), "{code} {lang}");
            } else {
                assert_eq!(
                    serde_json::to_value(got.unwrap()).unwrap(),
                    want,
                    "{code} {lang}"
                );
            }
        }
    }
}
