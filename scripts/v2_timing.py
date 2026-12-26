#!/usr/bin/env python3
"""Local CPU estimate per request from the dev-only x-v2-timing header (V2_TIMING=on).

    npx wrangler dev --port 8790 --var V2_TIMING:on      # D1 local, Workers AI remote (wrangler.toml)
    python3 scripts/v2_timing.py --base http://127.0.0.1:8790 --runs 20 /v2/read/Ps/119 '/v2/words/G3588/occurrences?from=John.1.1'
    python3 scripts/v2_timing.py 'POST /v2/search {"q": "Ps 119"}'      # a POST: method, path, JSON body

`compute` = handler wall time minus time awaiting D1 / cache. workerd's clocks advance during
computation when run locally, so this approximates the Worker's own CPU time on this machine; it is
not Cloudflare's `cpuTime` (only `wrangler tail` / Workers Logs on a deployed Worker report that),
and it excludes the time SQLite spends executing the query, which on D1 runs outside the Worker.
"""
from __future__ import annotations

import argparse
import json
import urllib.error
import urllib.request


def pct(v, f):
    v = sorted(v)
    return v[min(len(v) - 1, int(f * len(v)))]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8790")
    ap.add_argument("--runs", type=int, default=20)
    ap.add_argument("--warmup", type=int, default=2)
    ap.add_argument("--json", help="write results here")
    ap.add_argument("--cases", help="parity_cases.json: time these cases (with --groups)")
    ap.add_argument("--groups", default="search_eval", help="case groups for --cases")
    ap.add_argument("-q", "--quiet", action="store_true", help="only the overall summary")
    ap.add_argument("--drive", action="store_true",
                    help="only send the requests (x-v2-group header = case group), for wrangler tail on a "
                         "deployed Worker; no x-v2-timing needed")
    ap.add_argument("paths", nargs="*")
    args = ap.parse_args()
    group_of: dict[str, str] = {}
    if args.cases:
        groups = set(args.groups.split(","))
        for c in json.load(open(args.cases)):
            if c["group"] in groups:
                p = (f"POST {c['path']} {json.dumps(c['body'], ensure_ascii=False)}"
                     if c["method"] == "POST" else c["path"])
                args.paths.append(p)
                group_of[p] = c["group"]
    if args.drive:
        from collections import Counter
        statuses: Counter = Counter()
        for p in args.paths:
            for _ in range(args.warmup + args.runs):
                hdr = {"x-v2-group": group_of.get(p, "manual")}
                if p.startswith("POST "):
                    _, path, body = p.split(" ", 2)
                    req = urllib.request.Request(args.base.rstrip("/") + path, data=body.encode(), method="POST",
                                                 headers={"Content-Type": "application/json", **hdr})
                else:
                    req = urllib.request.Request(args.base.rstrip("/") + p, headers=hdr)
                try:
                    with urllib.request.urlopen(req, timeout=60) as r:
                        r.read()
                        statuses[(group_of.get(p, "manual"), r.status)] += 1
                except urllib.error.HTTPError as e:
                    e.read()
                    statuses[(group_of.get(p, "manual"), e.code)] += 1
        for (g, st), n in sorted(statuses.items()):
            print(f"{g:24} HTTP {st}: {n}")
        return 0
    out = {}
    every: list[float] = []
    print(f"{'path':58} {'compute p50/p95/max':>20} {'total p50':>9} {'io p50':>7} {'stmts':>5} {'rows':>6}")
    for p in args.paths:
        rows = []
        for i in range(args.warmup + args.runs):
            if p.startswith("POST "):
                _, path, body = p.split(" ", 2)
                req = urllib.request.Request(args.base.rstrip("/") + path, data=body.encode(), method="POST",
                                             headers={"Content-Type": "application/json"})
            else:
                req = urllib.request.Request(args.base.rstrip("/") + p)
            try:
                with urllib.request.urlopen(req, timeout=60) as r:
                    r.read()
                    h = r.headers.get("x-v2-timing")
            except urllib.error.HTTPError as e:
                e.read()
                h = e.headers.get("x-v2-timing")
            if h and i >= args.warmup:
                rows.append({k: float(v) for k, v in (kv.split("=") for kv in h.split(";"))})
        if not rows:
            print(f"{p}: no x-v2-timing header (is V2_TIMING on?)")
            continue
        c = [r["compute"] for r in rows]
        every.extend(c)
        res = {"compute_p50": pct(c, .5), "compute_p95": pct(c, .95), "compute_max": max(c),
               "total_p50": pct([r["total"] for r in rows], .5), "io_p50": pct([r["io"] for r in rows], .5),
               "d1_statements": rows[0].get("d1_statements"), "d1_rows_read": rows[0].get("d1_rows_read")}
        out[p] = res
        if not args.quiet:
            print(f"{p[:58]:58} {res['compute_p50']:6.0f}/{res['compute_p95']:4.0f}/{res['compute_max']:4.0f} ms "
                  f"{res['total_p50']:7.0f} {res['io_p50']:7.0f} {res['d1_statements'] or 0:5.0f} {res['d1_rows_read'] or 0:6.0f}")
    if every:
        print(f"ALL {len(every)} samples over {len(out)} requests: compute p50 {pct(every, .5):.0f} p95 {pct(every, .95):.0f} "
              f"p99 {pct(every, .99):.0f} max {max(every):.0f} ms")
        out["__all__"] = {"n": len(every), "p50": pct(every, .5), "p95": pct(every, .95), "p99": pct(every, .99),
                          "max": max(every)}
    if args.json:
        with open(args.json, "w") as f:
            json.dump(out, f, indent=1)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
