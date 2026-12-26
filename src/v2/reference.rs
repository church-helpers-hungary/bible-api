//! `resolve_book`, `parse_reference` (plan §3.9, route `reference`): hand-written scanners with the
//! same matches as Python's `REF_RE` and part regexes (backtracking cases worked out below).

use super::data::aliases::ALIASES;
use super::fold::fold;
use super::pyfmt::py_is_space;

/// Letters of the book-name group: `[A-Za-zÁÉÍÓÖŐÚÜŰáéíóöőúüű]`.
fn is_name_letter(c: char) -> bool {
    c.is_ascii_alphabetic() || "ÁÉÍÓÖŐÚÜŰáéíóöőúüű".contains(c)
}

/// `\d`: any Unicode decimal digit, as Python's `re`.
fn is_digit(c: char) -> bool {
    super::fold::is_decimal(c)
}

/// Exact folded alias, else the unique book whose alias starts with the key (3+ chars).
pub fn resolve_book(name: &str) -> Option<&'static str> {
    let key: String = fold(name).chars().filter(|&c| c != ' ').collect();
    if key.is_empty() {
        return None;
    }
    if let Ok(i) = ALIASES.binary_search_by(|(k, _)| (*k).cmp(key.as_str())) {
        return Some(ALIASES[i].1);
    }
    if key.chars().count() >= 3 {
        let mut found: Option<&'static str> = None;
        for (k, osis) in ALIASES.iter() {
            if k.starts_with(key.as_str()) {
                match found {
                    None => found = Some(osis),
                    Some(f) if f == *osis => {}
                    Some(_) => return None,
                }
            }
        }
        return found;
    }
    None
}

fn skip_ws(s: &[char], mut i: usize) -> usize {
    while i < s.len() && py_is_space(s[i]) {
        i += 1;
    }
    i
}

fn skip_letters(s: &[char], mut i: usize) -> usize {
    while i < s.len() && is_name_letter(s[i]) {
        i += 1;
    }
    i
}

fn skip_digits(s: &[char], mut i: usize) -> usize {
    while i < s.len() && is_digit(s[i]) {
        i += 1;
    }
    i
}

/// `REF_RE.match(q)` -> (group 1, group 2 or ""). Shorter letter runs and \s* splits cannot lead to
/// a match (the next char would be a letter or a space where neither is allowed), so only the
/// optional second word needs both alternatives tried, greedy first.
pub fn match_ref(q: &str) -> Option<(String, String)> {
    let s: Vec<char> = q.chars().collect();
    let start = skip_ws(&s, 0);
    let mut i = start;
    if i < s.len() && matches!(s[i], '1' | '2' | '3') {
        i = skip_ws(&s, i + 1);
        if i < s.len() && s[i] == '.' {
            i += 1;
        }
        i = skip_ws(&s, i);
    }
    let l_end = skip_letters(&s, i);
    if l_end == i {
        return None;
    }
    let mut g1_end = l_end;
    if g1_end < s.len() && s[g1_end] == '.' {
        g1_end += 1;
    }
    let tail = |g1_end: usize| -> Option<(String, String)> {
        let j = skip_ws(&s, g1_end);
        let g1: String = s[start..g1_end].iter().collect();
        if j == s.len() {
            return Some((g1, String::new()));
        }
        if is_digit(s[j]) {
            let rest: String = s[j..].iter().collect();
            // `.` does not match "\n"; `$` would only allow a final newline, which a stripped q lacks
            if rest.contains('\n') {
                return None;
            }
            return Some((g1, rest));
        }
        None
    };
    // optional second word: \s+ letters+
    let w = skip_ws(&s, g1_end);
    if w > g1_end {
        let w_end = skip_letters(&s, w);
        if w_end > w
            && let Some(m) = tail(w_end)
        {
            return Some(m);
        }
    }
    tail(g1_end)
}

/// `re.split(r"\s*<sep>\s*", s)`: pieces with the whitespace next to each separator removed.
fn split_trim(s: &str, sep: char) -> Vec<&str> {
    let pieces: Vec<&str> = s.split(sep).collect();
    let n = pieces.len();
    pieces
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let p = if i > 0 {
                p.trim_start_matches(py_is_space)
            } else {
                p
            };
            if i + 1 < n {
                p.trim_end_matches(py_is_space)
            } else {
                p
            }
        })
        .collect()
}

fn int(digits: &[char]) -> Option<i128> {
    if digits.len() > 30 {
        return None; // Python would overflow SQLite later; never a reference here
    }
    super::pyfmt::py_int(&digits.iter().collect::<String>())
}

/// One `;` part: `C-C2`, `C[,.:]items` or bare `C`.
enum Part {
    Chapters(i128, i128),
    Verses(i128, String),
    Bare(i128),
}

