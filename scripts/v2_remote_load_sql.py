#!/usr/bin/env python3
"""SQL files for the remote bible_v2 data load (docs/DEPLOYMENT.md, step 1). Writes files only;
running them against the remote D1 is the owner's step (`wrangler d1 execute bible_v2 --remote --file`).

    python3 scripts/v2_remote_load_sql.py [--db <bible-research>/pipeline/v2db/out/bible_v2_d1_mirror.sqlite] [--out remote_load]

Source: the D1-shaped mirror (make_d1_mirror.py + build_renderings.py + build_option_b.py), the data
the parity runs used. Every statement is idempotent (INSERT OR REPLACE / UPDATE ... WHERE id), so a
file can be re-run after a failure (re-runs count as writes again). Files hold <= --chunk statements:

    day1_01_verse_terms_norm_NN.sql        31,056 UPDATE             (column from migration 0003)
    day1_02_strong_index_verse_ids_NN.sql  13,910 UPDATE             (column from migration 0003)
    day2_03_strong_renderings_NN.sql       13,806 INSERT OR REPLACE  (table from migration 0002)
Day 1 completes Option B (occurrences needs both columns); day 2 the renderings.
    checks.sql                         read-only count / checksum queries (expected values in the runbook)
"""
from __future__ import annotations

import argparse
import os
import sqlite3
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
def research_out() -> Path:
    """v2db/out in bible-research: pipeline/v2db since 2026-12-26, v2db in older checkouts."""
    root = Path(os.environ.get("BIBLE_RESEARCH", Path(__file__).resolve().parents[2] / "bible-research"))
    new = root / "pipeline" / "v2db" / "out"
    return new if new.is_dir() and any(new.glob("*.sqlite")) else root / "v2db" / "out"


MIRROR = research_out() / "bible_v2_d1_mirror.sqlite"

CHECKS = """\
SELECT 'verses' AS t, id / 100000000 AS ord, count(*) AS n, sum(length(text)) AS chars FROM verses GROUP BY 2;
SELECT 'verse_alignments' AS t, id / 100000000 AS ord, count(*) AS n, sum(length(words)) AS chars FROM verse_alignments GROUP BY 2;
SELECT 'translations' AS t, count(*) AS n, sum(length(id) + length(name)) AS chars FROM translations;
SELECT 'books' AS t, count(*) AS n, sum(length(osis) + length(name_hu) + length(name_en)) AS chars FROM books;
SELECT 'headings' AS t, count(*) AS n, sum(length(title)) AS chars FROM headings;
SELECT 'verse_map' AS t, count(*) AS n FROM verse_map;
SELECT 'eval_questions' AS t, count(*) AS n, sum(length(question)) AS chars FROM eval_questions;
SELECT 'verse_tokens' AS t, count(*) AS n, sum(length(tokens)) AS chars FROM verse_tokens;
SELECT 'strong_index' AS t, count(*) AS n, sum(length(hits)) AS chars FROM strong_index;
SELECT 'lexicon' AS t, count(*) AS n, sum(length(def_en)) + sum(length(gloss_hu)) AS chars FROM lexicon;
SELECT 'verse_terms' AS t, count(*) AS n, sum(length(terms)) AS chars FROM verse_terms;
"""

CHECKS_AFTER = """\
SELECT 'strong_renderings' AS t, count(*) AS n, sum(length(rk2011)) + sum(length(bsb)) AS chars FROM strong_renderings;
SELECT 'verse_terms.norm missing' AS t, count(*) AS n FROM verse_terms WHERE norm IS NULL;
SELECT 'strong_index.verse_ids missing' AS t, count(*) AS n FROM strong_index WHERE verse_ids IS NULL;
"""


def q(v) -> str:
    if v is None:
        return "NULL"
    if isinstance(v, (int, float)):
        return repr(v)
    return "'" + str(v).replace("'", "''") + "'"


