//! Route `lexicon`: a Strong's number in the query -> its concordance, by TF-IDF weight (plan §3.9).

use super::{Hit, Passage};
use crate::v2::error::ApiResult;
use crate::v2::occurrences::Found;
use crate::v2::verse::{Texts, passage_verse, verse_row};

pub fn assemble<'a>(
    found: &'a [Found],
    trans: &'static str,
) -> ApiResult<(Vec<Passage<'a>>, Vec<Hit>)> {
    let mut hits = Vec::with_capacity(found.len());
    let mut passages = Vec::with_capacity(found.len());
    for (i, o) in found.iter().enumerate() {
        let texts = o.row.as_ref().map(|r| Texts {
            text: r.text.as_deref(),
            text_plain: r.text_plain.as_deref(),
        });
        let v_row = verse_row(&o.osis, trans, texts);
        let title = v_row.pericope_title;
        let ref_ = v_row.ref_.clone();
        hits.push(Hit {
            pericope_title: Some(title.map(str::to_string)),
            verse: v_row,
            rank: i + 1,
            score: o.similarity,
            vector_cosine: None,
            rrf_breakdown: None,
        });
        if let Some(mut e) = passage_verse(
            &o.osis,
            trans,
            texts,
            o.row.as_ref().and_then(|r| r.words.as_deref()),
            o.row.as_ref().and_then(|r| r.names.as_deref()),
        )? {
            e.is_hit = Some(true);
            e.gap_before = Some(false);
            passages.push(Passage {
                rank: passages.len() + 1,
                view: "verse",
                title,
                ref_,
                translation: trans,
                anchor_osis: o.osis.clone(),
                total_verses: 1,
                truncated: false,
                score: o.similarity,
                vector_cosine: None,
                best_level: None,
                ranks: None,
                hit_count: 1,
                verses: vec![e],
                match_: None,
            });
        }
    }
    Ok((passages, hits))
}
