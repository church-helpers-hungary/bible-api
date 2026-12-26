//! `GET /v2/names?q=&translation=` (M14): the names in a query and whom / what each can mean
//! (local_api.find_names), the graph's exact answer when the query asks for one (graph_answer:
//! relatives, family path, verses naming two people together), the query router's verdict
//! (route_query: bge-m3 vector vs. the compiled-in example vectors) and entities whose description
//! is close to the query (entity_suggestions).
//!
//! Data: name forms from D1 (`name_forms`), the prefix list and router examples compiled in
//! (data::entity_prefix, data::router), everything else from Neo4j; Hungarian texts from D1 `hu_en`.
//! Without the graph the answer is 503 "A gráf nem érhető el." as local_api's when its name table
//! could not be read (not configured or unreachable).

use std::collections::{BTreeSet, HashMap, HashSet};

use futures_util::future::join;
use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap};
use serde_json::{Map, Value, json};
use worker::wasm_bindgen::JsValue;
use worker::{D1Database, Env};

use super::accents;
use super::data::entity_prefix::ENTITY_PREFIX;
use super::data::relations::{REL_CLASSES, REL_VECS};
use super::data::router::{ROUTER_DIM, ROUTER_INTENTS, ROUTER_VECS};
use super::entities::verse_sort_key;
use super::error::ApiResult;
use super::fold::{fold, is_decimal, is_word};
use super::graph::{self, GraphConfig};
use super::hungarian;
use super::ids::{bindable, row_id, trans_ord};
use super::pyfmt::{py_strip, round_py};
use super::query::Query;
use super::store::{self, JoinedRow};
use super::verse::ref_of;

const NAME_SKIP: &str = "LORD@Gen.1.1-Rev=H3068G";
const PER_NAME: usize = 8;
pub const SUGGEST_MIN: f64 = 0.62;

/// `re.findall(r"[^\W\d_]{min,}", q)`
fn letter_runs(q: &str, min: usize) -> Vec<&str> {
    let is_l = |c: char| is_word(c) && !is_decimal(c) && c != '_';
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut n = 0;
    for (i, c) in q.char_indices().chain(std::iter::once((q.len(), ' '))) {
        if i < q.len() && is_l(c) {
            if start.is_none() {
                start = Some(i);
                n = 0;
            }
            n += 1;
        } else if let Some(s) = start.take()
            && n >= min
        {
            out.push(&q[s..i]);
        }
    }
    out
}

fn key_of(raw: &str) -> String {
    fold(raw).replace(' ', "")
}

/// The hyphenated words of a query, whole: "Paddan-Arámban", "Kirjat-Jeárim" (two or more letter
/// runs joined by "-"), each with its parts.
fn compounds(q: &str) -> Vec<(&str, Vec<&str>)> {
    let runs = letter_runs(q, 1);
    let mut out = Vec::new();
    let mut i = 0;
    while i < runs.len() {
        let start = runs[i].as_ptr() as usize - q.as_ptr() as usize;
        let mut j = i;
        let mut end = start + runs[i].len();
        while j + 1 < runs.len() {
            let next = runs[j + 1].as_ptr() as usize - q.as_ptr() as usize;
            if &q[end..next] != "-" {
                break;
            }
            j += 1;
            end = next + runs[j].len();
        }
        if j > i {
            out.push((&q[start..end], runs[i..=j].to_vec()));
        }
        i = j + 1;
    }
    out
}

/// The family words: dictionary forms and the possessive ("testvér", "testvére", "testvérei"),
/// written with accents. A query word matches one exactly (folded), by its stem (the Hungarian
/// Snowball stemmer: "testvéreiről", "apjáról", "fiaival"), with a typo, or not at all; then the
/// question is compared by meaning with router/relation_examples.json (rel_by_meaning).
const REL_WORDS: [(&str, &str); 12] = [
    ("sons", "fia fiai son sons"),
    (
        "daughters",
        "lánya lányai leánya leányai daughter daughters",
    ),
    (
        "children",
        "gyermek gyermeke gyermekei gyerek gyereke gyerekei child children offspring",
    ),
    (
        "father",
        "apa apja atyja édesapa édesapja apuka apukája father",
    ),
    (
        "mother",
        "anya anyja édesanya édesanyja anyuka anyukája mother",
    ),
    ("parents", "szülő szülei szülők parents"),
    (
        "spouse",
        "feleség felesége feleségei férj férje házastárs házastársa neje wife wives husband spouse",
    ),
    (
        "siblings",
        "testvér testvére testvérei fivér fivére fivérei nővér nővére nővérei báty bátyja öccse \
         húga tesó tesója tesói brother brothers sister sisters siblings",
    ),
    (
        "ancestors",
        "ős ősei felmenő felmenői családfa családfája családja nagyszülő nagyszülei nagyapja \
         nagyanyja nemzetsége nemzetségtábla nemzetségtáblája elődei elődje ősatyja \
         ancestors ancestry genealogy ancestor grandparents",
    ),
    (
        "descendants",
        "leszármazott leszármazottai utód utódai utódja unoka unokái unokája dédunokái descendants",
    ),
    (
        "relation",
        "kapcsolata kapcsolatuk kapcsolat rokonsága rokonság rokona rokonok related relationship relation",
    ),
    (
        "events",
        "történt történtek történik események eseményei esemény happened events event",
    ),
];

/// The family words folded, with their relation (a word listed twice keeps its last relation).
fn rel_list() -> impl Iterator<Item = (&'static str, &'static str)> {
    REL_WORDS
        .iter()
        .rev()
        .flat_map(|(r, ws)| ws.split_whitespace().map(move |w| (*r, w)))
}

/// REL_WORD[w]: the relation of a folded word that is a family word as it stands.
fn rel_word(w: &str) -> Option<&'static str> {
    rel_list().find(|(_, x)| key_of(x) == w).map(|(r, _)| r)
}

/// The accented family word of a folded one ("csaladfa" -> "családfa"; the Bibles lack some).
fn rel_word_accented(w: &str) -> Option<&'static str> {
    rel_list()
        .map(|(_, x)| x)
        .find(|x| key_of(x) == w && *x != w)
}

/// The Snowball stem of a Hungarian word, folded ("testvéreiről" -> "testver").
fn stem_key(w: &str) -> String {
    let st = rust_stemmers::Stemmer::create(rust_stemmers::Algorithm::Hungarian);
    key_of(&st.stem(&w.to_lowercase()))
}

