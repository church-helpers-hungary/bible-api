# Text that is not in this repository

The code is MIT. The Bible texts are not ours to license, so the repository contains no copyrighted
translation text. These files are git-ignored and exist only on the maintainer's machine:

| File | Content | Without it |
|---|---|---|
| `src/v2/data/headings_licensed.rs` | Section headings of RK2011, RÚF and EFO | `build.rs` leaves the sets out; every translation uses the public-domain BSB sections |
| `tests/fixtures/v2/title_replay.json` | Recorded title search over those headings | the `title_replay` test prints "skipped" |
| `scripts/parity_cases.json` | Requests sampled from the database | rebuild with `scripts/make_parity_cases.py` |
| `tests/fixtures/v1_snapshot_*.json` | v1 answers with verse text | record again with `scripts/v1_snapshot.py` |

The MCP fixtures in `tests/fixtures/mcp/` were recorded from the real API and then rewritten: verses labelled
`rk2011` carry the public-domain **Károli 1908** wording, headings read "Szakaszcím" and sermon snippets are
filler. They test structure, not text.

`tests/fixtures/v2/rrf_replay.json` has its recorded headings replaced by numbered placeholders for the same reason.

**Production bundles need the headings.** `infra/build.sh` sets `REQUIRE_LICENSED_HEADINGS=1`, so the build stops
when the file is missing instead of quietly shipping English headings.
Generate it with `pipeline/v2db/gen_rust_static.py` in
[bible-research](https://github.com/church-helpers-hungary/bible-research).

| Translation | Rights |
|---|---|
| Károli 1908, KJV | public domain |
| BSB | public domain (CC0) |
| SBLGNT / TAGNT, WLC / TAHOT | CC BY 4.0 (STEPBible tagging) |
| RK2011 | © Veritas Kiadó |
| ÚF, RÚF | © Magyar Bibliatársulat |
| KNB | © Szent Jeromos Katolikus Bibliatársulat |
| EFO | © Bible League International |

If you run your own instance, you need your own permission for the copyrighted translations. Limit it to the free
ones with `V2_TRANSLATIONS = "karoli1908,kjv,bsb,sblgnt,wlc"`.
