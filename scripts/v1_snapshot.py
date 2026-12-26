#!/usr/bin/env python3
"""v1 regression snapshot: record and diff /suggest, /swagger, /openapi.yaml responses.

Record:  python3 scripts/v1_snapshot.py record --base http://127.0.0.1:8787 --out snap.json
Diff:    python3 scripts/v1_snapshot.py diff a.json b.json

Requests: every request in postman_collection.json plus extra terms from
src/lib_spec.rs (each with the default and explicit translations).
Only GET requests; read-only. Standard library only.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

EXTRA_TERMS = [
    "1Kor", "1Kor 1,1-3;5-6", "1Kor 2,2-3;Jn 1,1-2/KG", "1Kor 2,2-3;Jn 1,1-2/*",
    "1cor2:1;3,1-5", "abc", "gen", "gen 0", "gen 1:1;2:1", "gen1,1-2;notvalid3:4-5;ex2,6-7",
    "gen1:1;2:1-3", "genesis 3", "invalid", "jn1,1;2;3:16", "js1,1-2;mt5:3-4;xyz6:7-8",
    "mt5,1-2;5-6/KG", "mt5,1-2;js7:5-6", "notabook3:4-5", "ps1;2;3", "rom12,1-2;3-5",
    "Jn 3,16", "Ján 3,16", "Zsolt 23,1", "1Móz 1,1", "Mt 5,3-12", "Róm 8,28", "Jel 22,21",
    "Ef 2,8-9", "Fil 4,13", "Péld 3,5-6", "Ézs 53,5", "Jer 29,11", "Lk 2,1-7", "ApCsel 2,1-4",
    "Gal 5,22-23", "Héb 11,1", "Jak 1,5", "1Pt 5,7", "1Jn 4,8", "Mk 16,15", "ps 119,176",
    "obad 1", "jude 1:3", "john 3:16", "rev 22:21", "gen 50:26", "mal 4:6",
]
EXTRA_TRANSLATIONS = [None, "UF", "RUF", "KG", "KNB"]


def build_requests() -> list[str]:
    coll = json.loads((ROOT / "postman_collection.json").read_text())
    paths: list[str] = []

    def walk(items):
        for it in items:
            if "item" in it:
                walk(it["item"])
            elif "request" in it:
                raw = it["request"]["url"]["raw"]
                p = raw.replace("{{baseUrl}}", "").replace("{{localUrl}}", "")
                paths.append(p)

    walk(coll["item"])
    for term in EXTRA_TERMS:
        for tr in EXTRA_TRANSLATIONS:
            paths.append(f"/suggest/{term}" + (f"/{tr}" if tr else ""))
    paths += ["/swagger", "/openapi.yaml", "/nope", "/v1/unknown"]
    seen, out = set(), []
    for p in paths:
        if p not in seen:
            seen.add(p)
            out.append(p)
    return out


def quote_path(p: str) -> str:
    path, _, query = p.partition("?")
    path = urllib.parse.quote(path, safe="/")
    if query:
        query = urllib.parse.urlencode(urllib.parse.parse_qsl(query, keep_blank_values=True))
        return f"{path}?{query}"
    return path


def fetch(base: str, p: str) -> dict:
    req = urllib.request.Request(base.rstrip("/") + quote_path(p), headers={"User-Agent": "v1-snapshot"})
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            status, body, ctype = r.status, r.read(), r.headers.get("content-type", "")
    except urllib.error.HTTPError as e:
        status, body, ctype = e.code, e.read(), e.headers.get("content-type", "")
    entry: dict = {"status": status, "content_type": ctype.split(";")[0].strip()}
    try:
        entry["json"] = json.loads(body)
    except ValueError:
        entry["sha256"] = hashlib.sha256(body).hexdigest()
        entry["len"] = len(body)
    return entry


def record(args) -> int:
    snap = {p: fetch(args.base, p) for p in build_requests()}
    Path(args.out).write_text(json.dumps(snap, ensure_ascii=False, indent=1))
    codes: dict[int, int] = {}
    for e in snap.values():
        codes[e["status"]] = codes.get(e["status"], 0) + 1
    print(f"recorded {len(snap)} requests from {args.base} -> {args.out}; status counts {codes}")
    return 0


def diff(args) -> int:
    a = json.loads(Path(args.a).read_text())
    b = json.loads(Path(args.b).read_text())
    ignore = set(args.ignore or [])
    ndiff = 0
    for p in sorted(set(a) | set(b)):
        if p in ignore:
            continue
        if a.get(p) != b.get(p):
            ndiff += 1
            print(f"DIFF {p}")
            if args.verbose:
                print("  a:", json.dumps(a.get(p), ensure_ascii=False)[:400])
                print("  b:", json.dumps(b.get(p), ensure_ascii=False)[:400])
    print(f"{len(set(a) | set(b))} requests, {ndiff} differ")
    return 1 if ndiff else 0


def main() -> int:
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("record")
    r.add_argument("--base", required=True)
    r.add_argument("--out", required=True)
    d = sub.add_parser("diff")
    d.add_argument("a")
    d.add_argument("b")
    d.add_argument("-v", "--verbose", action="store_true")
    d.add_argument("--ignore", action="append", help="request path to skip")
    args = ap.parse_args()
    return record(args) if args.cmd == "record" else diff(args)


if __name__ == "__main__":
    sys.exit(main())