/// The family word with the same stem: "testvéreiről", "apjáról", "fiaival". Not "relation" /
/// "events" (their stems are too common). Accent-less words stem well only once restored (to the
/// stemmer "-rol" is no ending): see accents.rs.
fn rel_word_stem(w: &str) -> Option<&'static str> {
    use std::sync::OnceLock;
    static STEMS: OnceLock<Vec<(String, &'static str)>> = OnceLock::new();
    let stems = STEMS.get_or_init(|| {
        rel_list()
            .filter(|(r, _)| !matches!(*r, "relation" | "events"))
            .map(|(r, x)| (stem_key(x), r))
            .filter(|(s, _)| s.chars().count() >= 2)
            .collect()
    });
    let k = stem_key(w);
    stems.iter().find(|(s, _)| *s == k).map(|(_, r)| *r)
}

/// Edit distance (insert, delete, change, swap of two neighbours) of two folded words.
fn typo_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    d[0] = (0..=b.len()).collect();
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// A mistyped relation word ("testvérrei", "felmenöi", "leszármazotai"): one typo from 5 letters,
/// two from 9; shorter words ("apja", "fia") must be exact, too many words lie one letter away.
fn rel_word_typo(w: &str) -> Option<&'static str> {
    let n = w.chars().count();
    let max = match n {
        0..=4 => return None,
        5..=8 => 1,
        _ => 2,
    };
    rel_list()
        // not "relation" / "events": "történet" (story) is one letter from "történt"
        .filter(|(r, _)| !matches!(*r, "relation" | "events"))
        .map(|(r, x)| (r, key_of(x)))
        .filter(|(_, x)| x.chars().count() >= 5)
        .map(|(r, x)| (typo_distance(w, &x), r))
        .filter(|(d, _)| *d <= max)
        .min_by_key(|(d, _)| *d)
        .map(|(_, r)| r)
}

/// Which parts of the relation finding run; `x=noaccent,nostem,notypo,nomeaning` turns them off
/// (for measuring each, router/measure_relations.py).
#[derive(Clone, Copy)]
struct Steps {
    accents: bool,
    stem: bool,
    typo: bool,
    meaning: bool,
}

impl Steps {
    fn parse(x: &str) -> Self {
        Steps {
            accents: !x.contains("noaccent"),
            stem: !x.contains("nostem"),
            typo: !x.contains("notypo"),
            meaning: !x.contains("nomeaning"),
        }
    }
}

/// The relation a query asks for and how it was found: "word", "stem", "typo" (a word of the
/// query) or "meaning" (the question with its name masked, compared with the relation examples).
fn find_rel(q: &str, masked: Option<&[f32]>, steps: Steps) -> Option<(&'static str, &'static str)> {
    let words = letter_runs(q, 1);
    if let Some(r) = words.iter().find_map(|w| rel_word(&key_of(w))) {
        return Some((r, "word"));
    }
    if steps.stem
        && let Some(r) = words.iter().find_map(|w| rel_word_stem(w))
    {
        return Some((r, "stem"));
    }
    if steps.typo
        && let Some(r) = words.iter().find_map(|w| rel_word_typo(&key_of(w)))
    {
        return Some((r, "typo"));
    }
    if steps.meaning
        && let Some(r) = masked.and_then(rel_by_meaning)
    {
        return Some((r, "meaning"));
    }
    None
}

/// How far a relation must score above "none" to count: just above the highest margin any "none"
/// example reaches against the others (leave-one-out over relation_examples.json: "Hol született
/// X?" -> parents +0.045).
const MEANING_MARGIN: f64 = 0.05;

/// The family relation closest in meaning (mean of the 3 best examples), when it is clearly closer
/// than "none" (questions that name someone but ask something else).
fn rel_by_meaning(v: &[f32]) -> Option<&'static str> {
    let scored = class_scores(v, REL_CLASSES, REL_VECS)?;
    let none = scored.iter().find(|c| c.0 == "none").map_or(0.0, |c| c.1);
    scored
        .first()
        .filter(|b| b.0 != "none" && b.1 - none >= MEANING_MARGIN)
        .map(|b| b.0)
}

/// The query with each name word replaced by "X": "Kivel házasodott össze Boáz?" -> "Kivel
/// házasodott össze X?", so the name does not decide which examples are closest.
fn mask_names(q: &str, names: &HashSet<String>) -> String {
    let mut out = String::with_capacity(q.len());
    let mut last = 0;
    for w in letter_runs(q, 1) {
        let s = w.as_ptr() as usize - q.as_ptr() as usize;
        if names.contains(&key_of(w)) {
            out.push_str(&q[last..s]);
            out.push('X');
            last = s + w.len();
        }
    }
    out.push_str(&q[last..]);
    out
}

fn rel_title(rel: &str) -> Value {
    let t = match rel {
        "sons" => ("fiai", "sons"),
        "daughters" => ("lányai", "daughters"),
        "children" => ("gyermekei", "children"),
        "father" => ("apja", "father"),
        "mother" => ("anyja", "mother"),
        "parents" => ("szülei", "parents"),
        "spouse" => ("házastársa", "spouse"),
        "siblings" => ("testvérei", "siblings"),
        "ancestors" => ("ősei", "ancestors"),
        "descendants" => ("leszármazottai", "descendants"),
        "events" => ("eseményei", "events"),
        _ => return Value::Null,
    };
    json!([t.0, t.1])
}

const REF_FIELDS: &str =
    "{.id, .kind, .name_hu, .name_en, .gender, .inferred, .brief, .verse_count, .start_year}";

fn rel_match(rel: &str) -> Option<&'static str> {
    Some(match rel {
        "sons" => "MATCH (x)-[r:CHILD_OF]->(e) WHERE x.gender = 'Male'",
        "daughters" => "MATCH (x)-[r:CHILD_OF]->(e) WHERE x.gender = 'Female'",
        "children" => "MATCH (x)-[r:CHILD_OF]->(e)",
        "father" => "MATCH (e)-[r:CHILD_OF]->(x) WHERE x.gender = 'Male'",
        "mother" => "MATCH (e)-[r:CHILD_OF]->(x) WHERE x.gender = 'Female'",
        "parents" => "MATCH (e)-[r:CHILD_OF]->(x)",
        "spouse" => "MATCH (e)-[r:PARTNER_OF]-(x)",
        "siblings" => "MATCH (e)-[r:SIBLING_OF]-(x)",
        _ => return None,
    })
}