def write_chunks(out: Path, stem: str, stmts: list[str], chunk: int) -> list[Path]:
    files = []
    for i in range(0, len(stmts), chunk):
        p = out / f"{stem}_{i // chunk + 1:02d}.sql"
        p.write_text("\n".join(stmts[i:i + chunk]) + "\n")
        files.append(p)
    return files


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--db", default=str(MIRROR))
    ap.add_argument("--out", default=str(ROOT / "remote_load"))
    ap.add_argument("--chunk", type=int, default=5000)
    ap.add_argument("--set", default="launch", choices=["launch", "m13", "m14", "m15", "m16", "m17"],
                    help="launch: Option B + strong_renderings (loaded 2026-11-14/17); m13 / m14: those tables only")
    args = ap.parse_args()
    con = sqlite3.connect(f"file:{args.db}?mode=ro", uri=True)
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("*.sql"):
        old.unlink()
    if args.set == "m13":
        return m13(con, out, args.chunk)
    if args.set == "m14":
        return m14(con, out, args.chunk)
    if args.set == "m15":
        return m15(con, out, args.chunk)
    if args.set == "m16":
        return m16(out)
    if args.set == "m17":
        return m17(con, out, args.chunk)

    rend = [f"INSERT OR REPLACE INTO strong_renderings (id, rk2011, bsb) VALUES ({i}, {q(a)}, {q(b)});"
            for i, a, b in con.execute("SELECT id, rk2011, bsb FROM strong_renderings ORDER BY id")]
    norm = [f"UPDATE verse_terms SET norm = {q(n)} WHERE id = {i};"
            for i, n in con.execute("SELECT id, norm FROM verse_terms ORDER BY id")]
    vids = [f"UPDATE strong_index SET verse_ids = {q(v)} WHERE id = {i};"
            for i, v in con.execute("SELECT id, verse_ids FROM strong_index ORDER BY id")]
    if any("NULL WHERE" in s for s in norm):
        raise SystemExit("verse_terms.norm has NULLs in the mirror: run build_option_b.py first")

    made = []
    made += write_chunks(out, "day1_01_verse_terms_norm", norm, args.chunk)
    made += write_chunks(out, "day1_02_strong_index_verse_ids", vids, args.chunk)
    made += write_chunks(out, "day2_03_strong_renderings", rend, args.chunk)
    (out / "checks.sql").write_text(CHECKS)
    (out / "checks_after.sql").write_text(CHECKS_AFTER)
    print(f"day 1: {len(norm) + len(vids):,} statements ({len(norm):,} norm + {len(vids):,} verse_ids); "
          f"day 2: {len(rend):,} statements (renderings)")
    for p in made:
        print(f"  {p.name}  {sum(1 for _ in p.open()):,} statements")
    print(f"  checks.sql, checks_after.sql (read-only) -> {out}")
    return 0


M13_CHECKS = """\
SELECT 'verse_names' AS t, count(*) AS n, sum(length(names)) AS chars FROM verse_names;
SELECT 'word_hu' AS t, count(*) AS n, sum(length(coalesce(gloss_mt, '')) + length(coalesce(definition_hu, '')) + length(coalesce(descriptions, ''))) AS chars FROM word_hu;
"""


def m13(con, out: Path, chunk: int) -> int:
    """M13 tables (migration 0004+): INSERT OR REPLACE, idempotent, day files under the write limit."""
    names = [f"INSERT OR REPLACE INTO verse_names (id, names) VALUES ({i}, {q(n)});"
             for i, n in con.execute("SELECT id, names FROM verse_names ORDER BY id")]
    hu = [f"INSERT OR REPLACE INTO word_hu (id, gloss_mt, definition_hu, descriptions) VALUES ({i}, {q(g)}, {q(d)}, {q(x)});"
          for i, g, d, x in con.execute("SELECT id, gloss_mt, definition_hu, descriptions FROM word_hu ORDER BY id")]
    big = max((len(x.encode()) for x in hu), default=0)
    if big > 100_000:
        raise SystemExit(f"a word_hu statement is {big:,} bytes: over the D1 statement limit (100 KB)")
    made = write_chunks(out, "m13_day1_01_verse_names", names, chunk)
    made += write_chunks(out, "m13_day1_02_word_hu", hu, 2000)    # long texts: smaller files
    (out / "checks_m13.sql").write_text(M13_CHECKS)
    print(f"m13 day 1: {len(names) + len(hu):,} statements (verse_names {len(names):,} + word_hu {len(hu):,}); "
          f"largest statement {big:,} bytes")
    for p in made:
        print(f"  {p.name}  {sum(1 for _ in p.open()):,} statements")
    print(f"  checks_m13.sql (read-only) -> {out}")
    return 0


M14_CHECKS = """\
SELECT 'entity_desc' AS t, count(*) AS n, sum(length(chunk)) AS chars FROM entity_desc;
SELECT 'hu_en' AS t, count(*) AS n, sum(length(en) + length(hu)) AS chars FROM hu_en;
SELECT 'name_forms' AS t, count(*) AS n, sum(length(form) + length(names)) AS chars FROM name_forms;
"""


