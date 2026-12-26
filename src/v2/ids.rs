//! Id arithmetic, identical to local_api.py (plan §2):
//! verse id = book_ord·10⁶ + chapter·10³ + verse, row id = translation_ord·10⁸ + verse id,
//! Strong id = 10⁶ + n (G) / 2·10⁶ + n (H).

use super::books;
use super::pyfmt::py_int;

pub const ROW: i128 = 100_000_000;

/// `TRANS_ORDS.get(t.lower(), 2)`.
pub fn trans_ord(t: &str) -> i128 {
    match t.to_lowercase().as_str() {
        "karoli1908" => 1,
        "rk2011" => 2,
        "kjv" => 3,
        "bsb" => 4,
        "sblgnt" => 5,
        "wlc" => 6,
        "uf" => 7,
        "ruf" => 8,
        "knb" => 9,
        "efo" => 10,
        _ => 2,
    }
}

/// `_osis_to_base_vid(osis)`: 0 on bad input; an unknown book counts as ord 0.
pub fn base_vid(osis: &str) -> i128 {
    let parts: Vec<&str> = osis.split('.').collect();
    if parts.len() != 3 {
        return 0;
    }
    let b_ord = books::by_osis(parts[0]).map_or(0, |b| b.ord as i128);
    match (py_int(parts[1]), py_int(parts[2])) {
        (Some(c), Some(v)) => b_ord * 1_000_000 + c * 1_000 + v,
        _ => 0,
    }
}

/// `osis_to_verse_id(trans, osis)`: None on bad input or unknown book.
pub fn row_id(trans: &str, osis: &str) -> Option<i128> {
    let parts: Vec<&str> = osis.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let b = books::by_osis(parts[0])?;
    let c = py_int(parts[1])?;
    let v = py_int(parts[2])?;
    Some(trans_ord(trans) * ROW + b.ord as i128 * 1_000_000 + c * 1_000 + v)
}

/// "Book.C.V" of a verse or row id (`id % 10⁸`); the book part is "None" for an unknown ord,
/// as Python's f-string of `b_info.get('osis')` would print.
pub fn osis_of(id: i128) -> String {
    let rem = id.rem_euclid(ROW);
    let b = books::by_ord(rem / 1_000_000).map_or("None", |b| b.osis);
    format!("{}.{}.{}", b, rem % 1_000_000 / 1_000, rem % 1_000)
}

/// Integer id of a Strong's number as stored ("G26" -> 1000026). Only `[GH]` + 1–5 ASCII digits
/// without leading zero (deviation 5: "G0026" is not found, as in Python).
pub fn strong_id(s: &str) -> Option<i64> {
    let (base, digits) = match s.as_bytes().first()? {
        b'G' => (1_000_000, &s[1..]),
        b'H' => (2_000_000, &s[1..]),
        _ => return None,
    };
    if digits.is_empty()
        || digits.len() > 5
        || digits.starts_with('0')
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(base + digits.parse::<i64>().ok()?)
}

/// D1 binds numbers as JS doubles: only ids in the exactly representable range can be looked up.
/// Anything else cannot exist in the table, which callers treat as "no row".
pub fn bindable(id: i128) -> Option<f64> {
    if (0..=(1i128 << 53)).contains(&id) {
        Some(id as f64)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        assert_eq!(base_vid("John.3.16"), 43_003_016);
        assert_eq!(base_vid("Nope.3.16"), 3_016);
        assert_eq!(base_vid("John.3"), 0);
        assert_eq!(base_vid("John.x.1"), 0);
        assert_eq!(row_id("rk2011", "John.3.16"), Some(243_003_016));
        assert_eq!(row_id("BSB", "John.3.16"), Some(443_003_016));
        assert_eq!(row_id("foo", "John.3.16"), Some(243_003_016));
        assert_eq!(row_id("rk2011", "Nope.3.16"), None);
        assert_eq!(osis_of(243_003_016), "John.3.16");
        assert_eq!(osis_of(43_003_016), "John.3.16");
        assert_eq!(osis_of(67_001_001), "None.1.1");
        assert_eq!(trans_ord("efo"), 10);
    }

    #[test]
    fn strong_ids() {
        assert_eq!(strong_id("G26"), Some(1_000_026));
        assert_eq!(strong_id("H3068"), Some(2_003_068));
        assert_eq!(strong_id("G0026"), None);
        assert_eq!(strong_id("G"), None);
        assert_eq!(strong_id("XYZ"), None);
        assert_eq!(strong_id("G123456"), None);
        assert_eq!(strong_id("g26"), None);
    }
}