type Row = Map<String, Value>;

async fn relatives(g: &GraphConfig, eid: &str, rel: &str) -> ApiResult<Vec<Row>> {
    let stmt = if let Some(m) = rel_match(rel) {
        format!(
            "MATCH (e:Entity {{id: $id}}) {m}
                               RETURN DISTINCT x {REF_FIELDS} AS x, r.uncertain AS uncertain,
                                      r.source = 'josephus' AS nonbiblical
                               ORDER BY x.verse_count DESC"
        )
    } else if rel == "ancestors" {
        // `of`: the children of x inside the tree (the subject or another ancestor), so the
        // page can draw the family tree, not only the generations
        format!(
            "MATCH p = (e:Entity {{id: $id}})-[:CHILD_OF*1..100]->(x)
                               WITH e, x, min(length(p)) AS generation
                               WITH e, collect({{x: x, generation: generation}}) AS rows
                               WITH rows, [r IN rows | r.x] + [e] AS tree
                               UNWIND rows AS r
                               WITH r.x AS x, r.generation AS generation, tree
                               RETURN x {REF_FIELDS} AS x, generation,
                                      [(c)-[:CHILD_OF]->(x) WHERE c IN tree | c.id] AS of,
                                      [(c)-[r:CHILD_OF]->(x) WHERE c IN tree AND r.uncertain | c.id] AS of_uncertain,
                                      [(c)-[r:CHILD_OF]->(x) WHERE c IN tree AND r.source = 'josephus' | c.id] AS of_nonbiblical,
                                      CASE WHEN x.name_en STARTS WITH 'Unnamed' THEN x.summary END AS summary
                               ORDER BY generation"
        )
    } else if rel == "descendants" {
        format!(
            "MATCH p = (x)-[:CHILD_OF*1..60]->(e:Entity {{id: $id}})
                               WITH x, min(length(p)) AS generation
                               RETURN x {REF_FIELDS} AS x, generation ORDER BY generation, x.verse_count DESC"
        )
    } else if rel == "events" {
        let ev = format!(
            "{}, places: [(x)-[:HAPPENED_AT]->(pl) | pl {{.id, .name_hu, .name_en}}]}}",
            &REF_FIELDS[..REF_FIELDS.len() - 1]
        );
        format!(
            "MATCH (e:Entity {{id: $id}})
                               CALL (e) {{
                                 MATCH (e)-[:TOOK_PART_IN]->(x) RETURN x
                                 UNION MATCH (x)-[:HAPPENED_AT]->(e) RETURN x
                                 UNION MATCH (e)<-[:HAPPENED_AT]-(:Event)<-[:PART_OF]-(x) RETURN x }}
                               RETURN DISTINCT x {ev} AS x
                               ORDER BY x.start_year"
        )
    } else {
        return Ok(Vec::new());
    };
    graph::query(Some(g), &stmt, json!({ "id": eid })).await
}

async fn family_path(g: &GraphConfig, a: &str, b: &str) -> ApiResult<Option<Vec<Value>>> {
    let stmt = format!(
        "MATCH (a:Entity {{id: $a}}), (b:Entity {{id: $b}})
                           MATCH p = shortestPath((a)-[:CHILD_OF|PARTNER_OF|SIBLING_OF*..60]-(b))
                           RETURN [n IN nodes(p) | n {REF_FIELDS}] AS nodes,
                                  [r IN relationships(p) | {{type: type(r), from: startNode(r).id}}] AS rels"
    );
    let rows = graph::query(Some(g), &stmt, json!({ "a": a, "b": b })).await?;
    let Some(r) = rows.first() else {
        return Ok(None);
    };
    let empty = Vec::new();
    let nodes = r.get("nodes").and_then(Value::as_array).unwrap_or(&empty);
    let rels = r.get("rels").and_then(Value::as_array).unwrap_or(&empty);
    let mut steps = Vec::new();
    if let Some(first) = nodes.first() {
        steps.push(json!({ "entity": first, "as": null }));
    }
    for ((prev, nxt), rel) in nodes.iter().zip(nodes.iter().skip(1)).zip(rels) {
        let female = nxt.get("gender").and_then(Value::as_str) == Some("Female");
        let role = match rel.get("type").and_then(Value::as_str) {
            Some("CHILD_OF") => {
                if rel.get("from") == prev.get("id") {
                    if female { "mother" } else { "father" }
                } else if female {
                    "daughter"
                } else {
                    "son"
                }
            }
            Some("PARTNER_OF") => {
                if female {
                    "wife"
                } else {
                    "husband"
                }
            }
            _ => {
                if female {
                    "sister"
                } else {
                    "brother"
                }
            }
        };
        steps.push(json!({ "entity": nxt, "as": role }));
    }
    Ok(Some(steps))
}

async fn verses_together(g: &GraphConfig, a: &[String], b: &[String]) -> ApiResult<Option<Row>> {
    let rows = graph::query(
        Some(g),
        "MATCH (a:Entity)<-[:MENTIONS {via: 'name'}]-(v:Verse)-[:MENTIONS {via: 'name'}]->(b:Entity)
                          WHERE a.id IN $A AND b.id IN $B AND a <> b
                          WITH a, b, collect(DISTINCT v.osis) AS verses
                          RETURN a.id AS a, b.id AS b, verses ORDER BY size(verses) DESC LIMIT 1",
        json!({ "A": a, "B": b }),
    )
    .await?;
    Ok(rows.into_iter().next())
}

/// One name found in the query (find_names' item before it is turned into JSON).
struct Found {
    word: String,
    how: &'static str,
    cands: Vec<(String, f64)>,
}

#[derive(Deserialize)]
struct FormRow {
    form: String,
    names: String,
    other: f64,
}

