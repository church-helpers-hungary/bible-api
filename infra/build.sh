#!/bin/bash
# Build the Worker bundle Terraform uploads: worker-build (release) + wrangler's bundler, nothing
# uploaded (`--dry-run`). Output: infra/dist/shim.js and infra/dist/<sha1>-index_bg.wasm.
set -euo pipefail
cd "$(dirname "$0")/.."
export REQUIRE_LICENSED_HEADINGS=1 # docs/LICENSED_DATA.md
rm -rf infra/dist
npx wrangler deploy --env staging --dry-run --outdir infra/dist
rm -f infra/dist/README.md
ls -l infra/dist
