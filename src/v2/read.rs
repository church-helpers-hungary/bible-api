//! `GET /v2/read/{book}` and `/v2/read/{book}/{chapter}` (plan §3.8).

use serde::Serialize;
use worker::D1Database;

use super::books::{self, Book};
use super::error::{ApiError, ApiResult};
use super::headings::title_for;
use super::ids::{ROW, trans_ord};
use super::store::{self, ChapterStat, JoinedRow};
use super::verse::{PassageVerse, Texts, passage_verse};

#[derive(Serialize)]
struct BookResponse {
    book: &'static Book,
    chapters: i64,
    verse_counts: Vec<i64>,
}

#[derive(Serialize)]
struct ChapterResponse<'a> {
    book: &'static Book,
    chapter: i128,
    chapters: i64,
    translation: &'a str,
    verses: Vec<PassageVerse<'a>>,
}

/// `chapters` (Python's chapter_count: the highest chapter with any row) and verse counts 1..=n.
fn counts(stats: &[ChapterStat]) -> (i64, Vec<i64>) {
    let n = stats.iter().map(|s| s.ch as i64).max().unwrap_or(0);
    let mut v = vec![0; n.max(0) as usize];
    for s in stats {
        let c = s.ch as i64;
        if c >= 1 {
            v[(c - 1) as usize] = s.last as i64;
        }
    }
    (n, v)
}

fn book_or_404(book: &str) -> ApiResult<&'static Book> {
    books::by_osis(book).ok_or_else(|| ApiError::not_found(format!("Unknown book {book}")))
}

pub async fn book(db: &D1Database, book: &str, trans: &str) -> ApiResult<Vec<u8>> {
    let b = book_or_404(book)?;
    let base = trans_ord(trans) * ROW + b.ord as i128 * 1_000_000;
    let res = store::batch(db, vec![store::chapter_stats_stmt(db, base)?]).await?;
    let stats: Vec<ChapterStat> = store::rows(&res[0])?;
    let (chapters, verse_counts) = counts(&stats);
    Ok(serde_json::to_vec(&BookResponse {
        book: b,
        chapters,
        verse_counts,
    })?)
}

/// Python's `int()` of an all-digit string, as text (leading zeros dropped).
fn canonical_int(digits: &str) -> &str {
    let t = digits.trim_start_matches('0');
    if t.is_empty() { "0" } else { t }
}

pub async fn chapter(
    db: &D1Database,
    book: &str,
    chapter_digits: &str,
    trans: &str,
) -> ApiResult<Vec<u8>> {
    let b = book_or_404(book)?;
    let ch_text = canonical_int(chapter_digits);
    let not_found = || ApiError::not_found(format!("{book} {ch_text} not found"));
    let base = trans_ord(trans) * ROW + b.ord as i128 * 1_000_000;
    // Python computes base + ch·1000 with unbounded ints: a chapter number past 999 lands in a later
    // book's id range (kept, quirk). A number too large for exact D1 binding can match no row.
    let ch: i128 = match ch_text.parse::<i128>() {
        Ok(c) if c < (1i128 << 40) => c,
        _ => return Err(not_found()),
    };
    let cbase = base + ch * 1_000;
    let res = store::batch(
        db,
        vec![
            store::chapter_stats_stmt(db, base)?,
            store::joined_range_stmt(db, cbase + 1, cbase + 999)?,
        ],
    )
    .await?;
    let stats: Vec<ChapterStat> = store::rows(&res[0])?;
    let rows: Vec<JoinedRow> = store::rows(&res[1])?;
    let last = rows.iter().map(|r| r.row_id() - cbase).max().unwrap_or(0);
    if last <= 0 {
        return Err(not_found());
    }
    let (chapters, _) = counts(&stats);
    let mut verses = Vec::with_capacity(rows.len());
    for r in &rows {
        let v = r.row_id() - cbase;
        let osis = format!("{book}.{ch_text}.{v}");
        let texts = Texts {
            text: r.text.as_deref(),
            text_plain: r.text_plain.as_deref(),
        };
        if let Some(mut e) = passage_verse(
            &osis,
            trans,
            Some(texts),
            r.words.as_deref(),
            r.names.as_deref(),
        )? {
            e.title = Some(title_for(&osis, trans));
            verses.push(e);
        }
    }
    Ok(serde_json::to_vec(&ChapterResponse {
        book: b,
        chapter: ch,
        chapters,
        translation: trans,
        verses,
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verse_counts() {
        let s = |ch, last| ChapterStat { ch, last };
        assert_eq!(counts(&[s(1.0, 51.0), s(3.0, 36.0)]), (3, vec![51, 0, 36]));
        assert_eq!(counts(&[]), (0, vec![]));
        assert_eq!(counts(&[s(0.0, 4.0), s(1.0, 2.0)]), (1, vec![2]));
        assert_eq!(canonical_int("007"), "7");
        assert_eq!(canonical_int("000"), "0");
    }
}
