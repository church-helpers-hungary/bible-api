# Plan: M18, the MCP server (`/v2/mcp`)

Status: live since 2026-11-21 (§10). Fills in "Step 5 — MCP server"
of `bible-research/docs/plans/PLAN_graph_phase.md`, which listed the tools and nothing else.

## 1. What and why

An AI client (Claude, ChatGPT, an IDE agent) gets the same Bible tools the website has: search,
passages, word study, cross-references, people and places. It calls them as MCP tools instead of
scraping pages. The server is a **thin wrapper over the v2 API**: every tool is one existing v2 route,
its answer cut down to what a model needs, with its sources named.

Nothing new is computed. No new data, no new D1 tables, no new Neo4j queries. The only extra work is
reading a chapter in a second translation (the Greek/Hebrew original, or the translation asked for in
search) through the existing `/v2/read` route.

## 2. Where it runs (decided)

| Question | Decision | Why |
|---|---|---|
| Separate service or inside the Worker? | **Inside the v2 Worker**, `POST /v2/mcp` | Same bindings (D1, AI, Qdrant, Neo4j), same caches, no second deploy. The route `api.nyiregyhazimetodista.hu/v2/*` already covers it; one new route for `/robots.txt` (§8) |
| Transport | **Streamable HTTP, stateless, JSON answers** (no SSE stream, no `Mcp-Session-Id`) | Every tool is one request/response; a Worker has no state between requests anyway |
| Protocol versions | `2025-11-25`, `2025-06-18`, `2025-03-26`; the client's version is echoed when supported, else the newest | Covers current Claude and ChatGPT connectors and the MCP Inspector |
| SDK | **None**: about 300 lines of JSON-RPC in `src/v2/mcp.rs` | The Rust SDK (`rmcp`) targets tokio/axum, not `wasm32` Workers; the stateless subset is small |
| Auth | **None**, public like the API itself (decided 2026-11-21) | The v2 API is public; the MCP adds no data. No rate limiting for now; crawlers declined and DDoS covered by Cloudflare (§8) |
| How tools call the API | In-process: the tool builds the GET/POST request and runs the existing handler (`get` / `post_search`) | Validation, allowlists, the GET cache and the search cache are reused unchanged; cache keys use the public URL, so the website and the MCP share cache entries |

Methods answered: `initialize`, `ping`, `tools/list`, `tools/call`; notifications (`notifications/*`)
get `202` with no body. `GET /v2/mcp` → `405` (no server-initiated stream). JSON-RPC batches (arrays)
→ `-32600`, as 2025-06-18 removed batching. Unknown method → `-32601`; bad params → `-32602`.

## 3. Tools

| Tool | Arguments | v2 route | Notes |
|---|---|---|---|
| `search` | `query`, `lang` (hu\|en, default hu), `limit` (1–10, default 5), `translation`, `original` (default false) | `POST /v2/search` (+ `/v2/read` chapters, §3.1) | Hybrid search. A reference ("Jn 3,16-18") is answered by the reference route; a Strong's number by the lexicon route. Returns passages, curated named passages, sermon recommendations |
| `get_passage` | `reference`, `translation`, `scope` (verse\|window\|pericope), `lang`, `original` (default **true**) | `Book.C.V` → `/v2/verses/{osis}/context` (`verse` → `/words`); `Book.C` → `/v2/read/{book}/{c}`; anything else → `POST /v2/search`, kept only when the route is `reference` | Hungarian and English references both parse through the search's reference route; every verse carries `orig` |
| `get_interlinear` | `osis`, `translation` | `/v2/verses/{osis}/words` | Each word: surface, Strong's, lemma, transliteration, original form, gloss, morphology, entity |
| `word_study` | `strong`, `osis` (optional, for "here") | `/v2/words/{strong}` | Lemma, glosses hu/en, definitions, dictionary articles, renderings, Hebrew↔Greek equivalents, book distribution |
| `word_occurrences` | `strong`, `translation`, `like_osis` | `/v2/words/{strong}/occurrences` (`from=`) | Up to 20 verses, ranked by similarity to `like_osis` when given |
| `get_cross_references` | `osis` (one or a comma list), `limit` (1–20, default 5), `translation`, `original` (default false) | `/v2/related` | OpenBible.info votes |
| `lookup_names` | `query`, `translation` | `/v2/names` | Who/what each name in the question can be, and the graph's exact answer when the question asks for one: relatives, "how is Ruth related to David" (family path), verses naming two people |
| `get_entity` | `id`, `osis`, `verses_from`, `translation` | `/v2/entities/{id}` | Person, place, event, group: family, places, events, descriptions, a page of verses |
| `entities_in_passage` | `osis`, `translation` | `/v2/verses/{osis}/words` | The `entity` ids marked on the verse's words, deduplicated |
| `list_translations` | — | `/v2/translations` | Ids, languages, names (no licences, §5) |

