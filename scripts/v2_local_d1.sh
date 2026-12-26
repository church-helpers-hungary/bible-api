#!/bin/bash
# Install the D1-shaped mirror of bible_v2 as the LOCAL D1 for `wrangler dev` (D1 bindings are local;
# only the AI binding is remote).
# Never touches the remote database. Stop `wrangler dev` first.
#
#   scripts/v2_local_d1.sh [/path/to/bible_v2_d1_mirror.sqlite]
#
# The mirror is made by bible-research/pipeline/v2db/make_d1_mirror.py (+ build_renderings.py for
# strong_renderings). The source file is copied, never modified.
set -euo pipefail
cd "$(dirname "$0")/.."
RESEARCH="${BIBLE_RESEARCH:-$PWD/../bible-research}"
MIRROR="$RESEARCH/pipeline/v2db/out/bible_v2_d1_mirror.sqlite"
[ -f "$MIRROR" ] || MIRROR="$RESEARCH/v2db/out/bible_v2_d1_mirror.sqlite" # checkouts before 2026-12-26
SRC="${1:-$MIRROR}"
DIR=.wrangler/state/v3/d1/miniflare-D1DatabaseObject

# Let wrangler create the local database file for the BIBLE_V2 binding, then find it.
npx wrangler d1 execute bible_v2 --local --command "CREATE TABLE IF NOT EXISTS _v2_probe (x)" >/dev/null
TARGET=""
for f in "$DIR"/*.sqlite; do
  [ "$(basename "$f")" = metadata.sqlite ] && continue
  if sqlite3 "$f" "SELECT 1 FROM sqlite_master WHERE name='_v2_probe'" | grep -q 1; then TARGET="$f"; fi
done
[ -n "$TARGET" ] || { echo "local BIBLE_V2 file not found" >&2; exit 1; }
rm -f "$TARGET" "$TARGET-shm" "$TARGET-wal"
cp "$SRC" "$TARGET"
echo "installed $SRC -> $TARGET"
npx wrangler d1 execute bible_v2 --local --json --command \
  "SELECT 'verses' t, id/100000000 o, count(*) n FROM verses GROUP BY 2
   UNION ALL SELECT 'verse_alignments', id/100000000, count(*) FROM verse_alignments GROUP BY 2
   UNION ALL SELECT 'strong_renderings', 0, count(*) FROM strong_renderings" \
  | python3 -c 'import json,sys; [print(r["t"], r["o"], r["n"]) for r in json.load(sys.stdin)[0]["results"]]'
