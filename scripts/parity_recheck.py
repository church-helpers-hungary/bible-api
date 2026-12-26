#!/usr/bin/env python3
"""Re-run the DIFF cases of a parity report to separate transient upstream differences from real ones.

    python3 scripts/parity_recheck.py --a http://127.0.0.1:8788 --b http://127.0.0.1:8790 \
        --report scripts/parity_report.json [--tries 3]

For each DIFF case: run it --tries times on both servers (timings ignored, as parity_v2.py). A case
is `transient` when some Python answer equals some Rust answer on the re-runs (the vector index or
the query embedding varied between the original two calls), `persistent` otherwise. Exit code 1 if
any case is persistent.
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from parity_v2 import IGNORED, fetch  # noqa: E402


def norm(status, body):
    if isinstance(body, dict) and isinstance(body.get("debug"), dict):
        body = dict(body, debug={k: v for k, v in body["debug"].items() if f"debug.{k}" not in IGNORED})
    return json.dumps([status, body], sort_keys=True, ensure_ascii=False)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--a", required=True)
    ap.add_argument("--b", required=True)
    ap.add_argument("--report", required=True)
    ap.add_argument("--cases", default=str(Path(__file__).with_name("parity_cases.json")))
    ap.add_argument("--tries", type=int, default=3)
    args = ap.parse_args()
    cases = {c["name"]: c for c in json.loads(Path(args.cases).read_text())}
    diffs = [r for r in json.loads(Path(args.report).read_text()) if r["verdict"] == "DIFF"]
    persistent = 0
    for r in diffs:
        c = cases[r["name"]]
        a = {norm(*fetch(args.a, c)[:2]) for _ in range(args.tries)}
        b = {norm(*fetch(args.b, c)[:2]) for _ in range(args.tries)}
        kind = "transient" if a & b else "persistent"
        persistent += kind == "persistent"
        print(f"{kind:10} py answers {len(a)} rust answers {len(b)}  {r['name'][:110]}")
    print(f"{len(diffs)} DIFF cases re-run: {len(diffs) - persistent} transient, {persistent} persistent")
    return 1 if persistent else 0


if __name__ == "__main__":
    sys.exit(main())
