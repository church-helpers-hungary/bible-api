#!/usr/bin/env python3
"""x-v2-cache checks for the v2 GET cache (plan §10 tests). Standard library only.

    # switch off (default local config):
    python3 scripts/v2_cache_check.py --base http://127.0.0.1:8790 --expect off
    # switch on, two different DATA_VERSION values (start wrangler dev twice):
    npx wrangler dev --port 8791 --var GET_CACHE:on --var DATA_VERSION:t1
    python3 scripts/v2_cache_check.py --base http://127.0.0.1:8791 --expect on [--fresh-path /v2/books?n=1]

`--expect on`: the first request of a fresh URL is `miss`, the second `hit` with an identical body
and status; error responses (400 / 404) are `off` and are never served from the cache.
`--expect off`: every response is `off` and carries no `Cache-Control: public` header.
`--search`: the same for POST /v2/search (SEARCH_CACHE; start wrangler dev with --var SEARCH_CACHE:on and
GET_CACHE:on together for --expect on); a hit has debug.embed/qdrant/d1_time_ms = 0.
Exit code 1 on any failure.
"""
from __future__ import annotations

import argparse
import sys
import time
import urllib.error
import urllib.request


def get(base: str, path: str):
    req = urllib.request.Request(base.rstrip("/") + path, headers={"User-Agent": "v2-cache-check"})
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status, r.read(), {k.lower(): v for k, v in r.headers.items()}
    except urllib.error.HTTPError as e:
        return e.code, e.read(), {k.lower(): v for k, v in e.headers.items()}


def post(base: str, body: dict):
    import json as _json
    req = urllib.request.Request(base.rstrip("/") + "/v2/search", data=_json.dumps(body).encode(), method="POST",
                                 headers={"Content-Type": "application/json", "User-Agent": "v2-cache-check"})
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            return r.status, _json.loads(r.read()), {k.lower(): v for k, v in r.headers.items()}
    except urllib.error.HTTPError as e:
        return e.code, _json.loads(e.read()), {k.lower(): v for k, v in e.headers.items()}


def check_search(base: str, expect: str, check, tag: str):
    """SEARCH_CACHE: every route; hit = stored body with the embed/qdrant/d1 timings set to 0."""
    timings = ("embed_time_ms", "qdrant_time_ms", "d1_time_ms")
    for body in ({"q": f"szeretet {tag}"}, {"q": "Jn 3,16-18", "lang": "en", "fusion": {"verse_weight": 0.31}},
                 {"q": "G26", "lang": "hu", "fusion": {"verse_weight": 0.32}}):
        s1, j1, h1 = post(base, body)
        time.sleep(0.5)
        s2, j2, h2 = post(base, body)
        check("no-store" in h1.get("cache-control", "") and "no-store" in h2.get("cache-control", ""),
              f"search {body}: cache-control {h1.get('cache-control')!r} / {h2.get('cache-control')!r}")
        if expect == "off":
            check(h1.get("x-v2-cache") == "off" and h2.get("x-v2-cache") == "off",
                  f"search {body}: {s1} {h1.get('x-v2-cache')} / {s2} {h2.get('x-v2-cache')}")
            continue
        check(s1 == 200 and h1.get("x-v2-cache") == "miss", f"search {body} #1: {s1} {h1.get('x-v2-cache')}")
        check(s2 == 200 and h2.get("x-v2-cache") == "hit", f"search {body} #2: {s2} {h2.get('x-v2-cache')}")
        check(all(j2["debug"][k] == 0 for k in timings), f"hit timings zero: {[j2['debug'][k] for k in timings]}")
        a = {k: v for k, v in j1.items() if k != "debug"}
        b = {k: v for k, v in j2.items() if k != "debug"}
        da = {k: v for k, v in j1["debug"].items() if k not in timings}
        db = {k: v for k, v in j2["debug"].items() if k not in timings}
        check(a == b and da == db, f"hit body identical apart from timings ({j1['route']})")
    for i in range(2):
        s, j, h = post(base, {"q": "szeretet", "lang": "de"})
        check(s == 400 and h.get("x-v2-cache") == "off", f"search lang=de #{i + 1}: {s} {h.get('x-v2-cache')}")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--expect", choices=["on", "off"], required=True)
    ap.add_argument("--fresh-path", default=f"/v2/books?probe={int(time.time() * 1000)}")
    ap.add_argument("--search", action="store_true", help="also check SEARCH_CACHE on POST /v2/search")
    args = ap.parse_args()
    fails = []

    def check(cond, msg):
        print(("ok   " if cond else "FAIL ") + msg)
        if not cond:
            fails.append(msg)

    errors = ["/v2/read/John/3?translation=foo", "/v2/nope", "/v2/read/Xyz"]
    if args.expect == "off":
        for p in [args.fresh_path, args.fresh_path, "/v2/translations"] + errors:
            s, _, h = get(args.base, p)
            check(h.get("x-v2-cache") == "off", f"{p}: {s} x-v2-cache={h.get('x-v2-cache')}")
            check("public" not in h.get("cache-control", ""), f"{p}: cache-control={h.get('cache-control')}")
    else:
        s1, b1, h1 = get(args.base, args.fresh_path)
        check(s1 == 200 and h1.get("x-v2-cache") == "miss", f"first {args.fresh_path}: {s1} {h1.get('x-v2-cache')}")
        check(h1.get("cache-control") == "public, max-age=86400", f"cache-control on miss: {h1.get('cache-control')}")
        time.sleep(0.5)  # the copy is stored in waitUntil, after the response
        s2, b2, h2 = get(args.base, args.fresh_path)
        check(s2 == 200 and h2.get("x-v2-cache") == "hit", f"second {args.fresh_path}: {s2} {h2.get('x-v2-cache')}")
        check(b1 == b2, "hit body identical to miss body")
        for p in errors:
            for i in range(2):
                s, _, h = get(args.base, p)
                check(s >= 400 and h.get("x-v2-cache") == "off", f"{p} #{i + 1}: {s} x-v2-cache={h.get('x-v2-cache')}")
    if args.search:
        check_search(args.base, args.expect, check, str(int(time.time())))
    print(f"{len(fails)} failures")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
