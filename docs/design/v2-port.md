# Plan: port the v2 dev API (`local_api.py`) to the Rust Worker

Status: plan only, nothing implemented. Written 2026-11-14; owner decisions folded in the same day (§8, §9).

Reference behaviour: `bible-research/scripts/local_api.py` (1,233 lines) plus `scripts/morph.py` (201 lines, imported by `/v2/words`).
Target: this Worker (`worker` 0.7.2, `src/lib.rs`), a new D1 binding to `bible_v2`, Workers AI binding for `@cf/baai/bge-m3`, Qdrant Cloud over REST. v1 (`/suggest`, `SEARCH_DB`) stays untouched.

## 1. Ground rules

1. **The JSON is the contract.** The SvelteKit frontend (`web/src/lib/api.ts`, `types.ts`) reads exactly what Python sends. Same keys, same nesting, same `null` and empty-string choices, same ordering of arrays, same rounding, same Hungarian error strings. Python quirks are kept unless §8 lists them as an agreed deviation.
2. **No fake results.** When D1, Workers AI or Qdrant fails, the request fails with `{"error": "..."}` and 4xx/5xx, as Python does. No fallback route, no cached benchmark answers.
3. **Batched D1.** A request makes a fixed, small number of D1 round trips (`D1Database::batch`), never one per verse.
4. **Measure CPU.** Every milestone that touches search or passages is checked against the 10 ms Workers Free CPU limit (`wrangler tail` → `cpuTime`), on the worst-case inputs listed in §7.

## 2. Data: what `bible_v2` has

`bible_v2` (D1 id `cfa906b8-7369-4295-869e-54d66a343224`) was loaded by `scripts/d1_load.py` from `v2db/out/bible_v2_int_compact.sqlite`, i.e. the **integer-key schema `v2db/schema_int.sql`**, the same file Python reads. So the SQL in Python carries over almost one to one.

| Table | Key | Python reads | In D1 (`.d1_load_state.json`) | Local file | Note |
|---|---|---|---|---|---|
| `translations` | `id` TEXT | `/translations` | 9 | 9 | ok |
| `books` | `osis` | startup (`BOOKS_BY_OSIS`) | 66 | 66 | compiled in (§4) |
| `headings` | (`translation_id`,`osis_start`) | startup (`HEADINGS_INDEX`) | 7,425 | rk2011 1,686 · ruf 2,653 · bsb 3,086 | compiled in (§4) |
| `verses` | `id` = t_ord·10⁸ + vid | everywhere | **197,472** | **248,495** | **gap**: ords 1–7 complete, `ruf`(8) partial, `knb`(9) missing (by row count; verify, M0) |
| `verse_tokens` | `id` = vid | words, occurrences | 31,056 | 31,056 | ok |
| `strong_index` | `id` = 1,000,000+n (G) / 2,000,000+n (H) | words, occurrences, search | 13,910 | 13,910 | Python queries `WHERE strong = ?` (no index); Rust must use `id` |
| `lexicon` | `id` same scheme | words, verse words | 19,570 | 19,570 | same: look up by `id`, not `strong` |
| `verse_alignments` | `id` = t_ord·10⁸ + vid | words, passages, reader | **124,416** | **217,439** | **gap**: only ords 1–4 (karoli1908, rk2011, kjv, bsb); `uf`, `ruf`, `knb` missing |
| `verse_terms` | `id` = vid | occurrences | 31,056 | 31,056 | ok |
| `eval_questions` | `id` | `/eval/questions` | 198 | 198 | ok |
| `verse_map`, `eval_runs`, `eval_judgments` | | not used by Python | loaded | | out of scope |

Consequences:

* **Schema migrations are not in this repo.** Add `migrations_v2/0001_schema_int.sql` (a copy of `schema_int.sql`, `IF NOT EXISTS`) and point the new binding's `migrations_dir` at it, so the repo describes the database it reads. Applying it to the existing D1 is a no-op.
* **Lookups by Strong's number go through the integer id.** `strong_id("G26") = 1_000_026`, `strong_id("H3068") = 2_003_068`. All 13,910/19,570 rows follow the scheme (checked: no letter-suffixed Strong's in the data). Without this, every `/v2/words` call scans ~14k + ~20k rows on D1.
* **Additive table needed for `renderings_of`** (§3.4): `strong_renderings(id INTEGER PRIMARY KEY, rk2011 TEXT, bsb TEXT)`, built offline. ~14k rows ≈ 14k writes.
* **Optional additive columns** if the occurrences gate (§3.5) fails: `verse_terms.norm REAL`, `strong_index.verse_ids TEXT`.
* **Load gap (decided: launch without it).** v2 launches with karoli1908, rk2011, kjv, bsb (plus the original-language texts sblgnt and wlc, which are fully loaded). The missing `verses` (ruf/knb) and `verse_alignments` (uf/ruf/knb, ~93k rows) are a later optional milestone (M12). Until then the Worker serves only the translations in a `V2_TRANSLATIONS` var (deviation 6, §8), so a half-loaded `ruf` is never shown, and parity runs against a Python copy reading a D1-shaped database (§6).

ID helpers (`src/v2/ids.rs`), identical to Python:

| Python | Rust |
|---|---|
| `_osis_to_base_vid(osis)` (0 on bad input) | `fn base_vid(osis: &str) -> u32` |
| `osis_to_verse_id(trans, osis)` | `fn row_id(trans: &str, osis: &str) -> Option<u64>` |
| `TRANS_ORDS` (unknown → 2) | `fn trans_ord(t: &str) -> u64` (`match`, default 2) |
| `id → osis` (in `section_osis_list`, context) | `fn osis_of(row_id: u64) -> String` |

## 3. Endpoint and helper mapping

New module tree (all under `src/v2/`, wired from `src/lib.rs` by one line: paths starting with `/v2/` go to `v2::handle(req, env).await`, before the v1 `Router`; CORS stays in `main`):

```
src/v2/
  mod.rs          handle(): path dispatch (same order as do_GET), ApiError -> {"error"} JSON, OPTIONS
  error.rs        ApiError { status, message }
  ids.rs          base_vid, row_id, trans_ord, osis_of, strong_id
  fold.rs         fold(), strip_non_word_edges(), strip_surface()
  pyfmt.rs        round_py(x, n)  (Python round() semantics)
  data/           generated, committed: books.rs, aliases.rs, headings.rs, clean_glosses.rs, morph_labels.rs
  books.rs        BOOKS lookup, resolve_book()
  headings.rs     pericope_for(osis, trans)
  store.rs        batched D1 access: verses_by_ids, alignments_by_ids, tokens_by_vids, ranges
  verse.rs        VerseRow (get_verse_row), PassageVerse (passage_verse), range_label
  morph.rs        describe(code, lang)  (port of morph.py)
  words.rs        GET /v2/words/{strong}, word_in_verse, format_definition, renderings
  occurrences.rs  GET /v2/words/{strong}/occurrences, strong_occurrences()
  context.rs      GET /v2/verses/{osis}/context
  verse_words.rs  GET /v2/verses/{osis}/words
  read.rs         GET /v2/read/{book}[/{chapter}]
  lists.rs        /v2/translations, /v2/books, /v2/eval/questions
  reference.rs    parse_reference, reference_passages
  passages.rs     build_passages
  search/mod.rs   POST /v2/search: routing, hits, debug block
  search/embed.rs Workers AI query vector
  search/qdrant.rs batch search, payload parsing
  search/rrf.rs   weighted RRF fusion
```

Shared response structs live next to their handler and derive `Serialize` with field order equal to Python's dict order (the diff compares parsed JSON, but keeping the order makes manual diffs readable). Dicts whose key order comes from data (`distribution_by_book`, `ranks`) use `serde_json` with `preserve_order`, or `IndexMap`.

### 3.1 Summary table

