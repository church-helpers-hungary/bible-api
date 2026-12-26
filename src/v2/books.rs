//! The 66 books (compiled from Python's BOOKS_BY_OSIS / BOOKS_BY_ORD, §4).

use serde::Serialize;

use super::data::books::{BOOKS, BOOKS_LIST, book_index};

/// Field order = Python dict order {ord, osis, testament, name_hu, name_en}.
#[derive(Debug, Serialize, PartialEq)]
pub struct Book {
    pub ord: u32,
    pub osis: &'static str,
    pub testament: &'static str,
    pub name_hu: &'static str,
    pub name_en: &'static str,
}

/// Exact, case-sensitive OSIS code (`BOOKS_BY_OSIS[osis]`).
pub fn by_osis(osis: &str) -> Option<&'static Book> {
    book_index(osis).map(|i| &BOOKS[i])
}

pub fn by_ord(ord: i128) -> Option<&'static Book> {
    if (1..=66).contains(&ord) {
        Some(&BOOKS[(ord - 1) as usize])
    } else {
        None
    }
}

/// `/v2/books`: Python's `list(BOOKS_BY_ORD.values())` order.
pub fn list() -> impl Iterator<Item = &'static Book> {
    BOOKS_LIST.iter().map(|&o| &BOOKS[o as usize - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invariants() {
        assert_eq!(BOOKS.len(), 66);
        for (i, b) in BOOKS.iter().enumerate() {
            assert_eq!(b.ord as usize, i + 1);
            assert_eq!(by_osis(b.osis), Some(b));
        }
        let mut seen: Vec<u8> = BOOKS_LIST.to_vec();
        seen.sort();
        assert_eq!(seen, (1..=66).collect::<Vec<u8>>());
        assert_eq!(by_osis("John").unwrap().ord, 43);
        assert_eq!(by_osis("john"), None);
        assert_eq!(by_ord(43).unwrap().osis, "John");
        assert_eq!(by_ord(0), None);
    }
}
