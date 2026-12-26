//! `format_definition()` (plan §3.3): dictionary entries as plain lines. Python's four `re.sub`
//! calls use lookaheads (absent from the `regex` crate), so each is a small hand-written scanner
//! with the same leftmost, non-overlapping matching. Golden-tested on every lexicon row.

use super::pyfmt::{py_is_space, py_strip};

/// Python `re` `\d`: any Unicode decimal digit.
fn is_digit(c: char) -> bool {
    super::fold::is_decimal(c)
}

/// `re.sub(r"<br\s*/?>", "\n", t, flags=re.I)`
fn br_to_newline(t: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(t.len());
    let mut i = 0;
    while i < t.len() {
        if t[i] == '<'
            && i + 2 < t.len()
            && matches!(t[i + 1], 'b' | 'B')
            && matches!(t[i + 2], 'r' | 'R')
        {
            let mut j = i + 3;
            while j < t.len() && py_is_space(t[j]) {
                j += 1;
            }
            if j < t.len() && t[j] == '/' {
                j += 1;
            }
            if j < t.len() && t[j] == '>' {
                out.push('\n');
                i = j + 1;
                continue;
            }
        }
        out.push(t[i]);
        i += 1;
    }
    out
}

/// `re.sub(r"<[^>]+>", "", t)`
fn drop_tags(t: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(t.len());
    let mut i = 0;
    while i < t.len() {
        if t[i] == '<'
            && let Some(off) = t[i + 1..].iter().position(|&c| c == '>')
            && off >= 1
        {
            i = i + 1 + off + 1;
            continue;
        }
        out.push(t[i]);
        i += 1;
    }
    out
}

/// Lookahead `[IVX0-9a-z]+\.` at position k.
fn abbott_point_at(t: &[char], k: usize) -> bool {
    let cls = |c: char| matches!(c, 'I' | 'V' | 'X' | '0'..='9' | 'a'..='z');
    let mut j = k;
    while j < t.len() && cls(t[j]) {
        j += 1;
    }
    j > k && j < t.len() && t[j] == '.'
}

/// `re.sub(r"\s*__(?=[IVX0-9a-z]+\.)", "\n", t)`
fn abbott_points(t: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(t.len());
    let mut i = 0;
    while i < t.len() {
        let mut j = i;
        while j < t.len() && py_is_space(t[j]) {
            j += 1;
        }
        if j + 1 < t.len() && t[j] == '_' && t[j + 1] == '_' && abbott_point_at(t, j + 2) {
            out.push('\n');
            i = j + 2;
            continue;
        }
        out.push(t[i]);
        i += 1;
    }
    out
}

/// Lookahead `\d+[a-z]?\d*[a-z]?\) ` at position k (with the regex's backtracking).
fn bdb_point_at(t: &[char], k: usize) -> bool {
    let get = |i: usize| t.get(i).copied();
    let lower = |c: Option<char>| c.is_some_and(|c| c.is_ascii_lowercase());
    let digit = |c: Option<char>| c.is_some_and(is_digit);
    let mut d1 = k;
    while digit(get(d1)) {
        d1 += 1;
    }
    // try every split the backtracking engine would try; the grammar is tiny
    for e1 in (k + 1..=d1).rev() {
        for a in [lower(get(e1)), false] {
            let p = if a { e1 + 1 } else { e1 };
            if a && !lower(get(e1)) {
                continue;
            }
            let mut d2 = p;
            while digit(get(d2)) {
                d2 += 1;
            }
            for e2 in (p..=d2).rev() {
                for b in [lower(get(e2)), false] {
                    let q = if b { e2 + 1 } else { e2 };
                    if get(q) == Some(')') && get(q + 1) == Some(' ') {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// `re.sub(r"\s+(?=\d+[a-z]?\d*[a-z]?\) )", "\n", t)`
fn bdb_points(t: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(t.len());
    let mut i = 0;
    while i < t.len() {
        if py_is_space(t[i]) {
            let mut j = i;
            while j < t.len() && py_is_space(t[j]) {
                j += 1;
            }
            if bdb_point_at(t, j) {
                out.push('\n');
                i = j;
                continue;
            }
        }
        out.push(t[i]);
        i += 1;
    }
    out
}

pub fn format_definition(text: Option<&str>) -> String {
    let t: Vec<char> = text.unwrap_or("").chars().collect();
    let t = bdb_points(&abbott_points(&drop_tags(&br_to_newline(&t))));
    let s: String = t.into_iter().collect();
    s.split('\n')
        .map(py_strip)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn examples() {
        let f = |s: &str| format_definition(Some(s));
        assert_eq!(f("a<br/>b<BR >c<br>d"), "a\nb\nc\nd");
        assert_eq!(f("x <i>y</i> <> z"), "x y <> z");
        assert_eq!(
            f("love __I. one __1. two __a. three ____II. four"),
            "love\nI. one\n1. two\na. three __\nII. four"
        );
        assert_eq!(
            f("love 1) a 1a) b 1a1) c 2x) d 3 ) e"),
            "love\n1) a\n1a) b\n1a1) c\n2x) d 3 ) e"
        );
        assert_eq!(f(""), "");
        assert_eq!(format_definition(None), "");
    }

    #[test]
    fn definitions_golden() {
        use std::io::Read;
        let path = format!(
            "{}/tests/fixtures/v2/definitions.json.gz",
            env!("CARGO_MANIFEST_DIR")
        );
        let mut js = String::new();
        flate2::read::GzDecoder::new(std::fs::File::open(path).unwrap())
            .read_to_string(&mut js)
            .unwrap();
        let rows: Vec<(String, Option<String>, String)> = serde_json::from_str(&js).unwrap();
        assert_eq!(rows.len(), 19_570);
        for (s, input, want) in &rows {
            assert_eq!(&format_definition(input.as_deref()), want, "{s}");
        }
    }
}