type Info = HashMap<String, Row>;
/// folded form -> ([(entity, n)] in Counter order, count of the form not used as a name)
type Forms = HashMap<String, (Vec<(String, f64)>, f64)>;
/// (word as typed, "form" | "prefix", [(entity, n)])
type Pre = Vec<(String, &'static str, Vec<(String, f64)>)>;

fn ref_obj(info: &Info, eid: &str) -> Value {
    let i = info.get(eid);
    let g = |k: &str| i.and_then(|m| m.get(k)).cloned().unwrap_or(Value::Null);
    json!({ "id": eid, "kind": g("kind"), "name_hu": g("name_hu"), "name_en": g("name_en"), "brief": g("brief"), "verse_count": g("verse_count") })
}

/// Words of the query with their counts before the graph is asked (find_names up to `info`).
/// `vocab`: the folded words of the query that are words of the Hungarian texts (hu_forms).
fn name_counts(q: &str, forms: &Forms, vocab: &HashSet<String>) -> Pre {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    // a hyphenated name is one name ("Paddan-Arámban" is Paddan-Arám, not Paddan and Arám = Syria):
    // its joined form as a name form, or a compiled name it begins with that is longer than its
    // first part; its parts are then not looked at one by one
    for (whole, parts) in compounds(q) {
        let key = key_of(whole);
        let first = key_of(parts[0]).chars().count();
        let mut counts: Option<Vec<(String, f64)>> = forms
            .get(&key)
            .map(|(c, _)| c.clone())
            .filter(|c| !c.is_empty());
        let mut how = "form";
        if counts.is_none() {
            let prefix: Vec<_> = ENTITY_PREFIX
                .iter()
                .filter(|p| key.starts_with(p.0) && p.0.chars().count() > first)
                .collect();
            if let Some(longest) = prefix.iter().map(|p| p.1).max() {
                counts = Some(
                    prefix
                        .iter()
                        .filter(|p| p.1 == longest)
                        .map(|p| (p.2.to_string(), p.3 as f64))
                        .collect(),
                );
                how = "prefix";
            }
        }
        if let Some(c) = counts {
            seen.insert(key);
            for p in &parts {
                seen.insert(key_of(p));
            }
            out.push((whole.to_string(), how, c));
        }
    }
    for raw in letter_runs(q, 3) {
        let key = key_of(raw);
        if !seen.insert(key.clone()) {
            continue;
        }
        let mut counts = forms
            .get(&key)
            .map(|(c, _)| c.clone())
            .filter(|c| !c.is_empty());
        let n_name: f64 = counts.as_ref().map_or(0.0, |c| c.iter().map(|x| x.1).sum());
        let n_other = forms.get(&key).map_or(0.0, |x| x.1);
        let capital = raw.chars().next().is_some_and(char::is_uppercase);
        if counts.is_some() && !(n_name > n_other || (capital && n_name * 3.0 >= n_other)) {
            counts = None;
        }
        let mut how = "form";
        if counts.is_none() && key.chars().count() >= 4 && capital {
            let prefix: Vec<_> = ENTITY_PREFIX
                .iter()
                .filter(|p| key.starts_with(p.0))
                .collect();
            if let Some(longest) = prefix.iter().map(|p| p.1).max() {
                counts = Some(
                    prefix
                        .iter()
                        .filter(|p| p.1 == longest)
                        .map(|p| (p.2.to_string(), p.3 as f64))
                        .collect(),
                );
                how = "prefix";
            }
        }
        // a mistyped name ("Jézsus", "Mozses", "Josef"): a word that is no name form, no word of
        // the Hungarian texts ("Szeresd") and no relation word, one typo from a name (two from 9
        // letters); short words only when capitalised. The closest name wins, then the most
        // mentioned one.
        let n = key.chars().count();
        if counts.is_none()
            && !forms.contains_key(&key)
            && !vocab.contains(&key)
            && (n >= 6 || (n >= 4 && capital))
            && rel_word(&key).is_none()
            && rel_word_typo(&key).is_none()
        {
            let max = if n >= 9 { 2 } else { 1 };
            let mut best: Option<(usize, u32, &str)> = None;
            for p in ENTITY_PREFIX.iter() {
                if p.0.chars().count().abs_diff(n) > max {
                    continue;
                }
                let d = typo_distance(&key, p.0);
                if d > max || d == 0 {
                    continue;
                }
                if best.is_none_or(|b| (d, std::cmp::Reverse(p.3)) < (b.0, std::cmp::Reverse(b.1)))
                {
                    best = Some((d, p.3, p.0));
                }
            }
            if let Some((_, _, k)) = best {
                counts = Some(
                    ENTITY_PREFIX
                        .iter()
                        .filter(|p| p.0 == k)
                        .map(|p| (p.2.to_string(), p.3 as f64))
                        .collect(),
                );
                how = "typo";
            }
        }
        if let Some(c) = counts.filter(|c| !c.is_empty()) {
            out.push((raw.to_string(), how, c));
        }
    }
    out
}

fn finish_names(pre: Pre, info: &Info) -> Vec<Found> {
    let mut out = Vec::new();
    for (word, how, counts) in pre {
        let mut sorted = counts;
        sorted.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let mut cands: Vec<(String, f64)> = sorted
            .into_iter()
            .filter(|(e, _)| e != NAME_SKIP && info.contains_key(e))
            .collect();
        if how == "form" && !cands.is_empty() {
            let top = cands[0].1;
            cands.retain(|(_, n)| *n >= f64::max(2.0, 0.01 * top) || *n == top);
        }
        if !cands.is_empty() {
            out.push(Found { word, how, cands });
        }
    }
    out
}

fn names_json(found: &[Found], info: &Info, trans: &str) -> Value {
    Value::Array(
        found
            .iter()
            .map(|f| {
                let total: f64 = f.cands.iter().map(|c| c.1).sum();
                let cands: Vec<Value> = f
                    .cands
                    .iter()
                    .take(PER_NAME)
                    .map(|(eid, n)| {
                        let i = &info[eid];
                        let g = |k: &str| i.get(k).cloned().unwrap_or(Value::Null);
                        let first = i.get("first_osis").and_then(Value::as_str).filter(|s| !s.is_empty());
                        json!({
                            "id": eid, "kind": g("kind"), "name_hu": g("name_hu"), "name_en": g("name_en"),
                            "brief": g("brief"), "verse_count": g("verse_count"),
                            "first_ref": first.map(|o| ref_of(o, trans)),
                            "share": if total != 0.0 { json!(round_py(n / total, 3)) } else { Value::Null },
                        })
                    })
                    .collect();
                json!({ "word": f.word, "match": f.how, "candidates": cands, "more": f.cands.len().saturating_sub(PER_NAME) })
            })
            .collect(),
    )
}

/// graph_answer; the verse lists are returned as osis lists (`verses` filled later) with their limits.
async fn graph_answer(
    g: &GraphConfig,
    rel: Option<&'static str>,
    found: &[Found],
    info: &Info,
) -> ApiResult<Option<(Value, Vec<String>)>> {
    if found.is_empty() {
        return Ok(None);
    }
    let top8 = |f: &Found| {
        f.cands
            .iter()
            .take(PER_NAME)
            .map(|c| c.0.clone())
            .collect::<Vec<_>>()
    };
    if found.len() >= 2 && matches!(rel, None | Some("relation")) {
        let (ids_a, ids_b) = (top8(&found[0]), top8(&found[1]));
        let together = verses_together(g, &ids_a, &ids_b).await?;
        let s = |r: &Row, k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let (a, b) = match &together {
            Some(t) => (s(t, "a"), s(t, "b")),
            None => (ids_a[0].clone(), ids_b[0].clone()),
        };
        let kind = |e: &str| {
            info.get(e)
                .and_then(|i| i.get("kind"))
                .cloned()
                .unwrap_or(Value::Null)
        };
        let mut path = None;
        if rel == Some("relation") || (kind(&a) == kind(&b) && kind(&b) == json!("person")) {
            path = family_path(g, &a, &b).await?;
            if path.as_ref().is_some_and(|p| p.len() > 30) && rel != Some("relation") {
                path = None;
            }
        }
        let mut verses: Vec<String> = together
            .as_ref()
            .and_then(|t| t.get("verses"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let count = verses.len();
        verses.sort_by_key(|o| verse_sort_key(o));
        verses.truncate(60);
        return Ok(Some((
            json!({
                "type": "pair", "a": ref_obj(info, &a), "b": ref_obj(info, &b),
                "verse_count": count, "verses": [], "path": path, "asked": rel.unwrap_or("together"),
            }),
            verses,
        )));
    }
    let Some(rel) = rel.filter(|r| *r != "relation") else {
        return Ok(None);
    };
    let mut best: Option<(String, Vec<Row>)> = None;
    for (i, (eid, _)) in found[0].cands.iter().take(PER_NAME).take(6).enumerate() {
        let k = info
            .get(eid)
            .and_then(|m| m.get("kind"))
            .and_then(Value::as_str);
        if rel == "events" && !matches!(k, Some("person" | "place")) {
            continue;
        }
        let items = relatives(g, eid, rel).await?;
        let n = items.len();
        if n > 0 && best.as_ref().is_none_or(|b| n > b.1.len()) {
            best = Some((eid.clone(), items));
        }
        if best.is_some() && i == 0 && n > 0 {
            break;
        }
    }
    let answer = match best {
        None => json!({
            "type": "relation", "rel": rel, "subject": ref_obj(info, &found[0].cands[0].0), "items": [],
            "title": rel_title(rel),
        }),
        Some((eid, items)) => {
            let mut items: Vec<Map<String, Value>> = items
                .into_iter()
                .map(|mut r| {
                    let mut m = match r.remove("x") {
                        Some(Value::Object(m)) => m,
                        _ => Map::new(),
                    };
                    m.extend(r);
                    m
                })
                .collect();
            let subject_hu = info
                .get(&eid)
                .and_then(|m| m.get("name_hu"))
                .and_then(Value::as_str)
                .map(str::to_string);
            name_described(&mut items, &eid, subject_hu.as_deref());
            let items: Vec<Value> = items.into_iter().map(Value::Object).collect();
            json!({ "type": "relation", "rel": rel, "subject": ref_obj(info, &eid), "title": rel_title(rel), "items": items })
        }
    };
    Ok(Some((answer, Vec::new())))
}

/// Hungarian possessive of a relation word in a described name ("father of Elizabeth").
fn role_hu(role: &str) -> Option<&'static str> {
    Some(match role {
        "father" => "apja",
        "mother" => "anyja",
        "wife" => "felesége",
        "husband" => "férje",
        "son" => "fia",
        "sons" => "fiai",
        "daughter" => "lánya",
        "daughters" => "lányai",
        "brother" | "sister" => "testvére",
        "concubine" => "ágyasa",
        "grandson" | "granddaughter" => "unokája",
        _ => return None,
    })
}

/// People the sources only describe get a readable Hungarian name, marked `described: true`:
/// "father of Elizabeth" (stored as "Erzsébet") -> "Erzsébet apja", "wife of Heli" -> "Éli felesége",
/// and an unnamed parent ("Unnamed#9") -> "Jákób apja", from its child in the tree (`of`).
fn name_described(items: &mut [Map<String, Value>], subject: &str, subject_hu: Option<&str>) {
    let s = |m: &Map<String, Value>, k: &str| m.get(k).and_then(Value::as_str).map(str::to_string);
    let mut hu_of_en: HashMap<String, String> = HashMap::new();
    let mut hu_of_id: HashMap<String, String> = HashMap::new();
    for m in items.iter() {
        if let (Some(en), Some(hu)) = (s(m, "name_en"), s(m, "name_hu")) {
            hu_of_en.insert(en, hu);
        }
    }
    if let Some(h) = subject_hu {
        hu_of_id.insert(subject.to_string(), h.to_string());
    }
    // names first, then the unnamed (a chain of unnamed parents takes its child's new name)
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&i| {
        items[i]
            .get("generation")
            .and_then(Value::as_i64)
            .unwrap_or(0)
    });
    for i in order {
        let m = &mut items[i];
        let en = s(m, "name_en").unwrap_or_default();
        let hu = s(m, "name_hu");
        let mut label = None;
        if let Some((role, who)) = en.split_once(" of ")
            && let Some(r) = role_hu(&role.to_lowercase())
        {
            let who_hu = hu_of_en
                .get(who)
                .cloned()
                .or(hu.clone())
                .unwrap_or(who.to_string());
            label = Some(format!("{who_hu} {r}"));
        } else if hu.is_none() && en.starts_with("Unnamed") {
            let female = s(m, "gender").as_deref() == Some("Female");
            let child = m
                .get("of")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .and_then(|c| hu_of_id.get(c).cloned());
            label = child.map(|c| format!("{c} {}", if female { "anyja" } else { "apja" }));
        }
        if let Some(l) = label {
            m.insert("name_hu".into(), json!(l));
            m.insert("described".into(), json!(true));
        }
        if let (Some(id), Some(h)) = (s(m, "id"), s(m, "name_hu")) {
            hu_of_id.insert(id, h);
        }
    }
}

fn answer_intent(a: &Value) -> &'static str {
    if a.get("type").and_then(Value::as_str) == Some("relation") {
        if a.get("rel").and_then(Value::as_str) == Some("events") {
            "events"
        } else {
            "relation"
        }
    } else {
        "pair"
    }
}

