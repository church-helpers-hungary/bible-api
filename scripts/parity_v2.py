#!/usr/bin/env python3
"""Parity diff between two v2 API servers (plan docs/design/v2-port.md §6). Standard library only.

    python3 scripts/parity_v2.py --a http://127.0.0.1:8788 --b http://127.0.0.1:8790 \
        --cases scripts/parity_cases.json [--only lists,read] [--report scripts/parity_report.json]

--a is Python (local_api.py with DB_PATH = the D1-shaped mirror and V2_TRANSLATIONS set), --b the
Rust Worker (`npx wrangler dev --port 8790`: local D1 = the same mirror, Workers AI remote, Qdrant from
.dev.vars). For each case: status code, then the parsed
JSON (dict keys as sets, lists in order, numbers by value, 1 == 1.0, booleans never equal numbers),
then the presence of the `x-v2-cache` header. Ignored: debug.*_time_ms. One line per case
(OK / DIFF / DEV for an agreed deviation), the first 20 differing paths per case; exit code 1 on
any DIFF.
"""
from __future__ import annotations

import argparse
import json
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

IGNORED = {"debug.embed_time_ms", "debug.qdrant_time_ms", "debug.d1_time_ms", "debug.cpu_time_ms",
           "debug.sermon_time_ms"}
# Rust-only additions without a local_api.py counterpart (M15 word_links, M16 keyword leg): allowed
# to be missing in a; everything else in those answers is compared.
RUST_ONLY = {"equivalents", "debug.keyword_weight", "debug.keyword_hits", "debug.phrase_weight", "debug.phrase_hits"}
# /v2/names: the router's scores and the suggestion cosines come from a fresh Workers AI vector, which
# varies by ~1e-4 between calls (Rust measured against itself, M14); differences up to NOISE are noise.
NOISE = 0.001


def noisy(path: str) -> bool:
    return path.startswith("route.") or (path.startswith("suggestions[") and path.endswith(".score"))


def fetch(base: str, case: dict) -> tuple[int, object, dict]:
    url = base.rstrip("/") + case["path"]
    data = None
    headers = {"User-Agent": "parity-v2"}
    if case["method"] == "POST":
        body = case.get("body")
        data = body.encode() if isinstance(body, str) else json.dumps(body, ensure_ascii=False).encode()
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, method=case["method"], headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            status, raw, hdrs = r.status, r.read(), dict(r.headers)
    except urllib.error.HTTPError as e:
        status, raw, hdrs = e.code, e.read(), dict(e.headers)
    except (urllib.error.URLError, ConnectionError, OSError) as e:
        # local_api.py closes the connection without a response when a handler raises
        return 0, {"__no_response__": type(e).__name__}, {"x-v2-cache": "off"}
    try:
        parsed = json.loads(raw)
    except ValueError:
        parsed = {"__non_json__": raw[:200].decode("utf-8", "replace")}
    return status, parsed, {k.lower(): v for k, v in hdrs.items()}


def diff(a, b, path: str, out: list[str]):
    if path in IGNORED:
        return
    if isinstance(a, bool) or isinstance(b, bool):
        if a is not b:
            out.append(f"{path or '$'}: {a!r} != {b!r}")
        return
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        if a != b and not (noisy(path) and abs(a - b) <= NOISE):
            out.append(f"{path or '$'}: {a!r} != {b!r}")
        return
    if isinstance(a, dict) and isinstance(b, dict):
        for k in sorted(set(a) | set(b), key=str):
            p = f"{path}.{k}" if path else str(k)
            if k not in a:
                if p not in RUST_ONLY:
                    out.append(f"{p}: missing in a")
            elif k not in b:
                out.append(f"{p}: missing in b")
            else:
                diff(a[k], b[k], p, out)
        return
    if isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            out.append(f"{path or '$'}: length {len(a)} != {len(b)}")
        for i, (x, y) in enumerate(zip(a, b)):
            diff(x, y, f"{path}[{i}]", out)
        return
    if type(a) is not type(b) or a != b:
        out.append(f"{path or '$'}: {json.dumps(a, ensure_ascii=False)[:120]} != {json.dumps(b, ensure_ascii=False)[:120]}")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--a", required=True, help="Python server")
    ap.add_argument("--b", required=True, help="Rust server")
    ap.add_argument("--cases", default=str(Path(__file__).with_name("parity_cases.json")))
    ap.add_argument("--only", help="comma-separated groups")
    ap.add_argument("--report", default=str(Path(__file__).with_name("parity_report.json")))
    ap.add_argument("-q", "--quiet", action="store_true", help="print only DIFF/DEV lines")
    args = ap.parse_args()

    cases = json.loads(Path(args.cases).read_text())
    if args.only:
        groups = set(args.only.split(","))
        cases = [c for c in cases if c["group"] in groups]
    report, n_diff, n_dev = [], 0, 0
    t0 = time.time()
    for c in cases:
        sa, ja, ha = fetch(args.a, c)
        sb, jb, hb = fetch(args.b, c)
        paths: list[str] = []
        if sa != sb:
            paths.append(f"status {sa} != {sb}")
        diff(ja, jb, "", paths)
        for name, h in (("a", ha), ("b", hb)):
            if h.get("x-v2-cache") not in ("hit", "miss", "off"):
                paths.append(f"header x-v2-cache in {name}: {h.get('x-v2-cache')!r}")
        if not paths:
            verdict = "OK"
        elif c.get("deviation"):
            verdict = "DEV"
            n_dev += 1
        else:
            verdict = "DIFF"
            n_diff += 1
        if verdict != "OK" or not args.quiet:
            print(f"{verdict:4} {c['method']} {c['path']}" + (f"   [{c['deviation']}]" if verdict == "DEV" else ""))
            for p in paths[:20]:
                print(f"       {p}")
        report.append({"name": c["name"], "group": c["group"], "verdict": verdict, "status": [sa, sb], "paths": paths[:20]})
    Path(args.report).write_text(json.dumps(report, ensure_ascii=False, indent=1))
    print(f"{len(cases)} cases: {len(cases) - n_diff - n_dev} OK, {n_diff} DIFF, {n_dev} DEV "
          f"({time.time() - t0:.0f} s) -> {args.report}")
    return 1 if n_diff else 0


if __name__ == "__main__":
    sys.exit(main())
