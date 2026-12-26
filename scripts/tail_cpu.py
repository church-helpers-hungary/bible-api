#!/usr/bin/env python3
"""cpuTime per endpoint group from `wrangler tail --format json` output (docs/DEPLOYMENT.md, step 4).

    npx wrangler tail --env staging --format json > tail.jsonl        # terminal 1, while traffic runs
    python3 scripts/tail_cpu.py tail.jsonl [--gate 8]

Groups: the `x-v2-group` request header set by `scripts/v2_timing.py --drive` (parity case groups,
e.g. occ, search_vec, search_eval), else method + route shape (/v2/read/{book}/{ch}, ...).
Prints n, cpuTime p50 / p95 / p99 / max, wallTime p50 and the outcomes that are not "ok"
(exceededCpu = error 1102). Exit code 1 when any group's p99 >= --gate ms or any exceededCpu occurs
(the plan §11 gate). The tail stream is pretty-printed JSON objects one after another; they are read
with a streaming decoder.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from collections import defaultdict
from urllib.parse import urlparse

SHAPES = [
    (r"^/v2/read/[^/]+/\d+$", "/v2/read/{book}/{ch}"),
    (r"^/v2/read/[^/]+$", "/v2/read/{book}"),
    (r"^/v2/words/[^/]+/occurrences$", "/v2/words/{s}/occurrences"),
    (r"^/v2/words/[^/]+$", "/v2/words/{s}"),
    (r"^/v2/verses/[^/]+/context$", "/v2/verses/{osis}/context"),
    (r"^/v2/verses/[^/]+/words$", "/v2/verses/{osis}/words"),
    (r"^/suggest/.*", "/suggest (v1)"),
]


def events(text: str):
    dec, i, n = json.JSONDecoder(), 0, len(text)
    while i < n:
        while i < n and text[i] in " \t\r\n":
            i += 1
        if i >= n:
            break
        try:
            obj, i = dec.raw_decode(text, i)
        except json.JSONDecodeError:
            nl = text.find("\n", i)       # skip a non-JSON line (wrangler banner)
            i = n if nl < 0 else nl + 1
            continue
        yield obj


def find(obj, *keys):
    """First value of any of `keys`, searched at the top level and one level down."""
    for k in keys:
        if isinstance(obj, dict) and k in obj:
            return obj[k]
    for v in obj.values() if isinstance(obj, dict) else []:
        if isinstance(v, dict):
            for k in keys:
                if k in v:
                    return v[k]
    return None


def pct(v, f):
    v = sorted(v)
    return v[min(len(v) - 1, int(f * len(v)))]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("tail_file")
    ap.add_argument("--gate", type=float, default=8.0, help="p99 cpuTime limit in ms (plan §11: 8)")
    args = ap.parse_args()
    cpu, wall, outcomes = defaultdict(list), defaultdict(list), defaultdict(lambda: defaultdict(int))
    total = without_cpu = 0
    for ev in events(open(args.tail_file, encoding="utf-8").read()):
        req = (ev.get("event") or {}).get("request") or {}
        if not req:
            continue
        total += 1
        headers = {k.lower(): v for k, v in (req.get("headers") or {}).items()}
        path = urlparse(req.get("url", "")).path
        group = headers.get("x-v2-group")
        if not group:
            shape = next((s for r, s in SHAPES if re.match(r, path)), path)
            group = f"{req.get('method', '?')} {shape}"
        outcomes[group][ev.get("outcome", "?")] += 1
        c = find(ev, "cpuTime", "cpu_time", "CPUTimeMs")
        w = find(ev, "wallTime", "wall_time", "WallTimeMs")
        if c is None:
            without_cpu += 1
            continue
        cpu[group].append(float(c))
        if w is not None:
            wall[group].append(float(w))
    if not total:
        print("no request events in the file")
        return 1
    if without_cpu == total:
        print(f"{total} events, none with a cpuTime field: this wrangler's tail does not report it.\n"
              "Use Workers Logs instead (dashboard > Workers > rust-api-staging > Logs, field CPU Time;\n"
              "[env.staging.observability] is enabled in wrangler.toml).")
        return 1
    fail = False
    print(f"{'group':40} {'n':>5} {'cpu p50':>8} {'p95':>6} {'p99':>6} {'max':>6} {'wall p50':>9}  outcomes")
    for g in sorted(cpu):
        v = cpu[g]
        p99 = pct(v, .99)
        bad = {k: n for k, n in outcomes[g].items() if k != "ok"}
        flag = "  <-- gate" if p99 >= args.gate or "exceededCpu" in bad else ""
        fail |= bool(flag)
        wp = f"{pct(wall[g], .5):9.0f}" if wall[g] else f"{'-':>9}"
        print(f"{g[:40]:40} {len(v):5} {pct(v, .5):8.1f} {pct(v, .95):6.1f} {p99:6.1f} {max(v):6.1f} {wp}  "
              f"{dict(outcomes[g])}{flag}")
    if without_cpu:
        print(f"({without_cpu} of {total} events had no cpuTime)")
    print("GATE FAILED" if fail else f"gate passed: every group p99 < {args.gate:g} ms, no exceededCpu")
    return 1 if fail else 0


if __name__ == "__main__":
    sys.exit(main())