| Endpoint / helper | Python | Rust module :: fn | D1 tables (columns) | D1 round trips | In `bible_v2`? |
|---|---|---|---|---|---|
| `GET /v2/translations` | `do_GET` | `lists::translations` | `translations`(id, ord, lang, name, license, has_words) | 1 | yes |
| `GET /v2/books` | `BOOKS_BY_ORD` | `lists::books` | none (compiled `data/books.rs`) | 0 | yes (source) |
| `GET /v2/eval/questions` | `do_GET` | `lists::eval_questions` | `eval_questions`(id, lang, tag, question, category, expected, primary_verses, answer_groups, status) | 1 | yes |
| `GET /v2/words/{strong}` | `do_GET`, `word_in_verse`, `renderings_of`, `format_definition`, `CLEAN_GLOSSES` | `words::get_word` | `lexicon`, `strong_index`(occurrences, verse_count, by_book), `verse_tokens`, `verse_alignments` (7 translations), `verses` (ref only), **`strong_renderings`** | 1 batch (+1 if `osis`) | all but `strong_renderings`; alignments only ords 1–4 |
| `GET /v2/words/{strong}/occurrences` | `strong_occurrences`, `get_verse_row` | `occurrences::get` | `strong_index.hits`, `verse_terms`, `verse_tokens`, `verses` | 3 sequential | yes |
| `GET /v2/verses/{osis}/context` | `do_GET`, `passage_verse`, `get_pericope_for_osis` | `context::get` | `verses`, `verse_alignments` | 1–2 | yes (gaps above) |
| `GET /v2/verses/{osis}/words` | `do_GET` | `verse_words::get` | `verse_alignments` (trans + bsb), `verse_tokens`, `lexicon`, `verses` | 2 | yes |
| `GET /v2/read/{book}` | `chapter_count`, `chapter_verse_count` | `read::book` | `verses` (ids only) | 1 | yes |
| `GET /v2/read/{book}/{chapter}` | `do_GET`, `passage_verse` | `read::chapter` | `verses`, `verse_alignments` | 1 batch | yes |
| `POST /v2/search` route `reference` | `parse_reference`, `resolve_book`, `reference_passages` | `reference::*`, `search::handle` | `verses`, `verse_alignments` | 2 | yes |
| route `lexicon` (Strong's) | `strong_occurrences`, `passage_verse` | `occurrences::strong_occurrences`, `search::handle` | as occurrences + `verse_alignments` | 3 | yes |
| route `vector` | `search_qdrant_rrf`, `get_embedding`, `build_passages` | `search::{embed,qdrant,rrf}`, `passages::build_passages` | `verses`, `verse_alignments` | 2 | yes |
| `debug` block | `do_POST` | `search::Debug` | | | |
| 404 fallback | `{"error":"Endpoint not found"}` | `mod::handle` | | | |

### 3.2 `GET /v2/translations`, `/v2/books`, `/v2/eval/questions`

* **translations**: `SELECT id, ord, lang, name, license, has_words FROM translations ORDER BY ord` → `[{id, ord, lang, name, license, has_words: bool}]`.
* **books**: the 66 compiled entries in `ord` order, each `{ord, osis, testament, name_hu, name_en}` (Python dict key order).
* **eval/questions**: same query, no `ORDER BY` (Python relies on table order; D1 `WITHOUT ROWID` on `id` TEXT returns PK order, so add `ORDER BY id` and confirm with the diff). Mapping kept exactly: `scope ← tag`, `query ← question`, `expected_verses` = `expected` split on `;` trimmed non-empty, `primary_verses` the same from `primary_verses`, `related_verses` = expected items whose trimmed value is not in the **untrimmed** `primary_verses.split(";")` list (Python quirk: an item with a space after `;` is counted as related; keep it), `status` default `"pending"`, `note: ""`. `answer_groups` is selected but not returned.
* Tests: whole-response diff, no parameters.

### 3.3 `GET /v2/words/{strong}` (`words.rs`)

Flow: `strong = path.to_uppercase()`; one batch:

1. `SELECT lemma, translit, translit_alt, gloss_en, def_en, gloss_hu, gloss_hu_source FROM lexicon WHERE id = ?`
2. `SELECT occurrences, verse_count, by_book FROM strong_index WHERE id = ?`
3. `SELECT rk2011, bsb FROM strong_renderings WHERE id = ?`
4. only with `?osis=`: `SELECT lang, tokens FROM verse_tokens WHERE id = ?vid`, `SELECT id, words FROM verse_alignments WHERE id IN (t·10⁸+vid for the 7 TRANSLATION_LABELS)`, and the rk2011 `verses` row for `ref` (only needs the book name, see `verse.rs`).

`strong_id()` fails to parse (e.g. `XYZ`) → same 404 as an unknown row: `{"error": "Strong code XYZ not found"}`.

Response (key order as Python): `strong, lemma, translit (translit or translit_alt or ""), pos ("Héber szó" if H… else "Görög szó"), gloss_en, definition_en, here, renderings, gloss_hu, gloss_hu_source, definition_hu (""), is_machine_hu, total_occurrences, total_verses, distribution_by_book`.

* **CLEAN_GLOSSES** → `data/clean_glosses.rs` as a `match` (61 entries, copied verbatim, generated so the two never drift). Hit: `gloss_hu` from the table, `is_machine_hu: false`, `gloss_hu_source: null`. Miss: `gloss_hu = lexicon.gloss_hu or ""`, `is_machine_hu = gloss_hu != "" && gloss_hu_source != "reviewed"`, `gloss_hu_source` as stored (may be `null`).
* **`format_definition`**: four regex substitutions. Port with hand-written scanners (the patterns use lookaheads, which the `regex` crate lacks): `<br>`/`<br/>` → `\n`; drop `<…>`; whitespace + `__` before `[IVX0-9a-z]+\.` → `\n`; whitespace before `\d+[a-z]?\d*[a-z]?\) ` → `\n`; then trim lines, drop empty. Golden-test on all 19,570 `def_en` values (Python output dumped to a fixture file, compared in `cargo test`).
* **`here` (`word_in_verse`)**: `null` when no `osis` query param (empty string also counts as absent). `pos` parsed only when all ASCII digits. Token pick: first token with `t[0]==pos && t[4]==strong`, else first with `t[4]==strong`, else `here: null`. `surface` = `t[1]` stripped of the chars `.,;:·׃ ’”“` at both ends. `parsing` = `morph::describe(t[5], lang)`. `translations`: for each of `rk2011, ruf, uf, karoli1908, knb, kjv, bsb` (labels as in `TRANSLATION_LABELS`), the alignment words with `len>2 && w[2]==tok.pos && w[1]==strong`, each with non-word edge chars removed, joined with a space; entries with no words are left out. `ref` uses rk2011 names (`"János 3:16"`).
* **`morph.rs`**: straight port of `morph.py` (`L` label table → `data/morph_labels.rs`, `_greek`, `_hebrew_part`, `_pgn`, `describe`). Golden-test: every distinct `morph` code in `verse_tokens` (Python → fixture JSON, compared in `cargo test`).
* **`renderings`**: see 3.4.
* **`distribution_by_book`**: `by_book` JSON passed through as `RawValue` (keeps order, zero parse cost); `{}` when missing.

Parity inputs: `G26`, `g26` (case), `G3588`, `G2316`, `H3068`, `H853`, `H7965`, `G1` (no strong_index row?), `G99999` (404), `XYZ` (404); with place: `G26?osis=John.13.34&pos=12`, `G26?osis=John.13.34` (no pos), `G26?osis=John.13.34&pos=abc`, `H430?osis=Gen.1.1&pos=3`, `G2316?osis=John.1.1`, `G26?osis=Gen.1.1` (word not in verse → `here: null`), `G26?osis=Nope.1.1`.

### 3.4 `renderings_of` must become a precomputed table

Python scans **all** rk2011 and bsb alignment rows (~62k JSON blobs) on first use and keeps the table in memory. A Worker cannot do that per isolate (rows read and CPU both far over budget). Plan:

* New offline script `bible-research/v2db/build_renderings.py` imports `renderings_of` logic from `local_api.py` unchanged (call the function, do not re-implement it), and writes `strong_renderings(id, rk2011, bsb)` with the per-Strong's JSON `[[word, count], ...]` exactly as Python returns it. Load with `d1_load.py` (add the table to `get_table_sequence`).
* Rust passes both columns through as `RawValue`: `"renderings": {"rk2011": <raw or []>, "bsb": <raw or []>}`.
* Consequence: the Unicode NFD grouping (`key[:5]`), `EN_FUNCTION_WORDS`, the 0.8 confidence and 3 % floor rules stay in Python only. One place, no port risk.
* Rebuild whenever alignments change.

### 3.5 `GET /v2/words/{strong}/occurrences` (`occurrences.rs`)

`strong_occurrences(strong, from, limit=20)` port:

1. `SELECT hits FROM strong_index WHERE id = ?` → parse `["Osis:pos", …]` into an ordered map osis → positions (first-seen order; Python dict). Empty/missing → `[]`.
2. One statement: `SELECT id, terms FROM verse_terms WHERE id IN (SELECT value FROM json_each(?1))` with all candidate vids as one JSON array parameter (avoids D1's 100 bound-parameter limit), plus the `from` verse.
3. Score: if the `from` verse has terms, `sim = Σ_{k in src order} w·t[k] / (src_norm·norm)` (0 when `norm` is 0), else `sim = t[strong]` (0 when absent). Sum in the same key order as Python (parse `terms` as an ordered `Vec<(&str, f64)>`) so the doubles are bit-identical.
4. Skip `osis == from`. Stable sort by `(-sim, vid)`, take `limit`.
5. Only for the kept rows plus `from`: `SELECT id, tokens FROM verse_tokens WHERE id IN (json_each)`, `forms(osis, positions)` = set of `surface_plain` (`t[2]`) at those positions; `identical_form = src_forms non-empty && intersect`.
6. `from` is accepted only when its book is known and it has two dots (Python check), otherwise treated as absent.

Handler output per row: `{osis, ref, translation, text, identical_form, similarity_rank (1-based), similarity_score: round(sim,3)}`, with `ref`/`text` from one batched `verses` query (`get_verse_row` semantics, §3.10). `translation` query param validated as in deviation 6 (absent → `rk2011`, unknown → 400); `sort` is ignored (as in Python).

**CPU gate (decide in M6, see §11):** worst cases are `G3588` (hits JSON 286 KB, ~7,000+ verses), `H853` (157 KB), `G2532` (131 KB), `H3068` (92 KB). Python parses one `terms` JSON per candidate. In Wasm that is several ms for the big ones. If `cpuTime` > ~6 ms on these:

* **Option B (SQL pushdown):** add `verse_terms.norm` and `strong_index.verse_ids` (JSON int array) offline; the Worker builds one query `SELECT id, (COALESCE(terms->>'$.G25',0)*?2 + …) AS dot, norm FROM verse_terms WHERE id IN (SELECT value FROM json_each((SELECT verse_ids FROM strong_index WHERE id=?1)))` with ≤ ~20 source terms bound as parameters; D1 does the arithmetic, the Worker only sorts floats. Parity risk: SQLite's float sum order equals Python's only if the terms are summed in the same key order; compare at 3 decimals (the rounding) and accept tie-order differences only if the diff script shows none on the test set.
* Rows read: Option A and B both read one `verse_terms` row per candidate (~7k for G3588). Cache responses (§6) so this happens once per `(strong, from, translation)`.

Parity inputs: `G26?from=John.13.34`, `G26?from=1John.4.8`, `G26` (no from: TF-IDF weight ordering), `G25?from=John.3.16&translation=bsb`, `H2617?from=Ps.136.1`, `H7965?from=Num.6.26`, `G3588?from=John.1.1` (worst case), `H853?from=Gen.1.1`, `G26?from=Bad.1.1`, `G26?from=John.3` (malformed), `G99999` (`[]`).

### 3.6 `GET /v2/verses/{osis}/context` (`context.rs`)

* Path regex `[A-Za-z0-9.]+`. Python crashes (500) on fewer than three parts or non-numeric chapter/verse; Rust returns 400 `{"error": "Invalid OSIS …"}` (deviation, §8).
* `scope` lower-cased, default `window`; anything but `pericope` behaves as window but is echoed as given.
* **window**: verses `v-1 … v+1` (from 1) in the same chapter; each through `passage_verse` (dropped when the translation has no text) plus `is_target`. `range: null`.
* **pericope**: `pericope_for(osis, trans)` → `(s, e, title)`; one statement `SELECT v.id, v.text, v.text_plain, a.words FROM verses v LEFT JOIN verse_alignments a ON a.id = v.id WHERE v.id BETWEEN ? AND ? ORDER BY v.id` (verses and alignments share the same row id, so the join replaces two N+1 loops). No length cap (Python has none). `range: {start, end, count}` where `count` = verses returned.
* `title` = pericope title in pericope scope, else the verse's `pericope_title` (same function → same value or `null`).
* Response: `{target_osis, scope, translation, title, range, verses: [{osis, ref, verse_num, text, text_plain, words, is_target}]}`.

Parity inputs: `John.3.16` window/pericope × rk2011/bsb/karoli1908/kjv/ruf; `Gen.1.1` (window at verse 1); `Ps.119.176` (last verse); `Matt.5.3` pericope (long section); a heading crossing a chapter boundary (pick one of the 32 rk2011 ones from `headings` where chapter(start) ≠ chapter(end)); `Rom.16.27` + `Mark.16.9` (book end / textual variants); `Acts.8.37` in rk2011 (may be missing); `sblgnt` (no alignments, empty words); `John.3` (400).

### 3.7 `GET /v2/verses/{osis}/words` (`verse_words.rs`)

Batch 1: `verse_alignments` rows `t·10⁸+vid` and `4·10⁸+vid` (bsb, only when trans not bsb/kjv), `verse_tokens` `vid`, the `verses` row.
Batch 2: `SELECT id, lemma, translit, gloss_en, gloss_hu FROM lexicon WHERE id IN (json_each)` for the distinct Strong's numbers of the verse (Python does one query per word).

Rules kept exactly:

* Defaults: unknown book → ord 40, missing chapter/verse → 1 (Python quirk; keep).
* With alignment row: for each `w` (index `idx`): `pos: idx`, `token_pos: w[2]`, `orig: {surface (stripped), translit}` from tokens by `w[2]` or `null`, `en`: bsb words for that token position (edge-stripped, space-joined) or `""`, `surface` and `surface_plain` both `w[0]`, `lemma`/`translit` from lexicon, `strong`: `w[1]` or `null` (empty string → `null`), `morph: null`, `gloss`: CLEAN_GLOSSES, else `gloss_hu or gloss_en`, `is_machine: strong && w[3] != "bsb"` (non-string/absent `w[3]` counts as `"m"`), `confidence: w[4]` or `null`.
* Without alignment row: the original tokens `{pos, surface, surface_plain, lemma, strong, morph, translit, gloss, is_machine: false, confidence: 1.0}`.
* Response: `{osis, ref, translation, text, text_plain, pericope_title, words}` (the `get_verse_row` dict spread first).

Parity inputs: `John.3.16` × rk2011, bsb, kjv, karoli1908; `Gen.1.1` × rk2011, wlc, kjv; `John.1.1?translation=sblgnt` (no alignment → tokens); `Ps.23.1` rk2011; `Matt.1.1` (names); `John.11.35`; `Ruth.1.16?translation=ruf` (not in `V2_TRANSLATIONS` at launch → 400 on both sides, see §6).

### 3.8 `GET /v2/read/{book}[/{chapter}]` (`read.rs`)

* Book must be an exact OSIS in `BOOKS` (case-sensitive, as Python), else 404 `Unknown book X`.
* **Book**: one statement `SELECT (id % 1000000) / 1000 AS ch, MAX(id % 1000) AS last FROM verses WHERE id BETWEEN ?base+1000 AND ?base+999999 GROUP BY ch ORDER BY ch` replaces `chapter_count` + one `chapter_verse_count` per chapter (Psalms: 150 queries). `chapters` = max `ch`; `verse_counts[c-1]` = `last` or 0 for chapters with no rows (Python fills from 1..n_ch). Response `{book, chapters, verse_counts}`.
* **Chapter**: one batch: the GROUP BY above (for `chapters`) and the chapter range joined with alignments (as in 3.6). `last == 0` → 404 `"{book} {ch} not found"`. Python iterates `1..=last` and drops verses without text; the range query returns the same set. Each verse gets `title` = `pericope_for(osis, trans).title`. Response `{book, chapter, chapters, translation, verses}`.

Parity inputs: `John`, `Ps`, `Obad`, `john` (404), `Xyz` (404); `John/3`, `Ps/119`, `Ps/151` (404), `Gen/1?translation=bsb`, `Matt/5?translation=karoli1908`, `Rom/1?translation=uf`, `Mal/4?translation=rk2011` (versification: rk2011 has 3 chapters?), `John/1?translation=sblgnt`.

### 3.9 `POST /v2/search` (`search/mod.rs`)

Request: `{q, lang, fusion}`. `q` trimmed; `lang` default `"hu"`, only `hu`/`en` accepted (deviation 6); `text_trans = "rk2011" if lang == "hu" else "bsb"`; `fusion` null → defaults; `weights = {verse, window, pericope}` as floats (0.50/0.25/0.25). Invalid JSON body → 400 (Python: 500, §8).

Routing order, exactly as Python:

1. `m_s` = regex `\b([GH]\d{1,5})\b` (case-insensitive) anywhere in `q`.
2. If `q` non-empty and no `m_s`: try `reference_passages(q, text_trans)`. Non-empty → route `reference`.
3. Else if `m_s` → route `lexicon`.
4. Else → route `vector` (`q` empty → 400 `"Üres keresés."`).

Note: an empty `q` with a Strong's number is impossible, and an empty `q` always ends in the 400.

Response for every route: `{query, route, route_reason, model: "bge-m3", lang, total_hits, hits, passages, debug}`; `route_reason` strings copied verbatim (Hungarian, with `→`).

#### Route `reference` (`reference.rs`)

* `parse_reference(q)`: the top-level pattern `REF_RE` and the part grammar are ported as a small hand-written scanner (no regex), operating on chars:
  * book group: optional `[1-3]`, optional spaces, optional `.`, optional spaces, then letters from the set `A-Za-zÁÉÍÓÖŐÚÜŰáéíóöőúüű` (not general Unicode letters), optional `.`, optionally one more space-separated letter word; then optional spaces; then the rest must start with a digit or be empty. The regex backtracks on the optional second word ("Song of 3"…); the scanner tries "with second word" then "without" to match.
  * `resolve_book(name)`: `fold(name)` with spaces removed; exact alias hit; else, if ≥ 3 chars, the unique osis among aliases starting with the key.
  * rest split on `\s*;\s*`; each part: `C-C2` (chapters `C..=min(C2, C+30)`, verses 1–999), `C[,.:]items` (items split on `,`, each `V` or `V-V2`), or bare `C` (whole chapter, or a further verse of the previous chapter when `cur_ch` is set and ranges exist). Any non-matching part → not a reference.
* `reference_passages(q, trans, cap=150)`: group ranges per chapter in first-seen order; per chapter clamp to `last` (MAX verse), dedupe and sort verses, cap at 150 shown in total; one passage per chapter: `{rank, view ("verse" if 1 verse else "window"), title (pericope of first verse), ref (range_label), translation, anchor_osis, total_verses, truncated: false, score: 1.0, hit_count, verses, match: "reference"}`, verses with `is_hit: false`, `gap_before`.
* D1: batch 1 = the chapter MAX queries (one per distinct chapter, ≤ 31 for `Mt 5-6`-style ranges, bounded by the `+30` rule); batch 2 = one joined `verses`+`verse_alignments` statement with `id IN (json_each(?))`.
* `hits` = the first passage's first 10 verses as `{verse: get_verse_row, rank, score: 1.0}` (no `pericope_title` key on this route; keep).

Parity inputs (hu and en): `Jn 3,16-18`, `Ján 3,16`, `John 3:16-18`, `Jn 3.12,1-20` (chapter 3, verses 12 and 1–20), `Ján 3,16; 4,1-5`, `Ján 3-4`, `Mt 5-6`, `1Kor 13`, `1 Kor 13,4-7`, `1. Kor 13`, `Ps 23`, `Zsolt 23`, `Zs 23,1`, `Psalms 151` (empty → falls to vector), `Gen 1`, `1Móz 1,1`, `Én 2,1`, `Song 2:1`, `Jel 22,21`, `Rev 22:21`, `Jud 1,1` (Jude vs Judges), `Bír 5`, `Mt 28,19-21` (clamped), `Ps 119` (176 verses), `Ps 1-150` (cap 150 / +30 chapters), `Ján 3 16` (not a reference → vector), `szeretet` (vector), `Kor 13` (ambiguous prefix → vector), `Mózes 1` (unique prefix?).

#### Route `lexicon`

`strong_occurrences(strong, None, 10)` → `hits[i] = {verse: get_verse_row(osis, text_trans), rank, score: similarity, pericope_title}`; `passages[i]` = one-verse passage `{rank, view: "verse", title, ref, translation, anchor_osis, total_verses: 1, truncated: false, score, hit_count: 1, verses: [passage_verse + is_hit true, gap_before false]}` (skipped when the verse has no text in `text_trans`; `rank` counts only kept passages). D1: the occurrences queries + one joined verses/alignments statement.

Parity inputs: `G26`, `g26`, `H3068`, `agapé G26`, `G3588` (CPU), `H99999` (no hits → empty lists, 200), with `lang: en` for each.

#### Route `vector`

1. Config check first: missing `QDRANT_URL` or `QDRANT_API_KEY` → 503 `"A vektoros index nincs beállítva (QDRANT_URL / QDRANT_API_KEY hiányzik)."`.
2. **Embedding** (`search/embed.rs`): `env.ai("AI")?.run("@cf/baai/bge-m3", {"text": [q]})` → `data[0]` (1024 floats). Error → 503 `"A vektoros keresés nem sikerült: …"`. `debug.embedder = "Workers AI"` (same string as Python).
3. **Qdrant** (`search/qdrant.rs`): Python sends 6 parallel `points/search` calls (lang × {verse, window, pericope}, limit 15, filter `lang` + `level`). Rust sends **one** `POST /collections/bible_bge_m3_1024/points/search/batch` with the 6 searches in the same order, `with_payload: {"include": ["verse_ids", "heading"]}`, `with_vector: false`. One subrequest instead of six; results identical (same ANN query per entry). Collection name in a var `QDRANT_COLLECTION` (default as Python).
   * Python swallows a failing level (`[]`, prints). The batch call is all-or-nothing: HTTP ≠ 200 → 503. Agreed deviation (§8): a partial index answer is not silently fused.
   * `CROSS_LANG_WEIGHT` → Worker var, default `0.75`; `0` drops the 3 other-language searches (batch of 3).
4. **Fusion** (`search/rrf.rs`), exactly Python's loop: for `(src, scale)` in `[(lang, 1.0), (other, CLW)]`, for `(lvl, weight)` in verse/window/pericope, for `rank, hit`: `contrib = scale*weight/(60+rank+1)`; for each `v` in `verse_ids`: `rrf[v] += contrib`; details created on first sight with `cos = hit.score`, `heading = payload.heading if src == lang else None`; `ranks[lvl] = min(…, rank+1)`; `scores[lvl] += contrib`; heading filled if empty; `cos = max`. `other = "en" if lang == "hu" else "hu"` (`lang` is already validated to `hu` or `en`, deviation 6).
   * Data structures: `IndexMap<String, f64>` for `rrf` (insertion order matters for ties), `IndexMap<&'static str, …>` for `ranks`/`scores` (order of first contribution decides `best_level` ties via Python's `max`).
   * Sort: stable sort by score descending (Python `sorted(..., reverse=True)` keeps insertion order for equal scores). Use `sort_by(|a, b| b.1.partial_cmp(&a.1))` (stable).
   * Empty → 503 `"A vektoros index nem adott találatot (Qdrant hiba vagy üres válasz)."`.
5. `passages = build_passages(sorted, details, text_trans)` (3.11).
6. `hits` = top 10: `{verse: get_verse_row, rank, score: round4, vector_cosine: round3, pericope_title: heading or verse's pericope_title, rrf_breakdown: {verse_score, window_score, pericope_score (round4, 0.0 default), verse_rank, window_rank, pericope_rank (null when absent)}}`.

D1 for this route: two round trips total (§3.11), the top-10 hit verses are added to the second batch.

Parity inputs (vector results depend only on Qdrant + Workers AI, both shared, so they must match exactly): `szeretet`, `Isten szeretete`, `a hegyi beszéd`, `hegyi beszéd boldogmondások`, `megbocsátás`, `Jézus feltámadása`, `ne féljetek`, `love your enemies`, `the good shepherd`, `faith without works`, `where was Jesus born`, single char `a`, emoji `🙂`, 500-char query, each with `lang` hu and en; fusion `{1,0,0}`, `{0,0,1}`, `{0.5,0.25,0.25}`, `{0.2,0.5,0.3}`; plus the 198 `eval_questions` (all, default fusion) as the bulk set. Run each Python/Rust pair close in time (the index is static, so no drift expected).

### 3.10 Verse helpers (`verse.rs`, `headings.rs`, `store.rs`)

* `get_verse_row(osis, trans)` → `VerseRow {osis, ref, translation, text, text_plain, pericope_title}`; `ref` = `"{name} {c}:{v}"` with `name_en` for bsb/kjv else `name_hu` (falls back to the raw book code); `text_plain = text_plain or text`; missing row → `text: ""`, `text_plain: ""`. Never another translation's text.
* `passage_verse(osis, trans)` → `None` when `text` is empty; else `{osis, ref, verse_num, text, text_plain, words: [{surface, strong (null if absent), pos (null if absent)}]}`. `strong` keeps `""` as `""` here (Python `w[1] if len(w)>1`; differs from `/words`, keep).
* `pericope_for(osis, trans)`: heading set `bsb` for bsb/kjv, `ruf` for ruf, else `rk2011`; first heading in `(start, end)` order containing the vid; else `(osis, osis, None)`. Static data + binary search to the last start ≤ vid, then scan back for the earliest-start containing range, which equals Python's "first match in sorted order" (headings can nest or overlap; the golden test covers all 7,425 + every verse id).
* `range_label(first_ref, last_ref)`: string logic copied (split at the last space, same-chapter shortening, `–` en dash).
* `store.rs`: the only place that talks to D1. All multi-row reads use `WHERE id IN (SELECT value FROM json_each(?1))` or `BETWEEN`. Functions return `HashMap<u64, Row>`; callers keep order themselves. Rows are deserialised into small structs (`#[derive(Deserialize)]`) with `words`/`tokens` kept as `String` and parsed lazily only for verses that are shown.

### 3.11 `build_passages` (`passages.rs`)

Restructured as **compute → fetch ids → compute → fetch text → assemble**, same results:

1. *(no I/O)* Group sorted verses into sections by `pericope_for` (static), first-seen order. For each section until 10 passages: `by_verse`, `by_window`, `best_level` (first max in `scores` insertion order), view rules (≥2 verse hits → pericope; 1 → `best_level` and anchor = that verse; window hits spanning > 2 → pericope; else window; nothing → pericope; pericope without title → window). The `limit` check in Python counts *emitted* passages, and a passage is dropped when none of its verses has text; so compute up to, say, 14 candidate sections and cut to 10 after assembly. (Exact rule: emit in order, stop at 10; extra candidates only cost a few rows.)
2. *(D1 batch 1)* For pericope candidates: `SELECT id FROM verses WHERE id BETWEEN ? AND ?` per section (≤14 statements, one `batch` call) = `section_osis_list`.
3. *(no I/O)* `ids` per view (window = v-1..v+1 from 1, no chapter check, as Python); `total`; truncation when pericope and `total > LONG_SECTION (24)`: keep ±2 around each hit index (or around index 0 if no hit), plus the first 8 when no hit is in `ids`; collect every verse id that is shown, plus `ids[0]` and `ids[-1]` of truncated passages (for `ref`), plus the top-10 hit verses.
4. *(D1 batch 2)* one joined `verses` + `verse_alignments` statement over that id set (`json_each`).
5. *(no I/O)* assemble: skip verses without text, `is_hit`, `gap_before` (index-based, as Python), `ref` (`range_label` of shown verses, or of `ids[0]`/`ids[-1]` rows when truncated, which uses `get_verse_row` refs even if those verses lack text), `score` round 4, `vector_cosine` round 3, `best_level`, `ranks`, `hit_count = |hits ∩ ids|`.

Output per passage: `{rank, view, title, ref, translation, anchor_osis, total_verses, truncated, score, vector_cosine, best_level, ranks, hit_count, verses}`.

### 3.12 Debug block

Python always returns it (the frontend sends no `debug` flag). Rust keeps that:

| Key | Python | Rust |
|---|---|---|
| `embed_time_ms` | wall time of embedding | `Date::now()` around the AI await (Worker clocks advance across I/O, so this is real) |
| `qdrant_time_ms` | wall time of the 6 parallel calls | wall time of the one batch call |
| `d1_time_ms` | total − embed − qdrant | same formula |
| `cpu_time_ms` | `process_time()` | **not measurable inside a Worker** (clocks freeze during computation). Return `null`; change the frontend type to `number \| null` and show "—"; the real value comes from `wrangler tail` / Workers Logs `cpuTime`. Open question Q3. |
| `dimensions` | 1024 | 1024 |
| `embedder` | `"Workers AI"` on vector route, `null` otherwise | same |
| `fusion_weights` | weights on vector route, else `null` | same |
| `retrieval_counts` | 15/15/15 or 0/0/0 | same |

`0` timings on non-vector routes stay `0` (Python sends int 0 there, float elsewhere; the diff compares numerically).

## 4. Preloaded structures: where they live in a Worker

| Python structure | Size | Choice | Why |
|---|---|---|---|
| `BOOKS_BY_OSIS`, `BOOKS_BY_ORD` | 66 rows | compiled: `data/books.rs` (`static BOOKS: [Book; 66]`, index = ord−1; osis lookup via `match`) | never changes; 0 rows read, 0 parse |
| `BOOK_ALIASES` + `_ALIAS_KEYS` | ~400 keys | compiled: `data/aliases.rs`, `static ALIASES: &[(&str, &str)]` sorted by key, binary search for exact, linear prefix scan for the ≥3-letter rule | generated by running Python's own code, so override order and folding are exactly Python's |
| `HEADINGS_INDEX` | 7,425 rows, ~370 KB text | compiled: `data/headings.rs`, `static HEADINGS_RK2011/RUF/BSB: &[(u32, u32, &str, &str, &str)]` sorted | needed on every passage/verse response, many lookups each; a D1 query per lookup would be N+1 and the PK is `(translation_id, osis_start)` TEXT, not range-searchable; loading all rows per isolate costs 7.4k rows read per cold start. Adds ~0.4 MB to the Wasm (well under the 3 MB compressed Free limit; check in M1) |
| `CLEAN_GLOSSES` | 61 | compiled `match` | |
| `morph.L` | ~70 labels | compiled | |
| `TRANS_ORDS`, `TRANSLATION_LABELS`, `EN_FUNCTION_WORDS` | tiny | code | `EN_FUNCTION_WORDS` only in the renderings build script |
| `_RENDERINGS` | ~14k × 2 | D1 table `strong_renderings` (§3.4) | too big to compile, too expensive to build |
| `QDRANT_*`, `CROSS_LANG_WEIGHT` | | `wrangler.toml` vars + `QDRANT_API_KEY` secret | |

Generator: `bible-research/v2db/gen_rust_static.py` imports `local_api.py`'s module-level data (it already opens the sqlite file) and writes the `src/v2/data/*.rs` files. They are committed. A `cargo test` checks invariants (66 books, alias count, headings sorted); the parity suite catches drift against Python. Rerun the generator whenever headings or book names change.

## 5. Risks

| Risk | Where | Mitigation |
|---|---|---|
| **10 ms CPU** on Workers Free | RRF: ~90 Qdrant hits, a few hundred verse ids: well under 1 ms. The cost is JSON: Qdrant response (~30–60 KB without vectors), alignment `words` for every shown verse (up to ~2.2 KB each; 10 passages × ≤ ~15 shown verses ≈ 150–250 KB), and the response serialisation | `with_payload.include` (only `verse_ids`, `heading`), `with_vector: false`; deserialise alignments into borrowed `&str` tuples (`serde` with `#[serde(borrow)]`), not `serde_json::Value`; parse only shown verses; second line of defence: shape `words` in SQL (`json_group_array(json_object('surface', value->>0, 'strong', value->>1, 'pos', value->>2))` over `json_each(words)`) and splice the result as `RawValue`, moving the work to D1. Measure in M8 before deciding; gate in §11 |
| | occurrences for `G3588`/`H853` | §3.5 gate, Option B |
| | `read/Ps/119` (176 verses, ~250 KB of alignments) | same borrowed parse; measure |
| | first request in an isolate | no runtime regex compilation for hot paths (hand-written scanners), static data needs no parsing |
| **N+1 queries** | `passage_verse` (2 queries/verse), `get_verse_row` (1/verse), `chapter_verse_count` (1/chapter), lexicon (1/word), `terms()`/`forms()` (1/occurrence) | `store.rs` batch functions, `json_each` id lists, verses⋈alignments on the shared row id, one `GROUP BY` for chapter counts; target ≤ 3 D1 round trips per request (§3.1) |
| **D1 rows read** (5 M/day Free) | `json_each` id lists, ranges, the 7k-row occurrence worst cases, `/read/{book}` (reads every verse of the book) | integer-PK lookups only; `Cache-Control: public, max-age=86400` + Cache API on every GET (data is immutable between loads), so repeats read no D1 rows (§10); never `WHERE strong = ?` |
| **D1 limits** | 100 bound parameters per statement, statement size 100 KB | id lists as one JSON parameter through `json_each` |
| **Unicode folding** | `fold()` (NFD + drop Mn + `[^a-z0-9 ]` → space), `\w` edge stripping, `str.strip` sets | hand-written `fold_char` table for U+00C0–U+024F (Latin-1 Supplement + Extended-A/B) mapping to base letters, everything else non-ASCII → space (which is what Python ends up with after `[^a-z0-9 ]`); no `unicode-normalization` crate (saves ~100+ KB Wasm). Golden test: Python folds every code point U+0000–U+2FFF, `cargo test` compares. `\w` edges: `char::is_alphanumeric() \|\| '_'`, golden-tested on every alignment word in the data (Python `\w` and Rust alphanumeric differ on some combining marks; the data decides) |
| **Binary size** | Free limit 3 MB compressed | headings ~0.4 MB raw (compresses well); no new heavy crates: `indexmap` (small; or `serde_json/preserve_order`, which pulls it anyway), `futures` not needed with the Qdrant batch endpoint. Check `worker-build` output size in M0, M2 and M8 |
| **Concurrent outbound calls** | Python runs 6 Qdrant calls in threads | one `search/batch` call; if ever needed, `futures::future::join_all` over `Fetch` works in Workers (single-threaded, I/O concurrent); Free allows 50 subrequests per request (AI 1 + Qdrant 1 + D1 ≤ 3) |
| **Secrets** | Python reads `~/.upcloud.env`, `CLOUDFLARE_API_TOKEN` | `QDRANT_API_KEY` via `wrangler secret put`; `QDRANT_URL`, `QDRANT_COLLECTION`, `CROSS_LANG_WEIGHT` as vars; Workers AI via `[ai] binding = "AI"` (no token in the Worker). Error messages never echo the key or the full Qdrant URL with credentials |
| **Error handling** | Python: explicit JSON errors on known failures, uncaught exceptions → 500 without JSON | `ApiError` everywhere, `Result` propagation, unknown failures → 500 `{"error": "Belső hiba: …"}`; never a partial or substituted result |
| **Float parity** | `round()`, sums, sort ties | `round_py` via exact decimal formatting (`format!("{:.*}", n, x)` rounds the exact binary value half-to-even, like Python 3) then parse; same summation order (ordered maps); stable sorts. The diff compares numbers with tolerance 0 after rounding |
| **Load gap** | ruf/knb verses, uf/ruf/knb alignments missing in D1 | launch without them (decided); `V2_TRANSLATIONS` allowlist; parity against the D1-shaped Python copy; load later in M12 |
| **D1 vs SQLite** | `ORDER BY` absent in Python (`eval_questions`), JSON functions availability | explicit `ORDER BY`; `json_each`/`->>` are supported by D1 (SQLite ≥ 3.45); verified in M1 with `wrangler d1 execute --remote` |

## 6. Parity testing

**Script**: `bible-research/scripts/parity_v2.py` (lives next to `local_api.py`, uses only `requests` and `json`).

```
python3 scripts/parity_v2.py --a http://127.0.0.1:8787 --b http://127.0.0.1:8788 --cases scripts/parity_cases.json [--only words,search]
```

* Manual only (decided): run by hand before each deploy, no CI.
* `--a`: Python (`python3 scripts/local_api.py`) started with `DB_PATH` pointing at a **D1-shaped copy** (`v2db/make_d1_mirror.py` copies the sqlite file and deletes exactly what D1 lacks: verses of ords 8–9, alignments of ords 7–9) and with the same translation allowlist applied, so both sides see the same data. `local_api.py` needs two small dev-only changes for this (`DB_PATH` and `V2_TRANSLATIONS` env vars); they are part of M2, in the research repo. `--b`: Rust (`wrangler dev --remote` or `wrangler dev` with `--port 8788`, D1 remote binding so both read the same data; or the deployed `staging` env).
* `parity_cases.json`: `[{"name", "method", "path", "body"}]` with every input listed in §3 (≈ 150 cases) plus generated sweeps: the 198 eval questions (both routes `lang` from the row), all 66 `/v2/read/{book}`, 50 random chapters per translation, 200 random `/v2/verses/{osis}/words`, 100 random Strong's numbers for `/v2/words`, 30 for occurrences.
* Compare: status code, then parsed JSON with a recursive diff (dict keys as sets, lists in order, numbers by value, `1` == `1.0`). Ignored paths: `debug.embed_time_ms`, `debug.qdrant_time_ms`, `debug.d1_time_ms`, `debug.cpu_time_ms`. Error bodies compared by status and message.
* Output: one line per case (`OK`/`DIFF`), first 20 differing JSON paths per case, exit code ≠ 0 on any diff. Results written to `parity_report.json` for the record.
* **Rust unit tests** (`cargo test`, no network): fold, `parse_reference` (all §3.9 inputs against a Python-dumped fixture `tests/fixtures/references.json`), `resolve_book`, `format_definition` (all lexicon rows), `morph::describe` (all codes), `pericope_for` (every verse id × 3 heading sets), `range_label`, `round_py`, RRF + `build_passages` on recorded Qdrant responses (fixture: Python stores the raw Qdrant results and its passages for 20 queries; Rust replays them with a fake store). These run in CI without D1 or Qdrant.

## 7. Milestones

Each milestone is a separate PR, deployable to `staging` and testable on its own. **v1 (`/suggest`, `/swagger`, `/openapi.yaml`, `SEARCH_DB`) keeps working throughout**: every milestone's test includes the v1 regression check from M0 (`cargo test` + the v1 snapshot diff).

| # | Milestone | Contents | Test (done when) | Effort |
|---|---|---|---|---|
| M0 | Toolchain and dependency upgrade (before any v2 code) | Rust toolchain to current stable, pinned in `rust-toolchain.toml` (locally 1.93.1 today); edition 2021 → 2024 (`cargo fix --edition`); `worker` 0.7.2 → current release, with `wasm-bindgen` at the exact version that release and `worker-build` expect; pin `worker-build` in `wrangler.toml`'s build command (today `cargo install -q worker-build` is unpinned); `serde`, `serde_json`, `regex`, `urlencoding`, `console_error_panic_hook` to current; wrangler to current (locally 4.152.0), `compatibility_date` to the upgrade date; read the `worker` changelog for breaking changes (Router, D1, `Env` APIs used in `src/lib.rs`, `src/db/mod.rs`). **v1 snapshot first**: `scripts/v1_snapshot.py` records the responses of production `/suggest` for every request in `postman_collection.json` plus ~40 extra terms from `lib_spec.rs`, before the upgrade | `cargo test --lib` green (the existing `lib_spec.rs`, `db_spec.rs`, `validation_tests.rs` suites); `worker-build --release` succeeds, Wasm size recorded; `wrangler dev` starts; v1 snapshot diff staging-vs-production = 0; `/swagger` and `/openapi.yaml` served | 1.5–2 d |
| M1 | Data readiness | `build_renderings.py` → `strong_renderings` loaded (~14k writes); `migrations_v2/0001_schema_int.sql`; `make_d1_mirror.py` (D1-shaped sqlite for parity); per-ord row counts on remote D1 confirm the four launch translations + sblgnt/wlc are complete | counts equal the mirror file; `strong_renderings` count = distinct Strong's in rk2011/bsb alignments | 0.5 d + 1 day of write quota |
| M2 | Skeleton | `BIBLE_V2` binding (staging), `src/v2/mod.rs` dispatch before the v1 `Router`, `ApiError`, 404, CORS, strict `V2_TRANSLATIONS` / `lang` validation (`validate.rs`, deviation 6), `ids.rs`, `gen_rust_static.py` → `data/*.rs`, `lists.rs`, the GET cache layer and switches (§10); dev-only in `local_api.py`: `DB_PATH`, `V2_TRANSLATIONS` (same strict rules and messages), `x-v2-cache: off` header | parity on `translations`, `books`, `eval/questions`, 404 and the allowlist error cases; `x-v2-cache` off/miss/hit tests (§10); v1 regression | 2.5 d |
| M3 | Verse helpers + reader | `fold.rs`, `pyfmt.rs`, `headings.rs`, `store.rs`, `verse.rs`, `read.rs` | parity on `/v2/read` cases and sweeps; `pericope_for` golden test; `cpuTime` on `Ps/119` recorded | 2 d |
| M4 | Verse endpoints | `context.rs`, `verse_words.rs` | parity on §3.6/3.7 cases + 200 random verses | 1.5 d |
| M5 | Words | `morph.rs`, `words.rs` (CLEAN_GLOSSES, `format_definition`, `here`, renderings pass-through) | golden tests (morph, definitions); parity on §3.3 cases + 100 random Strong's | 2 d |
| M6 | Occurrences + **CPU gate 1** | `occurrences.rs`; measure G3588/H853/G2532/H3068; Option B if needed | parity on §3.5 cases + 30 random; worst-case `cpuTime` recorded; gate (§11) evaluated | 1.5 d (+1 d Option B) |
| M7 | Search: reference + lexicon routes | `reference.rs`, `search/mod.rs` routing, request parsing, debug block | reference fixture test; parity on §3.9 reference and lexicon inputs | 2 d |
| M8 | Search: vector route + **CPU gate 2** | `embed.rs`, `qdrant.rs` (batch), `rrf.rs`, `passages.rs`; `QDRANT_API_KEY` secret, `QDRANT_URL`/`QDRANT_COLLECTION`/`CROSS_LANG_WEIGHT` (default 0.75) vars on staging; search cache (`SEARCH_CACHE`, `SEARCH_CACHE_TTL`, synthetic key, zeroed timings on hit, all three routes); SQL-side `words` shaping if needed | replay unit tests; search cache tests (§10); parity on §3.9 vector inputs + 198 eval questions × both langs × 4 fusion settings; `cpuTime` p50/p95/p99 over the eval set; gate (§11) evaluated | 3.5 d (+1 d SQL shaping) |
| M9 | Performance benchmark Python vs Rust | `bench_v2.py`, results table, analysis (below) | report committed as `BENCHMARK_v2.md`; "faster" criteria met, or the follow-up actions listed | 1.5 d |
| M10 | Hardening and switch-over | error paths (Qdrant down, AI down, bad JSON, D1 limit reached), production binding and secrets, `VITE_API_BASE` → `api.nyiregyhazimetodista.hu/v2`; **frontend**: remove `cpu_time_ms` from the technical view and make it `number \| null` in `web/src/lib/types.ts` (owner); `local_api.py` stays as the dev server | full parity run against production = 0 diffs; v1 snapshot diff = 0; frontend smoke test on `beta.` | 1.5 d |
| M11 | Qdrant keep-alive cron (design doc, Patch 2) | daily `#[event(scheduled)]` sends a 1-result Qdrant search | cluster stays active; log line | 0.25 d |
| M12 | *Optional, later:* remaining translations | load ruf/knb verses and uf/ruf/knb alignments (~93k + ~51k writes, 2 days of quota), add them to `V2_TRANSLATIONS`, parity on them with the full sqlite | parity on §3.6/3.7/3.8 cases for ruf/uf/knb | 0.5 d + 2 days of write quota |
| F | *Only if a CPU gate fails:* VPS fallback (§11) | workspace split, axum server, SQLite store, deployment | full parity + benchmark on the VPS | 4–6 d |

Total for M0–M11: **≈ 21 working days** (+ up to 2 d if Option B and SQL shaping are both needed), plus about one day of D1 write quota in M1. M3–M6 do not depend on Qdrant and can ship before the search.

### M9: benchmark Python vs Rust

**Baseline (decided)**: Python `local_api.py` on the owner's Mac with local SQLite (the D1-shaped mirror, §6) is the reference. No VPS run unless a CPU gate fails and fallback F starts.

**Script** `bible-research/scripts/bench_v2.py --a <python> --b <rust> --cases parity_cases.json --runs 20 --warmup 3 --out bench_results.json`. It reuses the parity case list, groups cases by endpoint, and runs them sequentially (no load test; the free plans would not allow one).

| Measure | Python | Rust |
|---|---|---|
| Client wall time (p50/p95/p99 per endpoint) | from the same client machine | same client, same network |
| Server time | logged per request by a dev-only timer in `local_api.py` | `Date.now()` difference around the handler (advances across I/O) logged as one JSON line |
| CPU | `time.process_time()` per request (dev-only log) | Workers Logs / `wrangler tail` `cpuTime` per request (verify the field name) |
| D1 rows read / statements | statement count via `con.set_trace_callback` (shows the N+1 removed) | sum of `meta.rows_read` and statement count per request, logged |
| Warm | after `--warmup` requests | after `--warmup` requests |
| Cold | first request after process start (includes Python's first-use loads, e.g. renderings) | first request after a fresh deploy, per endpoint group, 5 repetitions (redeploy between); also with an empty cache (`DATA_VERSION` bumped) |
| Cached | n/a (always `x-v2-cache: off`) | second identical request with `GET_CACHE`/`SEARCH_CACHE` on (`x-v2-cache: hit`); every other row runs with both switches off |

Search is measured on the 198 eval questions (both languages, default fusion) plus the §3.9 lists; GET endpoints on the parity sweeps. Results table in `BENCHMARK_v2.md`: one row per endpoint × {warm, cold, cached} with p50/p95/p99 client wall, p50/p95 server time, p95 CPU, mean rows read.

**What counts as "faster":**

* **Search (`POST /v2/search`, vector route)**: Rust warm client p50 *and* p95 lower than Python's on the eval set. Expected, because the Worker reaches Workers AI inside Cloudflare's network while Python calls the public REST API, and Python runs six HTTP calls to Qdrant against Rust's one.
* **D1-bound GETs**: Python reads an in-process SQLite file (sub-millisecond), D1 is a network round trip, so Rust will usually *not* beat it uncached. For these, "faster" means: cached p95 below Python's warm p95, uncached warm p95 server time ≤ 50 ms, and Rust CPU ≤ Python CPU. This expectation is stated up front so the result is not a surprise.
* **Everywhere**: Rust p95 CPU ≤ 8 ms (20 % headroom on the 10 ms limit), zero 1102 (CPU exceeded) errors during the run.

**If Rust is not faster:** use the debug breakdown (embed / qdrant / d1) to find the slow part, then in order: merge or drop D1 round trips; widen caching (§10); check the Qdrant cluster region against the Cloudflare location serving the owner; try Smart Placement (verify it is available on Workers Free); D1 read replication / Sessions API (verify availability on Free). Re-run M9 after each change. If the CPU criterion fails, §11's gate decides. If only the uncached D1 latency misses the 50 ms target by a few ms and everything else passes, accept and record it.

## 8. Deviations from Python (decided)

All six were approved by the owner on 2026-11-14.

1. **Approved.** Malformed OSIS / invalid JSON body / internal failures → JSON 400/500 instead of Python's crash (500 without body).
2. **Approved.** Qdrant: one batch call, all-or-nothing → a failing level fails the search with 503 instead of being silently dropped.
3. **Approved.** `debug.cpu_time_ms` → `null` (not measurable in a Worker); the frontend stops showing it (M10).
4. **Approved.** `renderings` comes from the precomputed `strong_renderings` table.
5. **Approved.** Strong's numbers with leading zeros (`G0026`) are rejected with 404, as in Python, although the integer id would find them.
6. **Approved, strict.** Translation and language allowlists; no silent fallback anywhere. Python instead serves rk2011 text labelled with whatever id was asked for (`TRANS_ORDS.get(trans, 2)`), treats any `lang` other than `hu` as English, and would serve the half-loaded `ruf`.
   * `V2_TRANSLATIONS` var, launch value `karoli1908,rk2011,kjv,bsb,sblgnt,wlc`.
   * `translation` query parameter on `/v2/words/{strong}/occurrences`, `/v2/verses/{osis}/context`, `/v2/verses/{osis}/words`, `/v2/read/{book}[/{chapter}]`: lower-cased, then it must be in the allowlist. **Absent** → default `rk2011` (a documented default, as today). **Present but empty, unknown or not launched** (`ruf`, `uf`, `knb`, `foo`, `translation=`) → 400 `{"error": "Ismeretlen vagy nem elérhető fordítás: <value>. Elérhető: karoli1908, rk2011, kjv, bsb, sblgnt, wlc"}`.
   * `lang` in `POST /v2/search`: absent → `hu`; must be `hu` or `en`, else 400 `{"error": "Ismeretlen nyelv: <value>. Elérhető: hu, en"}`. Non-string `q`, `lang` or non-numeric / negative / non-finite `fusion` weights → 400 as well.
   * `/v2/translations` lists only allowed ids; `here.translations` in `/v2/words` iterates only allowed ids (today: rk2011, karoli1908, kjv, bsb).
   * Validation runs before any D1, AI or Qdrant call and before the cache lookup, in one function, `v2::validate::{translation, lang, fusion}`.
   * The dev-only `V2_TRANSLATIONS` switch in `local_api.py` (M2) applies the same rules and messages, so parity holds on the error cases too. Parity cases added: each endpoint with `translation=ruf`, `translation=foo`, `translation=`, `translation=RK2011` (allowed after lower-casing), search with `lang: "de"`, `lang: ""`, `lang: 1`, `fusion: {"verse_weight": "x"}`.

## 9. Owner decisions (all decided)

Decided 2026-11-14:

| # | Question | Decision |
|---|---|---|
| 1 | Workers Free or Paid? | **Stay on Workers Free.** Optimise first (Option B, SQL-side shaping, precomputed tables). Only if that is impossible, move v2 to a ~€3/month UpCloud VPS (§11). The CPU gates in M6 and M8 decide. |
| 2 | Launch translations | **karoli1908, rk2011, kjv, bsb** (+ sblgnt, wlc originals). ruf/uf/knb later (M12, optional). |
| 3 | `cpu_time_ms` | **Return `null`**; owner removes it from the frontend UI (M10). |
| 4 | Headings compiled into the Wasm | **Yes.** |
| 5 | `CROSS_LANG_WEIGHT` | **Worker var**, default `0.75`. |
| 6 | Edge caching 24 h | **Yes**, see §10 for cost and limits. |
| 7 | Deviations in §8 | **All five approved.** |
| 8 | Scope | **Every endpoint of `local_api.py` and every existing v1 endpoint must work** (v1 untouched); design-doc-only endpoints out of scope. Benchmark milestone (M9) and upgrade milestone (M0) added. |
| 9 | Where parity runs | **Manually**, before each deploy. |
| 10 | Deviation 6 (allowlists) | **Approved, strict**: every endpoint taking a translation or a language rejects unknown or not-launched values with a clear 400, never falls back. sblgnt and wlc are included at launch. |
| 11 | Cache `POST /v2/search` | **Yes**, behind `SEARCH_CACHE=on\|off` + `SEARCH_CACHE_TTL`, **off by default in local runs** so semantic ranking can be validated without cached answers; `x-v2-cache: hit\|miss\|off` on every v2 response; reference and lexicon routes use the same switch (§10). |
| 12 | M9 baseline | **Python on the owner's Mac (local SQLite)** is the reference. No VPS run unless a CPU gate fails and fallback F is triggered. |

**All questions are decided; none are open.** Implementation starts with M0 once the owner gives the go-ahead.

## 10. Edge caching: cost and limits

How it works in this Worker: GET handlers under `/v2/` check `caches.default` (Cache API) with a key that includes the full URL and a `DATA_VERSION` var; on a miss they run, then `ctx.wait_until(cache.put(...))` a copy with `Cache-Control: public, max-age=86400`. Bumping `DATA_VERSION` after a data load makes old entries unreachable, so no purge is needed. The same header also lets browsers cache for 24 h, which removes repeat requests entirely.

| Point | Status |
|---|---|
| Workers Free never bills: going over a limit makes requests fail (Workers: error after 100,000 requests/day; D1: queries fail after 5 M rows read/day until the daily reset), it does not create a charge | known (plan terms); verify the exact D1 behaviour at the limit |
| The Cache API itself has no separate price | verify on the current Workers pricing page |
| A cache hit served by the Worker from the Cache API **still counts as one Worker request** (the Worker runs to look up the cache) and uses a little CPU (well under 1 ms) | known: Workers run in front of the cache on a route |
| A cache hit **does not query D1**, so it costs **no rows read**; for search it would also cost no Workers AI neurons and no Qdrant call | known (follows from the code path) |
| `Cache-Control` on a Worker's own response does not make Cloudflare's CDN cache it in front of the Worker; Cache Rules apply to fetches to an origin, not to responses a Worker generates. So the Cache API is the mechanism, not Cache Rules | verify (Cache Rules behaviour with Workers routes) |
| The Cache API is per data center, not global, and entries can be evicted before 24 h | known; affects hit rate only |
| The Cache API does nothing on `*.workers.dev` hostnames; it needs a custom domain or route (`api.nyiregyhazimetodista.hu` has one; `staging` on workers.dev would show 0 % hits) | verify |
| Whether `cache.match` / `cache.put` count toward the 50 subrequests per request limit on Free | verify (at most 2 per request either way) |
| Only GET can be stored with `cache.put`; caching POST search needs a synthetic GET key built from the body (below) | known |
| A synthetic cache key URL must be on the Worker's own zone hostname (or whether any URL works) | verify; the plan uses `https://api.nyiregyhazimetodista.hu/__cache/...` to be safe |

### Switches

| Var | Controls | `wrangler dev` / top-level `[vars]` | `env.staging` | `env.production` |
|---|---|---|---|---|
| `GET_CACHE` (`on`\|`off`) | Cache API for the v2 GET endpoints | `off` | `on` | `on` |
| `SEARCH_CACHE` (`on`\|`off`) | Cache API for `POST /v2/search`, all three routes (vector, reference, lexicon) | **`off`** | `off` (validation happens here) | `on` |
| `SEARCH_CACHE_TTL` | seconds, search entries | `86400` | `86400` | `86400` |
| `DATA_VERSION` | part of every cache key; bump after each D1 load or Qdrant re-upload | `dev` | e.g. `2026-11-14` | same |

Any value other than `on` means off (fail closed). `Cache-Control: public, max-age=86400` for browsers is sent only when `GET_CACHE` is on; search responses always get `Cache-Control: no-store`, because the browser must not cache POST answers on its own.

**`x-v2-cache` response header** on every `/v2/` response: `hit` (served from cache), `miss` (computed, then stored), `off` (switch off, or a request that is never cached: errors, 4xx/5xx, `OPTIONS`). On `*.workers.dev`, where the Cache API is expected to be a no-op, it will show `miss` every time. `local_api.py` gets the same header, always `off` (it has no cache), so the frontend and `bench_v2.py` read it the same way from both servers; no cache is added to Python.

**Search cache key**: `https://api.nyiregyhazimetodista.hu/__cache/v2/search/<sha256 hex>` (synthetic GET `Request`), where the hash covers the canonical JSON of everything that changes the answer: trimmed `q`, `lang`, the three fusion weights as validated floats, `CROSS_LANG_WEIGHT`, `QDRANT_COLLECTION`, the embedding model id, `QDRANT_LIMIT` and `DATA_VERSION`. Hashing with the `sha2` crate (small; Web Crypto via `worker` is the alternative if it is simpler from Rust). Only 200 responses are stored; validation (deviation 6) runs before the lookup, so invalid input never reaches the cache.

**What a cached search returns**: the stored body, except that `debug.embed_time_ms`, `debug.qdrant_time_ms` and `debug.d1_time_ms` are set to `0`, because no embedding, Qdrant or D1 work was done for this request. Reporting the original timings would describe work that did not happen. `x-v2-cache: hit` says where the answer came from.

**Tests (M2 for GET, M8 for search)**: with the switch `off`, header `off` and two identical requests both do the work (visible in `wrangler tail`: D1/AI calls); with `on`, the first request is `miss`, the second `hit` with zeroed timings and an otherwise identical body; bumping `DATA_VERSION` gives `miss` again; a 400/503 is never stored. Parity runs use `off` on both sides; M9 measures `on` separately as the "cached" row.

## 11. Fallback: Rust API on a small VPS

Used only if a CPU gate fails (below). v1 stays on the Worker in every case; only v2 moves.

**Decision gate (evaluated in M6 and M8, re-checked in M9):** after Option B, SQL-side JSON shaping and the precomputed tables are in place, if **any** endpoint in the parity/benchmark set has `cpuTime` p99 ≥ 8 ms, or **any** request in the runs ends with error 1102 (CPU exceeded), and the profile shows no further reduction worth more than ~1 ms, then v2 moves to the VPS. Otherwise it stays on Workers Free. The decision and the measurements go into `BENCHMARK_v2.md`.

**To keep the move cheap, the port is structured from M2 on so that the logic does not depend on the `worker` crate:**

```
crates/
  v2-core/     pure, sync: ids, fold, reference parser, morph, headings/books/aliases data, RRF,
               build_passages planning and assembly, response structs (serde)
  v2-worker/   (today's cdylib) D1 store, Workers AI binding, Fetch to Qdrant, Cache API, routing
  v2-server/   (fallback only) axum + tokio, SQLite store, reqwest
```

* The core is synchronous and I/O-free: handlers are "plan → fetch → assemble" (as §3.11 already does), so each target only writes the thin async part that executes the fetches. This avoids sharing async traits between Wasm (futures are not `Send`) and tokio/axum (requires `Send`).
* **Server**: axum on tokio (smaller and simpler than actix for this size), behind Caddy for TLS, or behind Cloudflare with a proxied DNS record.
* **Database**: the same `bible_v2_int_compact.sqlite` file (170 MB) via `rusqlite` (bundled SQLite, read-only, one connection per worker thread, calls in `spawn_blocking`); no load quota, all nine translations available. `sqlx` is the alternative if async is preferred; rusqlite is simpler for a read-only file.
* **Qdrant**: unchanged (same REST calls via `reqwest`).
* **Embeddings**: Workers AI over its REST API with an API token (as `local_api.py` does), since there is no binding outside Workers.
* **Caching**: in-process LRU instead of the Cache API, or Cloudflare's CDN in front (here Cache Rules do apply, because the VPS is an origin).
* **Routing**: `api.nyiregyhazimetodista.hu/v2/*` points to the VPS while the Worker keeps the other paths: either a more specific Workers route for `/v2/*` with no Worker assigned, so the request goes to the origin (verify), or a separate hostname for v2.
* **Running cost and work**: UpCloud's smallest plan (~€3/month; verify current specs: 1 vCPU, 1 GB RAM is enough for a read-only 170 MB SQLite), plus OS updates, a systemd unit, uptime monitoring. Infrastructure in the existing Terraform layout (`infra/`).
* **Tests**: the same parity and benchmark scripts with `--b` pointed at the VPS.
