#!/usr/bin/env python3
"""Safety check of a saved plan before any apply (runbook steps A4, B1).

    terraform plan -out tf.plan && terraform show -json tf.plan > tf.plan.json
    python3 plan_check.py tf.plan.json [--allow-production-update]
    python3 plan_check.py tf.plan.json --only-create cloudflare_workers_script.v2,cloudflare_workers_route.v2

Prints every resource change. Fails (exit 1) when any resource would be deleted or replaced, when
anything would be created that already exists remotely (both D1 databases and the production
Worker, route and workers.dev setting must be imported first), or when a production resource would
change at all (it is frozen with ignore_changes; --allow-production-update overrides this check).
--only-create A,B,...: strict mode for a go-live plan: those addresses may only be created, every
other resource must be unchanged (no-op / read).
--allow-delete A,B,...: those (non-production) addresses may be deleted outright; a replace is still
rejected.
"""
import argparse
import json
import sys

PRODUCTION = {
    "cloudflare_d1_database.search_translations",
    "cloudflare_d1_database.bible_v2",
    "cloudflare_workers_script.production",
    "cloudflare_workers_script_subdomain.production",
    "cloudflare_workers_route.production",
}


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("plan_json")
    ap.add_argument("--allow-production-update", action="store_true")
    ap.add_argument("--only-create", default="", help="comma-separated addresses that may (only) be created")
    ap.add_argument("--allow-delete", default="", help="comma-separated non-production addresses that may be deleted (not replaced)")
    args = ap.parse_args()
    plan = json.load(open(args.plan_json))
    bad = []
    only = {a for a in args.only_create.split(",") if a}
    allow_delete = {a for a in args.allow_delete.split(",") if a}
    for rc in plan.get("resource_changes", []):
        addr, actions = rc["address"], rc["change"]["actions"]
        if only:
            if addr in only and actions != ["create"]:
                bad.append(f"{addr}: {'/'.join(actions)} (only a create is allowed)")
            if addr not in only and actions not in (["no-op"], ["read"]):
                bad.append(f"{addr}: {'/'.join(actions)} (not in --only-create)")
        if actions == ["no-op"]:
            print(f"  ok      {addr}: no change")
            continue
        print(f"  {'/'.join(actions):8} {addr}")
        if actions == ["delete"] and addr in allow_delete and addr not in PRODUCTION:
            continue
        if "delete" in actions:
            bad.append(f"{addr}: {'/'.join(actions)} (destroy or replace)")
        if addr in PRODUCTION and "create" in actions:
            bad.append(f"{addr}: would be created -> import it first (import.sh)")
        if addr in PRODUCTION and "update" in actions and not args.allow_production_update:
            bad.append(f"{addr}: production change (the v1 Worker is frozen; v2 goes live as rust-api-v2)")
    if bad:
        print("PLAN REJECTED:\n  " + "\n  ".join(bad))
        return 1
    if only:
        planned = {rc["address"] for rc in plan.get("resource_changes", []) if rc["change"]["actions"] == ["create"]}
        missing = sorted(only - planned)
        if missing:
            print("PLAN REJECTED: not created by this plan: " + ", ".join(missing))
            return 1
    deleted = sorted(rc["address"] for rc in plan.get("resource_changes", []) if rc["change"]["actions"] == ["delete"])
    print("plan ok: " + (f"only the allowed deletes ({', '.join(deleted)})" if deleted else "no destroy / replace")
          + ", no production change" + (f", only creates of {len(only)} listed" if only else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main())
