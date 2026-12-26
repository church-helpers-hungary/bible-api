//! Python built-in semantics the JSON contract depends on: `str.strip()`, `int(str)`, `round(x, n)`,
//! `str.isdigit()`.

/// `str.isspace()` for one char: Rust's White_Space set plus U+001C..U+001F (Python counts the
/// information separators as whitespace, Unicode does not).
pub fn py_is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `s.strip()` without arguments.
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(py_is_space)
}

/// `s.strip(chars)`.
pub fn py_strip_chars<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_matches(|c: char| chars.contains(c))
}

/// `int(s)` for a str: optional surrounding whitespace, optional sign, Unicode decimal digits with
/// single underscores between them. `None` where Python raises ValueError. i128 holds every value
/// the id arithmetic can produce from realistic input; longer numbers are `None` too.
pub fn py_int(s: &str) -> Option<i128> {
    let t = py_strip(s);
    let (neg, digits) = match t.as_bytes().first()? {
        b'+' => (false, &t[1..]),
        b'-' => (true, &t[1..]),
        _ => (false, t),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    let mut v: i128 = 0;
    for c in digits.chars() {
        match c {
            '_' => {}
            _ => {
                let d = super::fold::decimal_value(c)?;
                v = v.checked_mul(10)?.checked_add(d as i128)?;
            }
        }
    }
    Some(if neg { -v } else { v })
}

/// `s.isdigit()` for the strings `int()` can then parse (decimal digits; Python's isdigit also
/// accepts superscripts, on which its following `int()` raises).
pub fn py_isdigit(s: &str) -> bool {
    !s.is_empty() && s.chars().all(super::fold::is_decimal)
}

/// Python 3 `round(x, n)`: rounds the exact binary value half-to-even. Rust's `{:.n}` formatting
/// does exactly that (it rounds the exact decimal expansion), so format and parse back.
pub fn round_py(x: f64, n: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{x:.n$}").parse().unwrap_or(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_matches_python() {
        assert_eq!(py_strip("  a b \t\n"), "a b");
        assert_eq!(py_strip("\u{1c}x\u{1f}"), "x");
        assert_eq!(py_strip("\u{a0}x\u{3000}"), "x");
        assert_eq!(py_strip("\u{200b}x"), "\u{200b}x");
        assert_eq!(
            py_strip_chars(".,ἀγάπη·", ".,;:·׃ \u{2019}\u{201d}\u{201c}"),
            "ἀγάπη"
        );
    }

    #[test]
    fn int_matches_python() {
        assert_eq!(py_int("16"), Some(16));
        assert_eq!(py_int(" 007 "), Some(7));
        assert_eq!(py_int("-1"), Some(-1));
        assert_eq!(py_int("+3"), Some(3));
        assert_eq!(py_int("1_000"), Some(1000));
        assert_eq!(py_int("1__0"), None);
        assert_eq!(py_int("_1"), None);
        assert_eq!(py_int(""), None);
        assert_eq!(py_int("3a"), None);
        assert_eq!(py_int("1.5"), None);
        assert_eq!(py_int("٣٤"), Some(34));
        assert_eq!(py_int("²"), None);
    }

    #[test]
    fn round_half_even_on_binary_value() {
        assert_eq!(round_py(2.675, 2), 2.67); // 2.67499999... in binary
        assert_eq!(round_py(0.125, 2), 0.12); // exact tie -> even
        assert_eq!(round_py(0.375, 2), 0.38);
        assert_eq!(round_py(1.0005, 3), 1.0); // 1.000499999...
        assert_eq!(round_py(1.0 / 61.0, 4), 0.0164);
        assert_eq!(round_py(-0.5, 0), -0.0);
    }

    #[test]
    fn isdigit() {
        assert!(py_isdigit("12"));
        assert!(!py_isdigit(""));
        assert!(!py_isdigit("1a"));
        assert!(!py_isdigit("-1"));
    }
}