/// route_query's result: `scores` keeps the ranked order in the JSON (Python's dict order).
pub struct RouteOut {
    intent: &'static str,
    score: f64,
    margin: f64,
    scores: Vec<(&'static str, f64)>,
}

impl Serialize for RouteOut {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        struct Scores<'a>(&'a [(&'static str, f64)]);
        impl Serialize for Scores<'_> {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                let mut m = s.serialize_map(Some(self.0.len()))?;
                for (k, v) in self.0 {
                    m.serialize_entry(k, v)?;
                }
                m.end()
            }
        }
        let mut m = s.serialize_map(Some(4))?;
        m.serialize_entry("intent", self.intent)?;
        m.serialize_entry("score", &self.score)?;
        m.serialize_entry("margin", &self.margin)?;
        m.serialize_entry("scores", &Scores(&self.scores))?;
        m.end()
    }
}

/// `route_query`: per intent, the mean of the 3 best similarities to its examples (float32 as numpy).
pub fn route(v: &[f32]) -> Option<RouteOut> {
    let scored = route_scores(v)?;
    let (best, second) = (scored.first()?, scored.get(1).map_or(0.0, |x| x.1));
    Some(RouteOut {
        intent: best.0,
        score: round_py(best.1, 4),
        margin: round_py(best.1 - second, 4),
        scores: scored.iter().map(|(k, s)| (*k, round_py(*s, 4))).collect(),
    })
}