### 3.1 Choosing the language and the original text (decided 2026-11-21)

* **The text language** is chosen with `translation` on every tool that returns verse text: Hungarian
  (`rk2011` default, `karoli1908`, `uf`, `ruf`, `knb`, `efo`), English (`kjv`, `bsb`), Greek (`sblgnt`),
  Hebrew (`wlc`). The search itself only reads Hungarian or English queries (`lang`; the embeddings and
  the keyword index are built on rk2011 and bsb), so `search` with another `translation` re-reads the
  passages' chapters in that translation and swaps the text.
* **The original languages** are added as `orig` on each verse: Greek (`sblgnt`) for the NT, Hebrew
  (`wlc`) for the OT, read with `/v2/read/{book}/{chapter}?translation=sblgnt|wlc` for every chapter the
  answer's verses are in. On by default for `get_passage`; `original: true` on `search` and
  `get_cross_references`; skipped when the translation is already `sblgnt`/`wlc`. `get_interlinear`
  gives the original word by word.
* At most 6 chapter reads per call (`MAX_EXTRA_CHAPTERS`); verses beyond that keep only the first text.
  A failed read leaves its verses as they were (no error: the main answer is still right).
* The reads are ordinary cached GETs (`GET_CACHE`), the same URLs as the website's reader.

Changes against the graph plan's list:

* `find_connection` is **not a separate tool**: `/v2/names` already answers pair questions with the family
  path (`graph_answer.path`), so `lookup_names` covers it. A separate tool would have to fake a
  Hungarian question for the router.
