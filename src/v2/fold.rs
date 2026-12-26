//! `fold()` (accent-free comparison form) and `\w` edge stripping, with Python's Unicode behaviour
//! taken from generated tables (data/unicode.rs), so no normalization crate is needed (plan §5).

use super::data::unicode::{DIGIT_RANGES, FOLD_DROP, FOLD_MAP, WORD_RANGES};

fn in_ranges(ranges: &[(u32, u32)], cp: u32) -> bool {
    let i = ranges.partition_point(|&(a, _)| a <= cp);
    i > 0 && ranges[i - 1].1 >= cp
}

/// Value of a Unicode decimal digit (Python `re` `\d`, accepted by `int()`).
pub fn decimal_value(c: char) -> Option<u32> {
    if c.is_ascii_digit() {
        return Some(c as u32 - '0' as u32);
    }
    let cp = c as u32;
    let i = DIGIT_RANGES.partition_point(|&(a, _)| a <= cp);
    (i > 0 && DIGIT_RANGES[i - 1].1 >= cp).then(|| (cp - DIGIT_RANGES[i - 1].0) % 10)
}

pub fn is_decimal(c: char) -> bool {
    decimal_value(c).is_some()
}

/// Python `re` `\w` (str pattern) for one char.
pub fn is_word(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || c == '_';
    }
    in_ranges(&WORD_RANGES, c as u32)
}

/// `re.sub(r"^[^\w]+|[^\w]+$", "", s)`.
pub fn strip_non_word_edges(s: &str) -> &str {
    s.trim_matches(|c: char| !is_word(c))
}

/// Python's fold(): `re.sub(r"[^a-z0-9 ]+", " ", NFD(lower(text)) - Mn).strip()`.
/// Each char maps to ASCII text, to nothing, or to "non-matching"; a run of non-matching chars is
/// one space, as the regex makes it; spaces already present are kept.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    let push_nonmatch = |out: &mut String, in_run: &mut bool| {
        if !*in_run {
            out.push(' ');
            *in_run = true;
        }
    };
    for c in text.chars() {
        if c.is_ascii() {
            let l = c.to_ascii_lowercase();
            if l.is_ascii_lowercase() || l.is_ascii_digit() || l == ' ' {
                out.push(l);
                in_run = false;
            } else {
                push_nonmatch(&mut out, &mut in_run);
            }
            continue;
        }
        let cp = c as u32;
        if let Ok(i) = FOLD_MAP.binary_search_by_key(&cp, |&(k, _)| k) {
            out.push_str(FOLD_MAP[i].1);
            in_run = false;
        } else if in_ranges(&FOLD_DROP, cp) {
            // dropped (combining mark): does not end a run of non-matching chars
        } else {
            push_nonmatch(&mut out, &mut in_run);
        }
    }
    out.trim_matches(' ').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/tests/fixtures/v2/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    #[test]
    fn fold_golden() {
        let rows: Vec<(String, String)> = serde_json::from_str(&fixture("fold.json")).unwrap();
        let bad: Vec<_> = rows
            .iter()
            .filter(|(i, o)| &fold(i) != o)
            .take(10)
            .collect();
        assert!(bad.is_empty(), "{} rows; mismatches: {bad:?}", rows.len());
        assert_eq!(fold("Ján"), "jan");
        assert_eq!(fold("1. Kor"), "1  kor");
    }

    #[test]
    fn word_edges_golden() {
        let rows: Vec<(String, String)> =
            serde_json::from_str(&fixture("word_edges.json")).unwrap();
        let bad: Vec<_> = rows
            .iter()
            .filter(|(i, o)| strip_non_word_edges(i) != o)
            .take(10)
            .collect();
        assert!(bad.is_empty(), "{} rows; mismatches: {bad:?}", rows.len());
    }
}
