//! `get_pericope_for_osis` over the compiled heading sets (plan §3.10, §4).

use super::data::headings::{Heading, heading_set};
use super::ids::base_vid;

/// Heading set for a translation, Python's rule: bsb for bsb/kjv, its own set for ruf and efo,
/// else rk2011 (karoli1908, rk2011, uf, knb and the original-language texts).
fn set_for(trans: &str) -> (&'static [Heading], &'static [u32]) {
    let t = trans.to_lowercase();
    let tid = match t.as_str() {
        "bsb" | "kjv" => "bsb",
        "ruf" => "ruf",
        "efo" => "efo",
        _ => "rk2011",
    };
    // without the licensed sets (docs/LICENSED_DATA.md) every translation uses the BSB sections
    heading_set(tid)
        .or_else(|| heading_set("bsb"))
        .expect("compiled heading set")
}

/// First heading in (start, end) order whose range contains the verse id, as Python's linear scan.
/// Index into the set, or None.
pub fn heading_index(vid: i128, trans: &str) -> Option<(usize, &'static Heading)> {
    let (set, maxend) = set_for(trans);
    // candidates: every heading starting at or before vid
    let k = set.partition_point(|h| (h.0 as i128) <= vid);
    // earliest of them whose end reaches vid: the first index where the running max end >= vid
    let i = maxend.partition_point(|&m| (m as i128) < vid);
    (i < k).then(|| (i, &set[i]))
}

/// `(s_osis, e_osis, title)`; `(osis, osis, None)` when no heading contains the verse.
pub fn pericope_for(osis: &str, trans: &str) -> (String, String, Option<&'static str>) {
    let vid = base_vid(osis);
    if vid != 0
        && let Some((_, h)) = heading_index(vid, trans)
    {
        return (h.2.to_string(), h.3.to_string(), Some(h.4));
    }
    (osis.to_string(), osis.to_string(), None)
}

/// Title only (`get_pericope_for_osis(...)[2]`).
pub fn title_for(osis: &str, trans: &str) -> Option<&'static str> {
    let vid = base_vid(osis);
    if vid == 0 {
        return None;
    }
    heading_index(vid, trans).map(|(_, h)| h.4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn sets_sorted() {
        for tid in ["rk2011", "bsb", "ruf", "efo"] {
            let Some((set, maxend)) = heading_set(tid) else {
                assert!(!cfg!(licensed_headings) && tid != "bsb");
                continue;
            };
            assert!(
                set.windows(2).all(|w| (w[0].0, w[0].1) <= (w[1].0, w[1].1)),
                "{tid} sorted"
            );
            assert_eq!(set.len(), maxend.len());
        }
        #[cfg(licensed_headings)]
        assert_eq!(heading_set("rk2011").unwrap().0.len(), 1686);
        assert_eq!(heading_set("bsb").unwrap().0.len(), 3086);
    }

    /// Python's answer for every verse id in the database x 3 heading sets (run-length encoded).
    #[test]
    fn pericope_golden() {
        let path = format!(
            "{}/tests/fixtures/v2/pericopes.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let fx: HashMap<String, Vec<(i64, i64)>> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let path = format!("{}/tests/fixtures/v2/vids.json", env!("CARGO_MANIFEST_DIR"));
        let vids: Vec<i64> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        for (tid, rle) in &fx {
            if heading_set(tid).is_none() {
                continue; // licensed set, not in the public repository
            }
            let mut j = 0;
            let mut checked = 0;
            for &vid in &vids {
                while j + 1 < rle.len() && rle[j + 1].0 <= vid {
                    j += 1;
                }
                let want = rle[j].1;
                let got = heading_index(vid as i128, tid).map_or(-1, |(i, _)| i as i64);
                assert_eq!(got, want, "{tid} vid {vid}");
                checked += 1;
            }
            assert!(checked > 30_000);
        }
    }

    #[test]
    fn examples() {
        let (s, e, t) = pericope_for("John.3.16", "rk2011");
        assert!(t.is_some() && s.starts_with("John.3.") && e.starts_with("John.3."));
        assert_eq!(
            pericope_for("John.3", "rk2011"),
            ("John.3".into(), "John.3".into(), None)
        );
    }
}
