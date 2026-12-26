# Build and deployment

## What the pipeline does

[`.github/workflows/ci.yml`](../.github/workflows/ci.yml) runs on every pull request and push to `main`. The jobs are independent and run
in parallel:

| Job | Checks |
|---|---|
| `test` | `cargo test --lib` |
| `lint` | `cargo fmt --check`, clippy with warnings as errors |
| `wasm` | release build of the Worker; uploads the bundle as an artifact |
| `infra` | Terraform format and validation |
| `licence-guard` | no copyrighted text files are tracked |

**CI does not deploy.** The production bundle needs the licensed headings ([LICENSED_DATA.md](LICENSED_DATA.md)), which are not in the
repository.

## Local development

```bash
npm ci
```

```bash
make test
```

```bash
make dev
```

v2 needs a local D1 (`scripts/v2_local_d1.sh`, fed by the database that bible-research builds) and a git-ignored `.dev.vars` with
`QDRANT_URL`, `QDRANT_API_KEY` and, for the graph routes, `NEO4J_URL`, `NEO4J_USER`, `NEO4J_PASSWORD`, `NEO4J_DB`. Workers AI
runs remotely.

## Production

v1 and v2 are separate Workers built from the same bundle. The more specific route `/v2/*` goes to the v2 Worker, so releasing v2
cannot change v1.

1. Apply the schema: `npx wrangler d1 migrations apply bible_v2 --remote`.
2. Load the data: `scripts/v2_remote_load_sql.py` writes SQL files in sets that fit D1's daily write limit, with a check file for each.
3. Build: `infra/build.sh`.
4. Plan in `infra/` with the resources to change as targets, then run `plan_check.py` on the JSON plan. It rejects any change
   outside the list you give it.
5. Apply the saved plan.
6. Smoke test: `scripts/mcp_smoke.py --base <url>`, and `scripts/v1_snapshot.py` to compare v1 before and after.

Bump `DATA_VERSION` whenever the data changes: it is part of every cache key.

The variables are listed in [`infra/terraform.tfvars.example`](../infra/terraform.tfvars.example). State files, plans and `terraform.tfvars` are git-ignored;
a JSON plan contains secrets in plain text, so delete it after the check.
