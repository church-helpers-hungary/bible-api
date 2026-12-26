//! `GET /v2/entities/{id}?translation=&osis=&vfrom=&vn=` (local_api.entity_details, M14): a person,
//! place, event, ... with its relations from Neo4j (one Cypher query), its dictionary descriptions
//! (D1 `entity_desc`, precomputed), the Hungarian texts (D1 `hu_en`) and a page of its verses (D1),
//! all D1 reads in one batch after the graph query.

use std::collections::{BTreeSet, HashMap};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use worker::D1Database;
use worker::wasm_bindgen::JsValue;

use super::books;
use super::error::{ApiError, ApiResult};
use super::graph::{self, GraphConfig};
use super::hungarian;
use super::ids::{bindable, row_id};
use super::pyfmt::{py_int, py_isdigit};
use super::query::Query;
use super::store::{self, JoinedRow};
use super::verse::{Texts, ref_of};

/// local_api._ENTITY_Q with `e {.*}` narrowed to the keys entity_details reads (the nodes also carry
/// embedding vectors, which would only be transferred and dropped).
const ENTITY_Q: &str = "
MATCH (e:Entity {id: $id})
WITH e, {id: 0} AS _
RETURN e {.id, .kind, .name_en, .name_hu, .gender, .brief, .summary, .article, .lat, .lon, .start_year, .strong, .inferred, .source} AS e,
  [(e)-[r:CHILD_OF]->(p) | p {.id, .name_hu, .name_en, .inferred, uncertain: r.uncertain, nonbiblical: r.source = 'josephus'}] AS parents,
  [(c)-[r:CHILD_OF]->(e) | c {.id, .name_hu, .name_en, .inferred, uncertain: r.uncertain, nonbiblical: r.source = 'josephus'}] AS children,
  [(e)-[r:SIBLING_OF]-(s) | s {.id, .name_hu, .name_en, uncertain: r.uncertain, nonbiblical: r.source = 'josephus'}] AS siblings,
  [(e)-[r:PARTNER_OF]-(s) | s {.id, .name_hu, .name_en, uncertain: r.uncertain, nonbiblical: r.source = 'josephus'}] AS partners,
  [(e)-[:DESCENDANT_OF]->(a) | a {.id, .name_hu, .name_en}] AS ancestors,
  [(e)-[r:MEMBER_OF]->(g) | g {.id, .name_hu, .name_en, nonbiblical: r.source = 'josephus'}] AS groups,
  [(e)-[:FOUNDED_BY]->(f) | f {.id, .name_hu, .name_en}] AS founders,
  [(x)-[:FOUNDED_BY]->(e) | x {.id, .name_hu, .name_en}] AS founded,
  [(e)-[:TOOK_PART_IN]->(ev) | ev {.id, .name_en, .start_year,
      places: [(ev)-[:HAPPENED_AT]->(pl) | pl {.id, .name_hu, .name_en}]}] AS events,
  [(ev)-[:HAPPENED_AT]->(e) | ev {.id, .name_en, .start_year}] AS events_here,
  [(p)-[:TOOK_PART_IN]->(e) | p {.id, .name_hu, .name_en}] AS participants,
  [(e)-[:HAPPENED_AT]->(pl) | pl {.id, .name_hu, .name_en}] AS places,
  [(e)-[:PART_OF]->(x) | x {.id, .name_en, .start_year}] AS part_of,
  [(x)-[:PART_OF]->(e) | x {.id, .name_en, .start_year}] AS parts,
  [(m)-[:MEMBER_OF]->(e) | m {.id, .name_hu, .name_en}][..60] AS members,
  COUNT { (m)-[:MEMBER_OF]->(e) } AS member_count,
  [(e)-[:NAMED_BY]->(l) | l {.strong, .lemma}] AS words,
  [(v)-[m:MENTIONS]->(e) WHERE m.via <> 'group' | v.osis] AS verses
";

const E_KEYS: [&str; 14] = [
    "id",
    "kind",
    "name_en",
    "name_hu",
    "gender",
    "brief",
    "summary",
    "article",
    "lat",
    "lon",
    "start_year",
    "strong",
    "inferred",
    "source",
];

/// `verse_sort_key`: (book ord or 99, int(c), int(v)).
pub fn verse_sort_key(osis: &str) -> (u32, i128, i128) {
    let p: Vec<&str> = osis.split('.').collect();
    let n = |i: usize| p.get(i).and_then(|s| py_int(s)).unwrap_or(0);
    (
        p.first()
            .and_then(|b| books::by_osis(b))
            .map_or(99, |b| b.ord),
        n(1),
        n(2),
    )
}