def m14(con, out: Path, chunk: int) -> int:
    """M14 tables (migration 0006, bible-research/pipeline/v2db/build_graph_d1.py): INSERT OR REPLACE, idempotent."""
    forms = [f"INSERT OR REPLACE INTO name_forms (ord, form, names, other) VALUES ({o}, {q(f)}, {q(n)}, {x});"
             for o, f, n, x in con.execute("SELECT ord, form, names, other FROM name_forms ORDER BY ord, form")]
    hu = [f"INSERT OR REPLACE INTO hu_en (en, hu) VALUES ({q(e)}, {q(h)});"
          for e, h in con.execute("SELECT en, hu FROM hu_en ORDER BY en")]
    desc = [f"INSERT OR REPLACE INTO entity_desc (id, part, chunk) VALUES ({q(i)}, {p}, {q(c)});"
            for i, p, c in con.execute("SELECT id, part, chunk FROM entity_desc ORDER BY id, part")]
    big = max((len(x.encode()) for x in desc + hu), default=0)
    if big > 100_000:
        raise SystemExit(f"a statement is {big:,} bytes: over the D1 statement limit (100 KB)")
    made = write_chunks(out, "m14_day1_01_name_forms", forms, chunk)
    made += write_chunks(out, "m14_day1_02_hu_en", hu, chunk)
    made += write_chunks(out, "m14_day1_03_entity_desc", desc, 500)    # long texts: smaller files
    (out / "checks_m14.sql").write_text(M14_CHECKS)
    print(f"m14 day 1: {len(forms) + len(hu) + len(desc):,} statements (name_forms {len(forms):,} + hu_en {len(hu):,} "
          f"+ entity_desc {len(desc):,}); largest statement {big:,} bytes")
    for p in made:
        print(f"  {p.name}  {sum(1 for _ in p.open()):,} statements")
    print(f"  checks_m14.sql (read-only) -> {out}")
    return 0


def m15(con, out: Path, chunk: int) -> int:
    """word_links (migration 0007, bible-research/pipeline/v2db/build_word_links.py): INSERT OR REPLACE, idempotent."""
    links = [f"INSERT OR REPLACE INTO word_links (id, links) VALUES ({i}, {q(x)});"
             for i, x in con.execute("SELECT id, links FROM word_links ORDER BY id")]
    made = write_chunks(out, "m15_01_word_links", links, chunk)
    (out / "checks_m15.sql").write_text("SELECT 'word_links' AS t, count(*) AS n, sum(length(links)) AS chars FROM word_links;\n")
    print(f"m15: {len(links):,} statements (word_links)")
    for p in made:
        print(f"  {p.name}  {sum(1 for _ in p.open()):,} statements")
    return 0


def m17(con, out: Path, chunk: int) -> int:
    """hu_forms (migration 0009, bible-research/pipeline/v2db/build_hu_forms.py): 500 rows a statement,
    INSERT OR REPLACE, idempotent."""
    rows = con.execute("SELECT form, word, sure FROM hu_forms ORDER BY form").fetchall()
    stmts = ["INSERT OR REPLACE INTO hu_forms (form, word, sure) VALUES "
             + ", ".join(f"({q(f)}, {q(w)}, {s})" for f, w, s in rows[k:k + 500]) + ";"
             for k in range(0, len(rows), 500)]
    made = write_chunks(out, "m17_01_hu_forms", stmts, chunk)
    (out / "checks_m17.sql").write_text("SELECT 'hu_forms' AS t, count(*) AS n, sum(sure) AS sure FROM hu_forms;\n")
    print(f"m17: {len(stmts):,} statements ({len(rows):,} hu_forms rows)")
    for p in made:
        print(f"  {p.name}  {sum(1 for _ in p.open()):,} statements")
    return 0


def m16(out: Path) -> int:
    """verse_fts (migration 0008): filled from `verses` already in D1, 2,000 verses a statement.
    Not idempotent (FTS5 contentless rows cannot be replaced): run on an empty table only."""
    stmts = []
    for o in (2, 4):  # rk2011, bsb
        for lo in range(o * 10**8 + 1_000_000, o * 10**8 + 67_000_000, 1_000_000):  # one book (ord x 10^6) a statement
            stmts.append(f"INSERT INTO verse_fts (rowid, text) SELECT id, text FROM verses "
                         f"WHERE id BETWEEN {lo} AND {lo + 999_999};")
    made = write_chunks(out, "m16_01_verse_fts", stmts, 1000)
    (out / "checks_m16.sql").write_text("SELECT 'verse_fts' AS t, count(*) AS n FROM verse_fts;\n")
    print(f"m16: {len(stmts):,} statements (verse_fts, one book each); run once, on an empty table")
    for p in made:
        print(f"  {p.name}  {sum(1 for _ in p.open()):,} statements")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