* `get_topic` is **left out**: topics (Nave's, OpenBible) are not built. Added in M18b once they are.
* Added `get_interlinear`, `word_occurrences`, `list_translations`: each is one existing route and
  answers questions the others cannot.

Every tool has `annotations: {readOnlyHint: true, openWorldHint: false}` and a description written for
the model (when to use it, id formats, an example).

## 4. Output shaping

The website's JSON is too big for a model (a search answer is 64–88 KB, `/v2/read/John/3` 40 KB). Each
tool keeps what answers a question and drops what only the UI uses:

* Dropped everywhere: `text_plain`, per-word arrays on passage verses (`words`), `debug`, `rrf_breakdown`,
  `ranks`, cosine scores, `gap_before`, empty arrays and nulls.
* `search`: passages (rank, ref, title, translation, anchor, hit verses marked `*`, text), at most `limit`;
  `named_passages` (name, ranges); sermons (title, author, date, url, snippet). Raw `hits` dropped (the
  passages contain them).
* Long texts (dictionary articles, definitions) cut at 700 characters with `…` (entity summaries 1,400).
* `word_study`: renderings cut to the top 8 per translation.
* `get_entity`: verse list cut to 10 with `verse_count` kept and `next_verses_from` for paging.
* Target: every answer under ~12 KB; measured in the tests against the live samples.

The text content is compact JSON (`content: [{type: "text", text}]`). No `structuredContent` / output
schemas in M18a: they would double the tokens for clients that show both.

## 5. Sources

Every tool answer carries `sources`: the translation(s) by name, plus the data source of the route.
**Bible translations are named without their licence** (owner, 2026-11-21); `list_translations` drops
the `license` field too. The data sources below keep theirs (attribution is a CC BY condition).

| Route | Source line |
|---|---|
| verse text | `<translation name> (<id>)`, e.g. `Revideált Károli (2011) (rk2011)` |
| `orig` | `SBL Greek New Testament / TAGNT (sblgnt)` or `Westminster Leningrad Codex / TAHOT (wlc)` |
| words / interlinear | STEPBible TAGNT/TAHOT (CC BY 4.0), alignment: own (bible-research) |
| word study | + Easton (PD), Hitchcock (PD), BDB/Thayer as given in each description's `note` |
| cross-references | OpenBible.info cross references (CC BY 4.0) |
| names, entities | STEPBible TIPNR (CC BY 4.0), Theographic Bible Metadata (CC BY-SA 4.0) |
| sermons | the sermon's own URL |

## 6. Errors

* Protocol errors (bad JSON, unknown method, unknown tool, wrong argument types) → JSON-RPC `error`.
* API errors (404 unknown verse, 400 bad translation, 503 graph down) → a tool result with
  `isError: true` and the API's message, so the model can correct itself. HTTP status is always 200.
* Messages stay as the API writes them (Hungarian); the tool descriptions say so.

## 7. Tests and checks (done when)

1. `cargo test --lib`: protocol (initialize version negotiation, notification → no answer, batch
   rejected, unknown method/tool, argument validation), `plan()` for every tool (route and query
   built), shaping on the live samples in `tests/fixtures/mcp/` (sizes under target, no `text_plain`,
   sources present). v1 and all v2 tests still green.
2. `worker-build --release` succeeds; Wasm size recorded.
3. `scripts/mcp_smoke.py --base <url>`: initialize → tools/list → one call per tool, prints sizes and
   errors. Run against `wrangler dev` and, after deploy, production.
4. MCP Inspector (`npx @modelcontextprotocol/inspector`) connects over Streamable HTTP.
5. claude.ai → Settings → Connectors → Add custom connector → `https://api.nyiregyhazimetodista.hu/v2/mcp`;
   ask "Ki volt Ruth, és hogyan rokona Dávidnak?" and "Mit jelent az agapé?".
6. CPU: shaping is a JSON walk over ≤ 90 KB; `wrangler tail` `cpuTime` on `search` and `get_entity`
   stays under the 10 ms limit (same gate as M8).

## 8. Owner decisions (decided 2026-11-21)

1. **Translations**: no licence shown for Bible translations; the user picks the language with
   `translation`; the Greek/Hebrew originals are provided (§3.1). Default stays `rk2011`, as on the site.
2. **Public**, like v2, with crawlers declined (`X-Robots-Tag`, `/robots.txt`).
3. **No rate limiting** for now.

(Edge-security details are kept out of the public repository.)

## 9. Milestones

| # | Contents | Effort |
|---|---|---|
| M18a | `src/v2/mcp.rs`, dispatch in `src/v2/mod.rs`, CORS headers, tests, fixtures, smoke script, this plan; `orig` / `translation` follow-up reads, robots.txt, `X-Robots-Tag`, robots route, WAF rule | 1.5 d |
| M18b | `get_topic` when topics exist; `structuredContent` + output schemas if a client needs them | 0.5 d |
| M18c | Deploy v2 + the robots route, connector test in claude.ai | 0.25 d |

## 10. Results (M18a, 2026-11-21)

* `cargo test --lib`: 123 passed (7 new in `v2::mcp`); clippy has no warnings in `src/v2`.
* `wrangler dev` (local D1 mirror, remote AI / Qdrant / Neo4j via `.dev.vars`) +
  `scripts/mcp_smoke.py --base http://127.0.0.1:8795`: initialize (2025-06-18 echoed), the notification
  answered 202, `tools/list` = 10 tools, 13 tool calls ok, 2 expected errors ok (unknown verse,
  `translation=foo`). `GET /v2/mcp` → 405; the preflight allows the `Mcp-*` headers.
* Answer sizes: search 5.2 KB (was 64–88 KB), word_study 7.0 KB (39 KB), get_entity 8.6 KB (20 KB),
  interlinear 3.0 KB, chapter (Ps 23) 0.9 KB; all under the 12 KB target.
* Change made during the test: the context route answers 200 with no verses for a verse that does not
  exist (`John.99.1`); `get_passage` turns that into a tool error.
* Not done yet: MCP Inspector (§7.4), `cpuTime` on staging (§7.6), the claude.ai connector (§7.5);
  all need a deploy (M18c).

### Second round (2026-11-21, owner decisions §8)

* No translation licences in any answer; `list_translations` without `license`.
* `orig` (Greek NT / Hebrew OT) on every verse of `get_passage` by default and on `search` /
  `get_cross_references` with `original: true`; `translation` on `search` swaps the passage text.
* `cargo test --lib`: 126 passed (11 in `v2::mcp`). Smoke run on `wrangler dev`: 14 calls + 2 expected
  errors ok; John 3:16 has `orig` "οὕτως γὰρ…", Ps 23 Hebrew; search with `translation: karoli1908,
  original: true` answers Károli 1908 text with the Greek (7.6 KB, 646 ms). `/robots.txt` and
  `X-Robots-Tag` served.

### Go-live (2026-11-21)

* Deployed to production. Smoke run `scripts/mcp_smoke.py`: 14 calls + 2 expected errors ok; the v1 snapshot
  (252 requests) did not change.