/// `sorted(xs, key=lambda x: (x.get("start_year") is None, x.get("start_year") or 0))` (stable).
fn sort_by_year(v: &mut Value) {
    if let Value::Array(a) = v {
        let key = |x: &Value| {
            let y = x.get("start_year").filter(|y| !y.is_null());
            (y.is_none(), y.and_then(Value::as_f64).unwrap_or(0.0))
        };
        a.sort_by(|x, y| {
            key(x)
                .partial_cmp(&key(y))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
}

/// TIPNR (STEPBible) book abbreviations in book order; position + 1 = the book's ord.
const STEP_BOOKS: [&str; 66] = [
    "Gen", "Exo", "Lev", "Num", "Deu", "Jos", "Jdg", "Rut", "1Sa", "2Sa", "1Ki", "2Ki", "1Ch",
    "2Ch", "Ezr", "Neh", "Est", "Job", "Psa", "Pro", "Ecc", "Sng", "Isa", "Jer", "Lam", "Ezk",
    "Dan", "Hos", "Jol", "Amo", "Oba", "Jon", "Mic", "Nam", "Hab", "Zep", "Hag", "Zec", "Mal",
    "Mat", "Mrk", "Luk", "Jhn", "Act", "Rom", "1Co", "2Co", "Gal", "Eph", "Php", "Col", "1Th",
    "2Th", "1Ti", "2Ti", "Tit", "Phm", "Heb", "Jas", "1Pe", "2Pe", "1Jn", "2Jn", "3Jn", "Jud",
    "Rev",
];

/// The first verse in a TIPNR id as OSIS: "Philip@Mat.14.3-Luk=G5376H" -> "Matt.14.3".
fn first_ref(id: &str) -> Option<String> {
    let at = id.split_once('@')?.1;
    let r = at.split(['-', '=']).next()?;
    let (b, rest) = r.split_once('.')?;
    let ord = STEP_BOOKS.iter().position(|s| *s == b)? as i128 + 1;
    Some(format!("{}.{rest}", books::by_ord(ord)?.osis))
}

/// Relatives with the same name in one list ("Fülöp, Fülöp") get `ref`, their first verse, so the
/// clients can tell them apart.
fn mark_same_names(v: &mut Value) {
    let Value::Array(a) = v else { return };
    let name = |x: &Value| {
        x.get("name_hu")
            .filter(|n| !n.is_null())
            .or(x.get("name_en"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let mut n: HashMap<String, usize> = HashMap::new();
    for x in a.iter() {
        if let Some(k) = name(x) {
            *n.entry(k).or_default() += 1;
        }
    }
    for x in a.iter_mut() {
        let dup = name(x).is_some_and(|k| n[&k] > 1);
        let r = x.get("id").and_then(Value::as_str).and_then(first_ref);
        if let (true, Some(r), Value::Object(m)) = (dup, r, x) {
            m.insert("ref".into(), Value::String(r));
        }
    }
}

#[derive(Deserialize)]
struct Chunk {
    chunk: String,
}

fn num(q: &Query, k: &str, d: usize) -> usize {
    match q.get(k) {
        Some(s) if py_isdigit(s) => {
            py_int(s).map_or(usize::MAX, |v| v.min(usize::MAX as i128) as usize)
        }
        _ => d,
    }
}

pub async fn get(
    db: &D1Database,
    g: Option<&GraphConfig>,
    id: &str,
    raw_query: &str,
    trans: &str,
) -> ApiResult<Vec<u8>> {
    let q = Query::parse(raw_query, false);
    let here = q.get("osis");
    let (vfrom, vn) = (num(&q, "vfrom", 0), num(&q, "vn", 12));
    let mut rows = graph::query(g, ENTITY_Q, json!({ "id": id })).await?;
    if rows.is_empty() {
        return Err(ApiError::not_found("Entity not found"));
    }
    let mut r = rows.swap_remove(0);
    let e = r.remove("e").unwrap_or(Value::Null);
    for k in ["events", "events_here", "parts", "part_of"] {
        if let Some(v) = r.get_mut(k) {
            sort_by_year(v);
        }
    }
    for k in ["parents", "children", "siblings", "partners"] {
        if let Some(v) = r.get_mut(k) {
            mark_same_names(v);
        }
    }
    let mut verses: Vec<String> = match r.remove("verses") {
        Some(Value::Array(a)) => a
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    };
    verses.sort();
    verses.dedup();
    verses.sort_by_key(|o| verse_sort_key(o));
    let here_in = here.is_some_and(|h| verses.iter().any(|v| v == h));
    let mut ordered: Vec<&str> = Vec::with_capacity(verses.len());
    if here_in {
        ordered.push(here.unwrap_or_default());
    }
    ordered.extend(
        verses
            .iter()
            .map(String::as_str)
            .filter(|v| Some(*v) != here),
    );
    let take = vn.clamp(1, 200);
    let shown: Vec<&str> = ordered.iter().skip(vfrom).take(take).copied().collect();

    let mut out = Map::new();
    for k in E_KEYS {
        out.insert(k.into(), e.get(k).cloned().unwrap_or(Value::Null));
    }
    for (k, v) in r {
        out.insert(k, v);
    }
    out.insert("verse_count".into(), Value::from(verses.len()));
    out.insert(
        "source_note".into(),
        Value::from(
            if e.get("source").and_then(Value::as_str) == Some("tipnr") {
                "STEPBible TIPNR (CC BY 4.0)"
            } else {
                "Theographic Bible Metadata (CC BY-SA 4.0)"
            },
        ),
    );
    let mut out = Value::Object(out);
    let mut need = BTreeSet::new();
    hungarian::needs(&out, &mut need);

    // one D1 batch: descriptions, the shown verses, the Hungarian texts
    let ids: Vec<i128> = shown
        .iter()
        .filter_map(|o| row_id(trans, o))
        .filter(|i| bindable(*i).is_some())
        .collect();
    let mut stmts = vec![store::stmt(
        db,
        "SELECT chunk FROM entity_desc WHERE id = ?1 ORDER BY part",
        &[JsValue::from_str(id)],
    )?];
    let with_verses = !ids.is_empty();
    if with_verses {
        stmts.push(store::joined_ids_stmt(db, &ids)?);
    }
    let hu_stmt = hungarian::stmt(db, &need)?;
    let with_hu = hu_stmt.is_some();
    stmts.extend(hu_stmt);
    let res = store::batch(db, stmts).await?;
    let desc: String = store::rows::<Chunk>(&res[0])?
        .into_iter()
        .map(|c| c.chunk)
        .collect();
    let descriptions: Value = if desc.is_empty() {
        Value::Array(Vec::new())
    } else {
        serde_json::from_str(&desc)
            .map_err(|e| ApiError::internal(format!("entity_desc {id}: {e}")))?
    };
    let joined: Vec<JoinedRow> = if with_verses {
        store::rows(&res[1])?
    } else {
        Vec::new()
    };
    let by_id: HashMap<i128, &JoinedRow> = joined.iter().map(|x| (x.row_id(), x)).collect();
    let hu = if with_hu {
        hungarian::map_of(&res[res.len() - 1])?
    } else {
        HashMap::new()
    };
    hungarian::apply(&mut out, &hu);

    let verse_items: Vec<Value> = shown
        .iter()
        .map(|o| {
            let row = row_id(trans, o).and_then(|i| by_id.get(&i));
            let t = row.map(|x| Texts {
                text: x.text.as_deref(),
                text_plain: x.text_plain.as_deref(),
            });
            let text = match t {
                None => Value::from(""),
                Some(t) => t.text.map_or(Value::Null, Value::from),
            };
            json!({ "osis": o, "ref": ref_of(o, trans), "text": text, "is_here": Some(*o) == here })
        })
        .collect();
    if let Value::Object(m) = &mut out {
        m.insert("descriptions".into(), descriptions);
        m.insert("verses".into(), Value::Array(verse_items));
    }
    Ok(serde_json::to_vec(&out)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_key_and_years() {
        assert!(verse_sort_key("Gen.2.1") < verse_sort_key("Gen.10.1"));
        assert!(verse_sort_key("Rev.1.1") < verse_sort_key("Xyz.1.1"));
        let mut v = json!([{"start_year": null, "id": "a"}, {"start_year": -1000}, {"id": "b"}, {"start_year": -2000}]);
        sort_by_year(&mut v);
        let ids: Vec<Value> = v
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.get("id").cloned().unwrap_or(x["start_year"].clone()))
            .collect();
        assert_eq!(
            ids,
            vec![json!(-2000), json!(-1000), json!("a"), json!("b")]
        );
    }
}

#[cfg(test)]
mod same_name_tests {
    use super::first_ref;

    #[test]
    fn first_ref_from_tipnr_id() {
        assert_eq!(
            first_ref("Philip@Mat.14.3-Luk=G5376H").as_deref(),
            Some("Matt.14.3")
        );
        assert_eq!(
            first_ref("Philip@Luk.3.1=G5376I").as_deref(),
            Some("Luke.3.1")
        );
        assert_eq!(first_ref("Aristobulus_IV@josephus"), None);
        assert_eq!(first_ref("group:Edom"), None);
    }
}