/// The unrounded scores, best first (stable among ties, in examples.json order).
fn route_scores(v: &[f32]) -> Option<Vec<(&'static str, f64)>> {
    class_scores(v, ROUTER_INTENTS, ROUTER_VECS)
}

/// Per class, the mean of the 3 best similarities to its examples; best first.
fn class_scores(
    v: &[f32],
    classes: &'static [(&'static str, usize)],
    vecs: &[u8],
) -> Option<Vec<(&'static str, f64)>> {
    if v.len() != ROUTER_DIM {
        return None;
    }
    let mut off = 0;
    let mut scored: Vec<(&'static str, f64)> = Vec::new();
    for (intent, n) in classes {
        let mut sims: Vec<f32> = (0..*n)
            .map(|i| {
                let row = &vecs[(off + i) * ROUTER_DIM * 4..(off + i + 1) * ROUTER_DIM * 4];
                let mut acc = 0f64;
                for (j, x) in v.iter().enumerate() {
                    let b = [row[j * 4], row[j * 4 + 1], row[j * 4 + 2], row[j * 4 + 3]];
                    acc += f32::from_le_bytes(b) as f64 * *x as f64;
                }
                acc as f32
            })
            .collect();
        off += n;
        sims.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let top = &sims[sims.len().saturating_sub(3)..];
        let mean = top.iter().fold(0f32, |a, b| a + b) / top.len() as f32;
        scored.push((intent, mean as f64));
    }
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    Some(scored)
}

const SUGGEST_Q: &str = "
CALL { CALL db.index.vector.queryNodes('entity_embedding', 200, $v) YIELD node RETURN node
       UNION CALL db.index.vector.queryNodes('entity_embedding_brief', 200, $v) YIELD node RETURN node }
WITH node AS x, vector.similarity.cosine(node.embedding, $v) + vector.similarity.cosine(node.embedding_brief, $v) - 1 AS cos
ORDER BY cos DESC LIMIT 3
RETURN x {.id, .kind, .name_hu, .name_en, .brief, .verse_count, .start_year} AS x, cos";

async fn suggestions(
    g: &GraphConfig,
    vec: Option<&Vec<f32>>,
    known: &HashSet<String>,
    min: f64,
) -> Vec<Value> {
    let Some(v) = vec else { return Vec::new() };
    let Ok(rows) = graph::query(Some(g), SUGGEST_Q, json!({ "v": v })).await else {
        return Vec::new();
    };
    let mut out: Vec<Value> = Vec::new();
    for mut r in rows {
        let cos = r.get("cos").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let first = out
            .first()
            .and_then(|o| o.get("score"))
            .and_then(Value::as_f64);
        if cos.is_nan() || cos < min || first.is_some_and(|s| cos < s - 0.03) {
            break;
        }
        let mut x = match r.remove("x") {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        if x.get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| known.contains(id))
        {
            continue;
        }
        x.insert("score".into(), json!(round_py(cos, 3)));
        out.push(Value::Object(x));
    }
    out.truncate(2);
    out
}

#[derive(Serialize)]
struct Response {
    names: Value,
    answer: Value,
    suggestions: Value,
    graph_answer: Value,
    route: Option<RouteOut>,
    answer_held_back: bool,
    /// the query as embedded, when its accents were restored ("Jezus testverei" -> "Jézus testvérei")
    #[serde(skip_serializing_if = "Option::is_none")]
    restored: Option<String>,
}

/// The answer and whether it may be cached (not when Workers AI failed: the router is then missing).
pub async fn get(
    env: &Env,
    db: &D1Database,
    g: Option<&GraphConfig>,
    raw_query: &str,
    trans: &str,
) -> ApiResult<(Vec<u8>, bool)> {
    let query = Query::parse(raw_query, false);
    let q: String = query.get("q").unwrap_or("").chars().take(300).collect();
    let g = g.ok_or_else(graph::unreachable_plain)?;
    let min = env
        .var("SUGGEST_MIN")
        .ok()
        .and_then(|v| v.to_string().trim().parse().ok())
        .unwrap_or(SUGGEST_MIN);

    let steps = Steps::parse(query.get("x").unwrap_or(""));
    let own = trans_ord(trans);
    let hungarian = matches!(own, 1 | 2 | 7 | 8 | 9 | 10);

    // (1) D1: the name forms of the query words (own language, then the other one) || the words'
    // rows in hu_forms (Hungarian only: accents of words typed without them; words of the texts)
    let mut keys: BTreeSet<String> = letter_runs(&q, 3).into_iter().map(key_of).collect();
    keys.extend(compounds(&q).into_iter().map(|(w, _)| key_of(w)));
    let accent_keys = if hungarian && steps.accents {
        accents::keys(&q)
    } else {
        Vec::new()
    };
    // the words to look up in hu_forms: for their accents, and whether they are words of the texts
    let mut vocab_keys: BTreeSet<String> = accent_keys.iter().cloned().collect();
    if hungarian {
        vocab_keys.extend(keys.iter().cloned());
    }
    let forms_fut = async {
        let mut forms: Forms = HashMap::new();
        if keys.is_empty() {
            return ApiResult::Ok(forms);
        }
        // the forms of the other language too: "Paul", "Isaac" typed in Hungarian mode (or "Pál"
        // in English) are names, not typos of some other Hungarian name
        let other = if own == 3 || own == 4 { 2 } else { 4 };
        let sql = "SELECT form, names, other FROM name_forms WHERE ord = ?1 AND form IN (SELECT value FROM json_each(?2))";
        let k = serde_json::to_string(&keys)?;
        let r = store::batch(
            db,
            vec![
                store::stmt(
                    db,
                    sql,
                    &[JsValue::from_f64(own as f64), JsValue::from_str(&k)],
                )?,
                store::stmt(
                    db,
                    sql,
                    &[JsValue::from_f64(other as f64), JsValue::from_str(&k)],
                )?,
            ],
        )
        .await?;
        for row in store::rows::<FormRow>(&r[0])? {
            let names: Vec<(String, f64)> = serde_json::from_str(&row.names)?;
            forms.insert(row.form, (names, row.other));
        }
        for row in store::rows::<FormRow>(&r[1])? {
            let names: Vec<(String, f64)> = serde_json::from_str(&row.names)?;
            let n: f64 = names.iter().map(|x| x.1).sum();
            // only where the own language does not know the word, and only clear names
            if !forms.contains_key(&row.form) && n > row.other {
                forms.insert(row.form, (names, row.other));
            }
        }
        Ok(forms)
    };
    let vocab_fut = async {
        if vocab_keys.is_empty() {
            return Vec::new();
        }
        accents::rows(db, &vocab_keys).await.unwrap_or_else(|e| {
            // without hu_forms (migration 0009 not loaded) the query stays as typed
            worker::console_error!("accents: {}", e.message);
            Vec::new()
        })
    };
    let (forms, vocab_rows) = join(forms_fut, vocab_fut).await;
    let forms = forms?;
    let mut accent: HashMap<String, String> = HashMap::new();
    let mut vocab: HashSet<String> = HashSet::new();
    for r in vocab_rows {
        if r.sure == 1 {
            accent.insert(r.form.clone(), r.word);
        }
        vocab.insert(r.form);
    }
    // "Jezus testverei" -> "Jézus testvérei" (bge-m3 reads accent-less Hungarian badly; the
    // stemmer needs the accents too); family words the Bibles lack ("családfa") from the list
    let restored = if accent_keys.is_empty() || accents::as_typed(&q, |w| vocab.contains(w)) {
        q.clone()
    } else {
        accents::apply(&q, |w| {
            accent
                .get(w)
                .cloned()
                .or_else(|| rel_word_accented(w).map(str::to_string))
        })
    };
    let pre = name_counts(&q, &forms, &vocab);
    // one name: the question without it, for the relation by meaning
    let masked = (steps.meaning && pre.len() == 1).then(|| {
        let names: HashSet<String> = pre.iter().map(|p| key_of(&p.0)).collect();
        mask_names(&restored, &names)
    });
    super::timing::mark("forms");

    // (2) Workers AI vectors (the query; the masked question) || entity info of every candidate
    // (also the graph probe: without it, 503 as local_api)
    let ids: BTreeSet<&str> = pre
        .iter()
        .flat_map(|p| p.2.iter().map(|c| c.0.as_str()))
        .collect();
    let embed_fut = async {
        if py_strip(&q).is_empty() {
            return None;
        }
        let mut texts = vec![restored.as_str()];
        if let Some(m) = &masked {
            texts.push(m.as_str());
        }
        match super::search::vector::embed_many(env, &texts).await {
            Ok(v) => Some(v),
            Err(e) => {
                worker::console_error!("router: {}", e.message);
                None
            }
        }
    };
    let info_fut = graph::query(
        Some(g),
        "MATCH (e:Entity) WHERE e.id IN $ids RETURN e.id AS id, e.kind AS kind, e.name_hu AS name_hu,
                                e.name_en AS name_en, e.brief AS brief, e.verse_count AS verse_count,
                                e.first_osis AS first_osis, e.start_year AS start_year",
        json!({ "ids": ids }),
    );
    let (vecs, rows) = join(embed_fut, info_fut).await;
    let rows = rows.map_err(|_| graph::unreachable_plain())?;
    let mut vecs = vecs.unwrap_or_default().into_iter();
    let vec = vecs.next();
    let masked_vec = vecs.next();
    let degraded = vec.is_none() && !py_strip(&q).is_empty();
    let info: Info = rows
        .into_iter()
        .map(|mut r| {
            (
                r.remove("id")
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default(),
                r,
            )
        })
        .collect();
    let found = finish_names(pre, &info);
    super::timing::mark("embed_info");
    let known: HashSet<String> = found
        .iter()
        .flat_map(|f| f.cands.iter().take(PER_NAME).map(|c| c.0.clone()))
        .collect();
    let rel = if found.is_empty() {
        None
    } else {
        find_rel(
            &restored,
            masked_vec.as_deref().filter(|_| found.len() == 1),
            steps,
        )
    };

    // (3) the graph's answer || suggestions
    let (answer, sugg) = join(
        graph_answer(g, rel.map(|r| r.0), &found, &info),
        suggestions(g, vec.as_ref(), &known, min),
    )
    .await;
    let (mut answer, verse_osis) = match answer? {
        Some((a, v)) => (Some(a), v),
        None => (None, Vec::new()),
    };
    // how the relation was found: word / stem / typo / meaning
    if let (Some(Value::Object(m)), Some((_, by))) = (answer.as_mut(), rel)
        && m.get("type").and_then(Value::as_str) == Some("relation")
    {
        m.insert("by".into(), json!(by));
    }
    super::timing::mark("answer_sugg");
    let route = vec.as_deref().and_then(route);
    super::timing::mark("route");
    // A family word next to a name ("testvérei", "apja") is stronger evidence than the router,
    // which misreads queries typed without accents ("Jezus testverei" scored as a topic). A relation
    // answer is held back only when the router is sure (margin >= 0.1) of a clearly different intent.
    let held_back = match (&route, &answer) {
        (Some(r), Some(a)) if answer_intent(a) == "relation" => {
            matches!(r.intent, "topic" | "word_study" | "events") && r.margin >= 0.1
        }
        (Some(r), Some(a)) => r.intent != answer_intent(a),
        _ => false,
    };
    // the relation answer is shown although the router guessed otherwise: say what was answered
    let mut route = route;
    if let (Some(r), Some(a)) = (route.as_mut(), answer.as_ref())
        && !held_back
        && answer_intent(a) == "relation"
    {
        r.intent = "relation";
    }
    let names = names_json(&found, &info, trans);
    let mut sugg = Value::Array(sugg);
    let mut answer = answer.unwrap_or(Value::Null);
    let mut names = names;

    // (4) one D1 batch: the answer's verses and the Hungarian texts
    let mut need = BTreeSet::new();
    for v in [&names, &answer, &sugg] {
        hungarian::needs(v, &mut need);
    }
    let vids: Vec<i128> = verse_osis
        .iter()
        .filter_map(|o| row_id(trans, o))
        .filter(|i| bindable(*i).is_some())
        .collect();
    let mut stmts = Vec::new();
    if !vids.is_empty() {
        stmts.push(store::joined_ids_stmt(db, &vids)?);
    }
    stmts.extend(hungarian::stmt(db, &need)?);
    let res = if stmts.is_empty() {
        Vec::new()
    } else {
        store::batch(db, stmts).await?
    };
    let joined: Vec<JoinedRow> = if vids.is_empty() {
        Vec::new()
    } else {
        store::rows(&res[0])?
    };
    let by_id: HashMap<i128, &JoinedRow> = joined.iter().map(|x| (x.row_id(), x)).collect();
    let hu = if need.is_empty() {
        HashMap::new()
    } else {
        hungarian::map_of(&res[res.len() - 1])?
    };
    for v in [&mut names, &mut answer, &mut sugg] {
        hungarian::apply(v, &hu);
    }
    if let Some(m) = answer.as_object_mut()
        && m.get("type").and_then(Value::as_str) == Some("pair")
    {
        let vs: Vec<Value> = verse_osis
            .iter()
            .map(|o| {
                let text = match row_id(trans, o).and_then(|i| by_id.get(&i)) {
                    None => Value::from(""),
                    Some(r) => r.text.clone().map_or(Value::Null, Value::from),
                };
                json!({ "osis": o, "ref": ref_of(o, trans), "text": text })
            })
            .collect();
        m.insert("verses".into(), Value::Array(vs));
    }
    super::timing::mark("finish");
    let out = Response {
        names,
        answer: if held_back {
            Value::Null
        } else {
            answer.clone()
        },
        suggestions: sugg,
        graph_answer: answer,
        route,
        answer_held_back: held_back,
        restored: (restored != q).then_some(restored),
    };
    Ok((serde_json::to_vec(&out)?, !degraded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_and_rel_words() {
        assert_eq!(
            letter_runs("Ki volt Dávid apja? a1bc_de", 3),
            vec!["volt", "Dávid", "apja"]
        );
        assert_eq!(
            letter_runs("Pál és Barnabás", 1),
            vec!["Pál", "és", "Barnabás"]
        );
        assert_eq!(rel_word("apja"), Some("father"));
        assert_eq!(rel_word("kapcsolata"), Some("relation"));
        assert_eq!(rel_word("dávid"), None);
        assert_eq!(rel_word_typo("testverrei"), Some("siblings"));
        assert_eq!(rel_word_typo("testvreei"), Some("siblings"));
        assert_eq!(rel_word_typo("leszarmazotai"), Some("descendants"));
        assert_eq!(rel_word_typo("tortenet"), None);
        assert_eq!(rel_word_typo("apa"), None);
        assert_eq!(rel_word_typo("szeretet"), None);
        assert_eq!(rel_title("relation"), Value::Null);
        // any case ending, by the stem
        for (w, r) in [
            ("testvéreiről", "siblings"),
            ("apjáról", "father"),
            ("fiaival", "sons"),
            ("feleségéről", "spouse"),
            ("leszármazottairól", "descendants"),
            ("őseiről", "ancestors"),
            ("anyjának", "mother"),
            ("nővéréről", "siblings"),
        ] {
            assert_eq!(rel_word_stem(w), Some(r), "{w}");
        }
        for w in [
            "fiúról",
            "tanítványai",
            "születése",
            "szeretete",
            "törvénye",
            "csodái",
            "levelei",
        ] {
            assert_eq!(rel_word_stem(w), None, "{w}");
        }
        assert_eq!(rel_word_accented("csaladfa"), Some("családfa"));
        let c = compounds("Mi történt Paddan-Arámban és Kirjat-Jeárim-ban?");
        assert_eq!(
            c.iter().map(|x| x.0).collect::<Vec<_>>(),
            vec!["Paddan-Arámban", "Kirjat-Jeárim-ban"]
        );
        assert_eq!(c[0].1, vec!["Paddan", "Arámban"]);
        let pre = name_counts("Paddan-Arámban", &HashMap::new(), &HashSet::new());
        assert_eq!(pre.len(), 1);
        assert!(pre[0].2.iter().any(|x| x.0.starts_with("Paddan@")));
        let names: HashSet<String> = ["boaz".to_string()].into_iter().collect();
        assert_eq!(
            mask_names("Kivel házasodott össze Boáz?", &names),
            "Kivel házasodott össze X?"
        );
    }

    #[test]
    fn router_data_shape() {
        let n: usize = ROUTER_INTENTS.iter().map(|x| x.1).sum();
        assert_eq!(ROUTER_VECS.len(), n * ROUTER_DIM * 4);
        // an example's own vector routes to its intent with a top score of ~1
        let v: Vec<f32> = ROUTER_VECS[..ROUTER_DIM * 4]
            .chunks(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        let r = route(&v).unwrap();
        assert_eq!(r.intent, ROUTER_INTENTS[0].0);
    }

    /// numpy's float32 `np.sort(m @ v)[-3:].mean()` for a fixed vector (tests/fixtures/router_ref_m14.json)
    #[test]
    fn router_matches_numpy() {
        let f: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/router_ref_m14.json")).unwrap();
        let v: Vec<f32> = f["v"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap() as f32)
            .collect();
        let got = route_scores(&v).unwrap();
        let want: Vec<(String, f64)> = f["scores"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, s)| (k.clone(), s.as_f64().unwrap()))
            .collect();
        let mut want_sorted = want.clone();
        want_sorted.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        for ((gk, gs), (wk, ws)) in got.iter().zip(&want_sorted) {
            assert_eq!(gk, wk);
            assert!((gs - ws).abs() < 1e-6, "{gk}: {gs} vs {ws}");
        }
    }
}
