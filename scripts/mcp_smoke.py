#!/usr/bin/env python3
"""MCP smoke test (docs/design/mcp-server.md §7.3): initialize -> tools/list -> one call per tool.

    python3 scripts/mcp_smoke.py --base http://127.0.0.1:8795
    python3 scripts/mcp_smoke.py --base https://api.nyiregyhazimetodista.hu

Prints status, size and the first characters of each tool answer; exits 1 on any failure.
"""
import argparse
import json
import sys
import time
import urllib.request

CALLS = [
    ("search", {"query": "ne aggódjatok a holnap miatt", "limit": 3}),
    ("search", {"query": "love your enemies", "lang": "en", "limit": 3}),
    ("search", {"query": "ne aggódjatok a holnap miatt", "limit": 2, "translation": "karoli1908", "original": True}),
    ("get_passage", {"reference": "Jn 3,16-18"}),
    ("get_passage", {"reference": "John.3.16"}),
    ("get_passage", {"reference": "Ps.23", "translation": "karoli1908"}),
    ("get_interlinear", {"osis": "John.3.16"}),
    ("word_study", {"strong": "G26"}),
    ("word_occurrences", {"strong": "G26", "like_osis": "John.3.16"}),
    ("get_cross_references", {"osis": "John.3.16", "limit": 3}),
    ("lookup_names", {"query": "hogyan rokona Ruth Dávidnak"}),
    ("get_entity", {"id": "Ruth@Rut.1.4-Mat=H7327"}),
    ("entities_in_passage", {"osis": "John.3.1"}),
    ("list_translations", {}),
]
# text that must be in the answer
MUST = {("get_passage", "John.3.16"): '"orig":"οὕτως', ("get_passage", "Ps.23"): '"orig":"מִזְמ'}
# (tool, args, expected isError)
ERRORS = [
    ("get_passage", {"reference": "John.99.1"}, True),
    ("get_interlinear", {"osis": "John.3.16", "translation": "foo"}, True),
]


def post(url, msg, version):
    req = urllib.request.Request(
        url,
        data=json.dumps(msg).encode(),
        headers={
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "MCP-Protocol-Version": version,
            "User-Agent": "mcp-smoke/1",
        },
    )
    t = time.time()
    with urllib.request.urlopen(req, timeout=60) as r:
        body = r.read()
        return r.status, (json.loads(body) if body else None), time.time() - t


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    a = ap.parse_args()
    url = a.base.rstrip("/") + "/v2/mcp"
    fails = 0
    st, r, _ = post(url, {"jsonrpc": "2.0", "id": 0, "method": "initialize",
                          "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                                     "clientInfo": {"name": "smoke", "version": "1"}}}, "2025-06-18")
    v = r["result"]["protocolVersion"]
    print(f"initialize {st} protocol {v} server {r['result']['serverInfo']['name']}")
    st, r, _ = post(url, {"jsonrpc": "2.0", "method": "notifications/initialized"}, v)
    print(f"initialized notification {st}")
    fails += st != 202
    st, r, _ = post(url, {"jsonrpc": "2.0", "id": 1, "method": "tools/list"}, v)
    names = [t["name"] for t in r["result"]["tools"]]
    print(f"tools/list {st}: {', '.join(names)}")
    for i, (tool, args, *exp) in enumerate(CALLS + ERRORS, start=2):
        want_err = exp[0] if exp else False
        st, r, dt = post(url, {"jsonrpc": "2.0", "id": i, "method": "tools/call",
                               "params": {"name": tool, "arguments": args}}, v)
        if "error" in r:
            print(f"FAIL {tool} {args}: {r['error']}")
            fails += 1
            continue
        res = r["result"]
        text = res["content"][0]["text"]
        ok = res["isError"] == want_err
        must = MUST.get((tool, args.get("reference")))
        if must and must not in text:
            ok = False
            print(f"     missing {must!r}")
        if "©" in text or "Public domain" in text:
            ok = False
            print("     licence text in the answer")
        fails += not ok
        print(f"{'ok  ' if ok else 'FAIL'} {tool:22} {len(text):6} B {dt*1000:6.0f} ms "
              f"{'ERR ' if res['isError'] else ''}{text[:90]!r}")
    print("FAILED" if fails else "all ok")
    sys.exit(1 if fails else 0)


if __name__ == "__main__":
    main()
