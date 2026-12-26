#!/bin/bash
# Build the beta frontend for Terraform: the SvelteKit app (adapter-static,
# SPA fallback index.html) with the live API baked in. It builds in a temporary copy, so
# bible-research/web (and its build/ folder) is not modified. Output: infra/beta_dist/.
#   WEB_DIR=/path/to/bible-research/web ./build_beta.sh
set -euo pipefail
cd "$(dirname "$0")"
WEB_DIR="${WEB_DIR:-$PWD/../../bible-research/web}"
API_BASE="${API_BASE:-https://api.nyiregyhazimetodista.hu/v2}"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
rsync -a --exclude node_modules --exclude build --exclude .svelte-kit --exclude 'ui_backup_*' --exclude unused_data "$WEB_DIR"/ "$TMP"/
ln -s "$WEB_DIR/node_modules" "$TMP/node_modules"
(cd "$TMP" && VITE_API_BASE="$API_BASE" npx vite build)
rm -rf beta_dist
cp -R "$TMP/build" beta_dist
grep -rqF "$API_BASE" beta_dist/_app || { echo "API base $API_BASE not found in the bundle" >&2; exit 1; }
test -f beta_dist/index.html
echo "beta_dist: $(find beta_dist -type f | wc -l | tr -d ' ') files, API base $API_BASE"
