#!/usr/bin/env python3
"""Write scripts/parity_cases.json for parity_v2.py (plan docs/design/v2-port.md §6).

Explicit inputs from the plan's §3 lists plus seeded random sweeps drawn from the D1-shaped mirror,
so the case list is reproducible:

    python3 scripts/make_parity_cases.py [--db <bible-research>/pipeline/v2db/out/bible_v2_d1_mirror.sqlite] [--seed 2026]

Each case: {"name", "group", "method", "path", "body"?, "deviation"?}. `deviation` names an agreed
deviation (§8) under which Python and Rust are expected to differ; parity_v2.py reports those as DEV.
"""
from __future__ import annotations

import argparse
import json
import os
import random
import sqlite3
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent          # this repo (bible-api)
def research_out() -> Path:
    """v2db/out in bible-research: pipeline/v2db since 2026-12-26, v2db in older checkouts."""
    root = Path(os.environ.get("BIBLE_RESEARCH", Path(__file__).resolve().parents[2] / "bible-research"))
    new = root / "pipeline" / "v2db" / "out"
    return new if new.is_dir() and any(new.glob("*.sqlite")) else root / "v2db" / "out"

LAUNCH = ["karoli1908", "rk2011", "kjv", "bsb", "sblgnt", "wlc", "uf", "ruf", "knb", "efo"]   # V2_TRANSLATIONS since M12
ORDS = {"karoli1908": 1, "rk2011": 2, "kjv": 3, "bsb": 4, "sblgnt": 5, "wlc": 6, "uf": 7, "ruf": 8, "knb": 9, "efo": 10}
BAD_TRANS = ["foo", "efoo", "", "xyz1", "RK2011", "Sblgnt", "RUF"]   # the last three are valid after lower-casing


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--db", default=str(research_out() / "bible_v2_d1_mirror.sqlite"))
    ap.add_argument("--seed", type=int, default=2026)
    ap.add_argument("--out", default=str(ROOT / "scripts" / "parity_cases.json"))
    args = ap.parse_args()
    rnd = random.Random(args.seed)
    con = sqlite3.connect(f"file:{args.db}?mode=ro", uri=True)
    books = {o: osis for osis, o in con.execute("SELECT osis, ord FROM books")}

    cases: list[dict] = []

    def get(group, path, name=None, deviation=None):
        c = {"name": name or path, "group": group, "method": "GET", "path": path}
        if deviation:
            c["deviation"] = deviation
        cases.append(c)

    def osis_of(row_id):
        rem = row_id % 100_000_000
        return f"{books[rem // 1_000_000]}.{rem % 1_000_000 // 1_000}.{rem % 1_000}"

    # ---- lists, 404s (M2)
    for p in ["/v2/translations", "/v2/books", "/v2/eval/questions", "/v2/nope", "/v2/translations/",
              "/v2/books?x=1", "/v2/read", "/v2/words/", "/v2/verses/John.3.16"]:
        get("lists", p)
    cases.append({"name": "POST /v2/nope", "group": "lists", "method": "POST", "path": "/v2/nope", "body": {}})

    # ---- allowlist errors on every endpoint that takes a translation (M2; checked again per milestone)
    for t in BAD_TRANS:
        for p in ["/v2/read/John/3", "/v2/read/John", "/v2/verses/John.3.16/context",
                  "/v2/verses/John.3.16/words", "/v2/words/G26/occurrences?from=John.3.16"]:
            sep = "&" if "?" in p else "?"
            get("allowlist", f"{p}{sep}translation={t}")
    for p in ["/v2/read/John/3?translation", "/v2/read/Xyz?translation=foo", "/v2/read/John/3?translation=foo&translation=bsb",
              "/v2/read/John/3?translation=bsb&translation=foo"]:
        get("allowlist", p)

    # ---- reader (M3)
    for p in ["John", "Ps", "Obad", "john", "Xyz", "John/3", "Ps/119", "Ps/151", "Gen/1?translation=bsb",
              "Matt/5?translation=karoli1908", "Rom/1?translation=uf", "Mal/4?translation=rk2011",
              "John/1?translation=sblgnt", "Gen/1?translation=wlc", "John/0", "John/007", "Gen/1001",
              "Mal/4?translation=kjv", "Ps/23?translation=wlc", "Acts/8?translation=rk2011", "Rev/22?translation=kjv"]:
        get("read", f"/v2/read/{p}")
    get("read", "/v2/read/John/99999999999999999999", deviation="1: Python OverflowError (no response) -> 404 JSON")
    for o in sorted(books):
        get("read", f"/v2/read/{books[o]}")
    for t in LAUNCH:
        base = ORDS[t] * 100_000_000
        chapters = [r[0] for r in con.execute(
            "SELECT DISTINCT id / 1000 FROM verses WHERE id BETWEEN ? AND ?", (base, base + 99_999_999))]
        for c in rnd.sample(chapters, min(50, len(chapters))):
            rem = c * 1000 % 100_000_000
            get("read", f"/v2/read/{books[rem // 1_000_000]}/{rem % 1_000_000 // 1_000}?translation={t}")

    # ---- context (M4)
    cross = sorted(s for s, e in con.execute(
        "SELECT osis_start, osis_end FROM headings WHERE translation_id = 'rk2011' AND osis_end IS NOT NULL")
        if s.split(".")[:2] != e.split(".")[:2])[:3]
    ctx_osis = ["John.3.16", "Gen.1.1", "Ps.119.176", "Matt.5.3", "Rom.16.27", "Mark.16.9", "Acts.8.37"] + cross
    for o in ctx_osis:
        for scope in ["window", "pericope"]:
            for t in ["rk2011", "bsb", "karoli1908", "kjv", "sblgnt"]:
                get("context", f"/v2/verses/{o}/context?scope={scope}&translation={t}")
    for p in ["John.3.16/context", "John.3.16/context?scope=PERICOPE", "John.3.16/context?scope=other",
              "John.3.16/context?scope=", "Gen.1.1/context?translation=wlc", "Acts.8.37/context?translation=rk2011",
              "Nope.1.1/context", "John.3.16.1/context", "John.3.999/context", "John.03.016/context",
              "John.03.016/context?scope=pericope", "John.3.1/context?scope=pericope&translation=kjv"]:
        get("context", f"/v2/verses/{p}")
    for p in ["John.3/context", "John/context", "John.x.1/context", "John..1/context"]:
        get("context", f"/v2/verses/{p}", deviation="1: malformed OSIS -> 400 (Python crashes)")

    # ---- verse words (M4)
    for p in ["John.3.16/words", "John.3.16/words?translation=bsb", "John.3.16/words?translation=kjv",
              "John.3.16/words?translation=karoli1908", "Gen.1.1/words", "Gen.1.1/words?translation=wlc",
              "Gen.1.1/words?translation=kjv", "John.1.1/words?translation=sblgnt", "Ps.23.1/words",
              "Matt.1.1/words", "John.11.35/words", "Nope.1.1/words", "John.3.999/words"]:
        get("vwords", f"/v2/verses/{p}")
    get("vwords", "/v2/verses/Ruth.1.16/words?translation=ruf")
    get("vwords", "/v2/verses/Ruth.1.16/words?translation=efo")
    for p in ["John/words", "John.3/words", "Nope.3.16/words", "John.3.16.9/words", "John.03.016/words"]:
        get("vwords", f"/v2/verses/{p}")              # Python defaults (book ord 40, ch/v 1): kept
    for p in ["John.x.1/words", "John..1/words"]:
        get("vwords", f"/v2/verses/{p}", deviation="1: non-numeric chapter/verse -> 400 (Python crashes)")
    vids = [r[0] for r in con.execute("SELECT id FROM verses WHERE id BETWEEN 200000000 AND 299999999")]
    for vid in rnd.sample(vids, 200):
        t = rnd.choice(LAUNCH[:4])
        get("vwords", f"/v2/verses/{osis_of(vid)}/words?translation={t}")

    # ---- words (M5)
    for p in ["G26", "g26", "G3588", "G2316", "H3068", "H853", "H7965", "G1", "G99999", "XYZ", "G0026",
              "G26?osis=John.13.34&pos=12", "G26?osis=John.13.34", "G26?osis=John.13.34&pos=abc",
              "H430?osis=Gen.1.1&pos=3", "G2316?osis=John.1.1", "G26?osis=Gen.1.1", "G26?osis=Nope.1.1",
              "G26?osis=", "G26?osis=John.13", "G25?osis=John.3.16&pos=-1"]:
        get("words", f"/v2/words/{p}")
    strongs = [r[0] for r in con.execute("SELECT strong FROM lexicon ORDER BY id")]
    for s in rnd.sample(strongs, 100):
        get("words", f"/v2/words/{s}")
    hits = con.execute("SELECT strong, hits FROM strong_index WHERE hits IS NOT NULL ORDER BY id").fetchall()
    for s, h in rnd.sample(hits, 30):
        o, _, pos = rnd.choice(json.loads(h)).partition(":")
        get("words", f"/v2/words/{s}?osis={o}&pos={pos}")

    # ---- occurrences (M6)
    for p in ["G26?from=John.13.34", "G26?from=1John.4.8", "G26", "G25?from=John.3.16&translation=bsb",
              "H2617?from=Ps.136.1", "H7965?from=Num.6.26", "G3588?from=John.1.1", "H853?from=Gen.1.1",
              "G2532?from=John.1.1", "H3068?from=Ps.23.1", "G26?from=Bad.1.1", "G26?from=John.3", "G99999",
              "g26?from=John.3.16", "G26?from=John.3.16&sort=other"]:
        get("occ", f"/v2/words/{p.split('?')[0]}/occurrences" + ("?" + p.split("?")[1] if "?" in p else ""))
    get("occ", "/v2/words/G26/occurrences?from=John.x.1", deviation="1: non-numeric from verse -> 400 (Python crashes)")
    for p in ["G26/occurrences?from=John.03.016", "G26/occurrences?from=", "G0026/occurrences", "G26/occurrences?from=John.3.16.1"]:
        get("occ", f"/v2/words/{p}")
    for s, h in rnd.sample(hits, 30):
        o = rnd.choice(json.loads(h)).partition(":")[0]
        get("occ", f"/v2/words/{s}/occurrences?from={o}&translation={rnd.choice(LAUNCH[:4])}")

    # ---- graph (M14, Neo4j): /v2/related
    for q in ["osis=Mark.12.30,Mark.12.31&exclude=Mark.12.29&translation=rk2011&limit=5", "osis=John.3.16",
              "osis=John.3.16&limit=20&translation=kjv", "osis=John.3.16&limit=0", "osis=John.3.16&limit=99",
              "osis=John.3.16&limit=x", "osis=Gen.1.1&exclude=John.1.1,Heb.11.3,Ps.33.6&translation=bsb",
              "osis=Ps.23.1,Ps.23.2&translation=karoli1908", "osis=Matt.5.3&translation=sblgnt",
              "osis=Gen.1.1&translation=wlc", "osis=Rom.8.28&translation=efo&limit=10", "osis=Rev.22.21",
              "osis=1John.4.8,1John.4.16&translation=ruf", "osis=Isa.53.5&translation=knb", "osis=xx", "",
              "osis=John.3", "osis=John.3.16&translation=foo", "osis=Bad.1.1", "osis=John.3.16,,John.3.17&exclude=bad"]:
        get("graph_related", "/v2/related" + ("?" + q if q else ""))

    # ---- graph (M14): /v2/entities/{id} (id URL-encoded as the frontend sends it)
    from urllib.parse import quote
    D = "David@Rut.4.17-Rev=H1732"
    for eid, q in [(D, ""), (D, "osis=Ruth.4.17"), (D, "osis=1Sam.16.13&translation=kjv"), (D, "vfrom=12&vn=12"),
                   (D, "vn=0"), (D, "vn=500&translation=bsb"), (D, "vfrom=x&vn=y"), (D, "osis=John.3.16"),
                   (D, "vfrom=99999"), ("Jesus@Isa.7.14-Rev=G2424G", "osis=John.3.16&translation=efo"),
                   ("Israel@Gen.25.26-Rev=H3478", "translation=karoli1908"), ("Jerusalem@Gen.14.18-Rev=H3389", ""),
                   ("Egypt@Gen.12.10-Rev=H4714G", "translation=ruf"), ("Babylon@Gen.10.10-Rev=H0894", ""),
                   ("event:234", ""), ("event:1", "translation=bsb"), ("event:217", "vn=3"),
                   ("LORD@Gen.1.1-Rev=H3068G", ""), ("Satan@Deu.13.13-Rev=H7854", "translation=knb"),
                   ("Sabbath@Exo.16.23-Heb=H7676", ""), ("Pharisee@Mat.3.7-Php=G5330", ""),
                   ("Abana@2Ki.5.12=H0071", ""), ("Abagtha@Est.1.10=H0005", "translation=sblgnt"),
                   ("James@Luk.6.16-Act=G2385J", ""), ("James@Mat.4.21-Act=G2385G", "translation=uf"),
                   ("Nobody@Gen.1.1=H0000", ""), ("event:999999", ""), (D, "translation=foo")]:
        get("graph_entities", f"/v2/entities/{quote(eid, safe='')}" + ("?" + q if q else ""))
    get("graph_entities", f"/v2/entities/{D}")
    get("graph_entities", "/v2/entities/")

    # ---- graph (M14): /v2/names (router + suggestions need Workers AI on both sides)
    for q, t in [("Dávid fiai", ""), ("Dávid", ""), ("Jakab", ""), ("jakab", ""), ("Jakab és Bétel", ""),
                 ("Pál és Barnabás", ""), ("Ruth és Dávid kapcsolata", ""), ("Mi történt Bételben?", ""),
                 ("Ábrahám felesége", ""), ("Izsák apja", ""), ("Jákób testvérei", ""), ("Dávid ősei", ""),
                 ("Ruth leszármazottai", ""), ("Mózes anyja", ""), ("Saul lányai", ""), ("Jézus szülei", ""),
                 ("Pállal", ""), ("Jeruzsálemben mi történt", ""), ("Bethlehemite", ""), ("Nebukadneccarral", ""),
                 ("David sons", "bsb"), ("Paul and Barnabas", "kjv"), ("Abraham's wife", "bsb"),
                 ("Moses mother", "kjv"), ("aki elárulta Jézust", ""), ("a farizeusok", ""),
                 ("szeretet", ""), ("Kicsoda Xyzzyqwert?", ""), ("áron", ""), ("Áron", ""),
                 ("Péter Pál János Jakab Máté András Fülöp Tamás", ""), ("Dávid", "karoli1908"), ("Dávid", "efo"),
                 ("Dávid", "sblgnt"), ("", ""), ("   ", ""), ("123 456", ""), ("Dávid", "foo")]:
        get("graph_names", "/v2/names?" + "&".join(x for x in [f"q={quote(q)}" if q else "", f"translation={t}" if t else ""] if x))
    get("graph_names", "/v2/names")
    get("graph_names", "/v2/names?q=" + quote("Dávid " * 80))

    # ---- search (M7: reference + lexicon routes, request validation; M8: vector)
    def post(group, body, name=None, deviation=None):
        c = {"name": name or f"POST /v2/search {json.dumps(body, ensure_ascii=False)}", "group": group,
             "method": "POST", "path": "/v2/search", "body": body}
        if deviation:
            c["deviation"] = deviation
        cases.append(c)

    refs = ["Jn 3,16-18", "Ján 3,16", "John 3:16-18", "Jn 3.12,1-20", "Ján 3,16; 4,1-5", "Ján 3-4", "Mt 5-6",
            "1Kor 13", "1 Kor 13,4-7", "1. Kor 13", "Ps 23", "Zsolt 23", "Zs 23,1", "Gen 1", "1Móz 1,1", "Én 2,1",
            "Song 2:1", "Jel 22,21", "Rev 22:21", "Jud 1,1", "Bír 5", "Mt 28,19-21", "Ps 119", "Ps 1-150",
            "Acts 8", "ApCsel 8,36-38", "Ps 1;2;3", "Ján 3,16;17", "Ján 3,0-2", "Ján 3,30-999",
            "Mal 4", "Jn 21,25", "Ps 119,170-200; 120", "Gen 1-40", "Ján 3,16,16,15", "  Jn 3,16  ",
            "Jn ٣,16", "Ruth 1,16", "Obad 1", "Abd 1,1-21", "Jude 1,3", "Phlm 1", "3Jn 1"]
    for q in refs:
        for lang in ("hu", "en"):
            post("search_ref", {"q": q, "lang": lang})
    for q in ["G26", "g26", "H3068", "agapé G26", "G3588", "H99999", "G0026", "Jn 3,16 G26", "H853 et", "(G2316)"]:
        for lang in ("hu", "en"):
            post("search_lex", {"q": q, "lang": lang})
    post("search_lex", {"q": "G26"}, name="POST /v2/search G26 (lang absent)")
    for body in [{"q": "Jn 3,16", "lang": "de"}, {"q": "Jn 3,16", "lang": ""}, {"q": "Jn 3,16", "lang": 1},
                 {"q": "Jn 3,16", "fusion": {"verse_weight": "x"}}, {"q": "Jn 3,16", "fusion": {"window_weight": -1}},
                 {"q": "Jn 3,16", "fusion": [1]}, {"q": 5}, {"q": ""}, {"q": "   "}, {}, {"lang": "en"},
                 "{bad json", "[1, 2]", ""]:
        post("search_err", body, name=f"POST /v2/search body={json.dumps(body, ensure_ascii=False)}")
    for q in ["Psalms 151", "Ján 3 16", "szeretet", "Kor 13", "Song of Songs 2:1", "Mózes 1", "Mal 3,24", "Jude 3", "G26G25"]:
        for lang in ("hu", "en"):
            post("search_vec", {"q": q, "lang": lang})

    fusions = [None, {"verse_weight": 1, "window_weight": 0, "pericope_weight": 0},
               {"verse_weight": 0, "window_weight": 0, "pericope_weight": 1},
               {"verse_weight": 0.2, "window_weight": 0.5, "pericope_weight": 0.3}]
    vec_q = ["szeretet", "Isten szeretete", "a hegyi beszéd", "hegyi beszéd boldogmondások", "megbocsátás",
             "Jézus feltámadása", "ne féljetek", "love your enemies", "the good shepherd", "faith without works",
             "where was Jesus born", "a", "🙂", "Isten " * 80 + "szeretete"]
    for q in vec_q:
        for lang in ("hu", "en"):
            for f in fusions:
                post("search_vec", {"q": q, "lang": lang} | ({"fusion": f} if f else {}))
    post("search_vec", {"q": "szeretet", "fusion": {"verse_weight": 0.5, "window_weight": 0.25, "pericope_weight": 0.25}})
    post("search_vec", {"q": "szeretet", "fusion": {}})
    post("search_vec", {"q": "szeretet", "fusion": None})
    for (q,) in con.execute("SELECT question FROM eval_questions ORDER BY id"):
        for lang in ("hu", "en"):
            post("search_eval", {"q": q, "lang": lang})
            for f in fusions[1:]:
                post("search_eval_fusion", {"q": q, "lang": lang, "fusion": f})

    Path(args.out).write_text(json.dumps(cases, ensure_ascii=False, indent=1))
    groups: dict[str, int] = {}
    for c in cases:
        groups[c["group"]] = groups.get(c["group"], 0) + 1
    print(f"wrote {len(cases)} cases to {args.out}: {groups}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
