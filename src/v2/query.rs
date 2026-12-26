//! `urllib.parse.parse_qs` semantics: `&`-separated pairs, `+` is a space, percent-decoding with
//! U+FFFD for invalid UTF-8, and (by default) pairs with an empty value dropped. Handlers read the
//! first value of a key, as Python's `query.get(k, [default])[0]`.

pub struct Query {
    pairs: Vec<(String, String)>,
}

/// `urllib.parse.unquote` (no `+` handling).
pub fn unquote(s: &str) -> String {
    decode_with(s, false)
}

fn decode(s: &str) -> String {
    decode_with(s, true)
}

fn decode_with(s: &str, plus: bool) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' if plus => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = |b: u8| (b as char).to_digit(16);
                match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    (Some(h), Some(l)) => {
                        out.push((h * 16 + l) as u8);
                        i += 3;
                    }
                    _ => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Query {
    /// `parse_qs(raw, keep_blank_values=keep_blank)`.
    pub fn parse(raw: &str, keep_blank: bool) -> Self {
        let mut pairs = Vec::new();
        for item in raw.split('&') {
            if item.is_empty() {
                continue;
            }
            let (name, value) = match item.split_once('=') {
                Some((n, v)) => (n, v),
                None if keep_blank => (item, ""),
                None => continue,
            };
            if !value.is_empty() || keep_blank {
                pairs.push((decode(name), decode(value)));
            }
        }
        Query { pairs }
    }

    /// First value of `key`, as `query.get(key, [None])[0]`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_qs_semantics() {
        let q = Query::parse(
            "translation=&scope=Pericope&osis=John.3.16&osis=x&a+b=c%20d&bad=%zz&flag",
            false,
        );
        assert_eq!(q.get("translation"), None);
        assert_eq!(q.get("scope"), Some("Pericope"));
        assert_eq!(q.get("osis"), Some("John.3.16"));
        assert_eq!(q.get("a b"), Some("c d"));
        assert_eq!(q.get("bad"), Some("%zz"));
        assert_eq!(q.get("flag"), None);
        let k = Query::parse("translation=&flag", true);
        assert_eq!(k.get("translation"), Some(""));
        assert_eq!(k.get("flag"), Some(""));
        assert_eq!(
            Query::parse("t=%C3%A1%ff", false).get("t"),
            Some("á\u{fffd}")
        );
        assert_eq!(Query::parse("t=%4", false).get("t"), Some("%4"));
        assert_eq!(Query::parse("t=a%", false).get("t"), Some("a%"));
    }
}