fn parse_part(p: &str) -> Option<Part> {
    let s: Vec<char> = p.chars().collect();
    let d = skip_digits(&s, 0);
    if d == 0 {
        return None;
    }
    let ch = int(&s[..d])?;
    // alt 1: \s*-\s*(\d+)\s*$
    let k = skip_ws(&s, d);
    if k < s.len() && s[k] == '-' {
        let a = skip_ws(&s, k + 1);
        let b = skip_digits(&s, a);
        if b > a && skip_ws(&s, b) == s.len() {
            return Some(Part::Chapters(ch, int(&s[a..b])?));
        }
    }
    // alt 2: \s*[,.:]\s*(.+)$
    if k < s.len() && matches!(s[k], ',' | '.' | ':') {
        let mut a = skip_ws(&s, k + 1);
        if a == s.len() && a > k + 1 {
            a -= 1; // (.+) takes the last space back
        }
        if a < s.len() {
            return Some(Part::Verses(ch, s[a..].iter().collect()));
        }
    }
    // alt 3: \s*$
    if k == s.len() {
        return Some(Part::Bare(ch));
    }
    None
}

/// `^(\d+)(?:\s*-\s*(\d+))?$` for one verse item.
fn parse_item(it: &str) -> Option<(i128, i128)> {
    let s: Vec<char> = it.chars().collect();
    let d = skip_digits(&s, 0);
    if d == 0 {
        return None;
    }
    let v1 = int(&s[..d])?;
    if d == s.len() {
        return Some((v1, v1));
    }
    let a = skip_ws(&s, d);
    if a < s.len() && s[a] == '-' {
        let b = skip_ws(&s, a + 1);
        let e = skip_digits(&s, b);
        if e > b && e == s.len() {
            return Some((v1, int(&s[b..e])?));
        }
    }
    None
}

/// `parse_reference(q)`: (book osis, [(chapter, v_from, v_to)]) or None.
/// (chapter, first verse, last verse) spans of a reference.
pub type Ranges = Vec<(i128, i128, i128)>;

pub fn parse_reference(q: &str) -> Option<(&'static str, Ranges)> {
    let (g1, g2) = match_ref(q)?;
    let book = resolve_book(&g1);
    let rest = super::pyfmt::py_strip(&g2);
    let book = book?;
    if rest.is_empty() {
        return None;
    }
    let mut ranges = Vec::new();
    let mut cur_ch: Option<i128> = None;
    for part in split_trim(rest, ';').into_iter().filter(|p| !p.is_empty()) {
        match parse_part(part)? {
            Part::Chapters(ch, c2) => {
                for c in ch..=c2.min(ch + 30) {
                    ranges.push((c, 1, 999));
                }
                cur_ch = None;
            }
            Part::Bare(ch) => {
                if let (Some(c), false) = (cur_ch, ranges.is_empty()) {
                    ranges.push((c, ch, ch));
                } else {
                    ranges.push((ch, 1, 999));
                    cur_ch = None;
                }
            }
            Part::Verses(ch, items) => {
                cur_ch = Some(ch);
                for it in split_trim(&items, ',') {
                    let (v1, v2) = parse_item(it)?;
                    ranges.push((ch, v1, v2));
                }
            }
        }
    }
    if ranges.is_empty() {
        return None;
    }
    Some((book, ranges))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn examples() {
        assert_eq!(resolve_book("Ján"), Some("John"));
        assert_eq!(resolve_book("1. Kor"), Some("1Cor"));
        assert_eq!(resolve_book("Kor"), None);
        assert_eq!(
            parse_reference("Jn 3,16-18"),
            Some(("John", vec![(3, 16, 18)]))
        );
        assert_eq!(
            parse_reference("Jn 3.12,1-20"),
            Some(("John", vec![(3, 12, 12), (3, 1, 20)]))
        );
        assert_eq!(
            parse_reference("Ján 3,16; 17"),
            Some(("John", vec![(3, 16, 16), (3, 17, 17)]))
        );
        assert_eq!(parse_reference("Ján 3 16"), None);
        assert_eq!(parse_reference("szeretet"), None);
    }

    /// Python's parse_reference / resolve_book on the plan's inputs and generated variants.
    #[test]
    fn references_golden() {
        let path = format!(
            "{}/tests/fixtures/v2/references.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let rows: Vec<(String, Value, Value)> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(rows.len() > 200);
        for (q, want_book, want) in rows {
            let m = match_ref(&q).map(|(g1, _)| resolve_book(&g1));
            let got_book = match m {
                Some(Some(b)) => Value::from(b),
                _ => Value::Null,
            };
            assert_eq!(got_book, want_book, "resolve {q:?}");
            let got = match parse_reference(&q) {
                None => Value::Null,
                Some((b, r)) => serde_json::json!([
                    b,
                    r.iter()
                        .map(|&(c, a, z)| [c as i64, a as i64, z as i64])
                        .collect::<Vec<_>>()
                ]),
            };
            assert_eq!(got, want, "parse {q:?}");
        }
    }
}
