# API v2

Base URL: `https://api.nyiregyhazimetodista.hu/v2`. JSON, public, no key. Verses use OSIS ids (`John.3.16`), words use
Strong's numbers (`G26`, `H7225`). Error bodies are `{"error": "…"}`; messages are in Hungarian.

| Route | Answers |
|---|---|
| `POST /search` | hybrid search, reference lookup or concordance, chosen from the query |
| `GET /names?q=` | names in a question, and the graph's exact answer when there is one |
| `GET /entities/{id}` | a person, place, group or event |
| `GET /related?osis=` | cross-references, ranked by votes |
| `GET /read/{book}` · `GET /read/{book}/{chapter}` | book overview, chapter |
| `GET /verses/{osis}/context` | a verse in its window or section |
| `GET /verses/{osis}/words` | interlinear: every word with its Greek or Hebrew original |
| `GET /words/{strong}` | word study |
| `GET /words/{strong}/occurrences` | where the word occurs, most similar first |
| `GET /translations` · `GET /books` | lists |
| `POST /mcp` | MCP server for AI clients |

## Search

```bash
curl -s https://api.nyiregyhazimetodista.hu/v2/search -H 'content-type: application/json' -d '{"q":"Jézus hegyi beszéde","lang":"hu"}'
```

| Field | Meaning |
|---|---|
| `q` | the question, a reference (`Jn 3,16-18`) or a Strong's number (`G26`) |
| `lang` | `hu` (searches RK2011) or `en` (searches BSB) |
| `debug` | `true` adds timings, weights and hits per channel |
| `fusion` | optional weights: `verse_weight`, `window_weight`, `pericope_weight`, `keyword_weight`, `phrase_weight` |

| Answer field | Meaning |
|---|---|
| `route`, `route_reason` | `vector`, `reference` or `lexicon`, and why |
| `passages` | what to show: ranked passages with title, verses and the rank in each channel |
| `named_passages` | a known passage the query names, e.g. `sermon-on-mount` |
| `hits` | the ranked verses behind the passages |
| `sermon_recommendations` | up to three sermons, or an empty list when nothing is close enough |

## Graph questions

```bash
curl -s 'https://api.nyiregyhazimetodista.hu/v2/names?q=D%C3%A1vid%20fiai'
```

| Question | `answer.type` | Answer |
|---|---|---|
| Dávid fiai | `relation` | his sons |
| Ruth és Dávid kapcsolata | `pair` | the family path between them |
| Pál és Barnabás | `pair` | verses naming both |
| Mi történt Bételben? | `relation` (`rel: "events"`) | events at the place |

- `names` lists who each name can mean.
- `route` is the router's guess at the kind of question, with its score and margin.
- `answer` is what to show. When the router disagrees with the graph, `answer` is empty, `answer_held_back` is
  true and the result stays available in `graph_answer`.

## Reading and words

```bash
curl -s 'https://api.nyiregyhazimetodista.hu/v2/verses/John.3.16/context?scope=pericope&translation=bsb'
```

```bash
curl -s 'https://api.nyiregyhazimetodista.hu/v2/words/G26?osis=John.3.16'
```

```bash
curl -s 'https://api.nyiregyhazimetodista.hu/v2/words/G26/occurrences?from=John.3.16'
```

```bash
curl -s 'https://api.nyiregyhazimetodista.hu/v2/related?osis=Mark.12.30'
```

`translation` is one of `karoli1908`, `rk2011`, `uf`, `ruf`, `knb`, `efo`, `kjv`, `bsb`, `sblgnt`, `wlc`.

Machine-made data is marked: `is_machine` and `confidence` on word links, `is_machine_hu` on Hungarian glosses,
`uncertain` and `inferred` on family links.

## MCP server

`POST /v2/mcp` speaks Streamable HTTP, stateless, with JSON answers. In Claude: Settings → Connectors → Add custom
connector → `https://api.nyiregyhazimetodista.hu/v2/mcp`.

| Tool | Use |
|---|---|
| `search` | find passages by meaning or words |
| `get_passage` | read a verse, passage or chapter, with the Greek or Hebrew |
| `get_interlinear` | one verse word by word |
| `word_study`, `word_occurrences` | a word and where it occurs |
| `get_cross_references` | related verses |
| `lookup_names`, `get_entity`, `entities_in_passage` | people, places, events |
| `list_translations` | translation ids |

Every answer names its sources.
