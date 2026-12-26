# The Rust Worker (worker-build + wrangler bundle, see build.sh). One bundle, two scripts with
# their own bindings. wrangler.toml stays the config for local `wrangler dev`.

locals {
  wasm_files = fileset(var.dist_dir, "*.wasm")
  wasm       = one(local.wasm_files) # exactly one <sha1>-index_bg.wasm, imported by shim.js
  main       = "${var.dist_dir}/shim.js"

  allowed_origins = "http://localhost:3000,https://*.nyiregyhazimetodista.hu,https://stream.nyiregyhazimetodista.hu,http://stream.nyiregyhazimetodista.hu"

  # bindings shared by both environments (v1 + v2)
  common_bindings = [
    { type = "d1", name = "SEARCH_DB", id = cloudflare_d1_database.search_translations.id },
    { type = "d1", name = "BIBLE_V2", id = cloudflare_d1_database.bible_v2.id },
    { type = "ai", name = "AI" },
    { type = "plain_text", name = "ALLOWED_ORIGINS", text = local.allowed_origins },
    { type = "plain_text", name = "V2_TRANSLATIONS", text = "karoli1908,rk2011,kjv,bsb,sblgnt,wlc,uf,ruf,knb,efo" },
    { type = "plain_text", name = "SEARCH_CACHE_TTL", text = "86400" },
    { type = "plain_text", name = "CROSS_LANG_WEIGHT", text = "0.75" },
    { type = "plain_text", name = "SERMON_MIN_COS", text = "0.65" },
    { type = "plain_text", name = "QDRANT_COLLECTION", text = "bible_bge_m3_1024" },
    { type = "secret_text", name = "QDRANT_URL", text = var.qdrant_url },
    { type = "secret_text", name = "QDRANT_API_KEY", text = var.qdrant_api_key },
  ]

  # Neo4j for /v2/related, /v2/names, /v2/entities (M14). Empty neo4j_url (the default) = no bindings:
  # the graph is "not configured" and those three routes answer 503 like local_api.py with Neo4j down;
  # every other route works as before.
  graph_bindings = var.neo4j_url == "" ? [] : [
    { type = "plain_text", name = "NEO4J_URL", text = var.neo4j_url },
    { type = "plain_text", name = "NEO4J_DB", text = var.neo4j_db },
    { type = "plain_text", name = "NEO4J_USER", text = var.neo4j_user },
    { type = "secret_text", name = "NEO4J_PASSWORD", text = var.neo4j_password },
    # Access service token for the tunnel to the self-hosted Neo4j server (neo4j.tf)
    { type = "secret_text", name = "NEO4J_ACCESS_CLIENT_ID", text = cloudflare_zero_trust_access_service_token.neo4j_worker.client_id },
    { type = "secret_text", name = "NEO4J_ACCESS_CLIENT_SECRET", text = cloudflare_zero_trust_access_service_token.neo4j_worker.client_secret },
  ]
}

resource "cloudflare_workers_script" "staging" {
  account_id         = var.account_id
  script_name        = "rust-api-staging"
  main_module        = "shim.js"
  content_file       = local.main
  content_sha256     = filesha256(local.main)
  compatibility_date = var.compatibility_date

  files = {
    (local.wasm) = { content_file = "${var.dist_dir}/${local.wasm}", content_type = "application/wasm" }
  }

  bindings = concat(local.common_bindings, local.graph_bindings, [
    { type = "plain_text", name = "ENVIRONMENT", text = "staging" },
    { type = "plain_text", name = "GET_CACHE", text = "on" },
    { type = "plain_text", name = "SEARCH_CACHE", text = "off" }, # semantic ranking is validated here
    { type = "plain_text", name = "DATA_VERSION", text = var.data_version_staging },
  ])

  # Workers Logs: per-invocation CPU time (fallback for wrangler tail)
  observability = { enabled = true, head_sampling_rate = 1 }
}

resource "cloudflare_workers_script_subdomain" "staging" {
  account_id  = var.account_id
  script_name = cloudflare_workers_script.staging.script_name
  enabled     = true
}

# PRODUCTION (v1): the live `rust-api-production` Worker, imported and frozen. It keeps serving
# api.nyiregyhazimetodista.hu/* exactly as deployed today; v2 goes live as the separate Worker
# below. `ignore_changes = all` makes Terraform never propose an update to it (the config here
# only documents it: today's bindings are SEARCH_DB, ENVIRONMENT, ALLOWED_ORIGINS);
# `prevent_destroy` blocks any destroy / replace.
resource "cloudflare_workers_script" "production" {
  account_id         = var.account_id
  script_name        = "rust-api-production"
  main_module        = "shim.js"
  content_file       = local.main
  content_sha256     = filesha256(local.main)
  compatibility_date = var.compatibility_date

  files = {
    (local.wasm) = { content_file = "${var.dist_dir}/${local.wasm}", content_type = "application/wasm" }
  }

  bindings = [
    { type = "d1", name = "SEARCH_DB", id = cloudflare_d1_database.search_translations.id },
    { type = "plain_text", name = "ENVIRONMENT", text = "production" },
    { type = "plain_text", name = "ALLOWED_ORIGINS", text = local.allowed_origins },
  ]

  lifecycle {
    prevent_destroy = true
    ignore_changes  = all
  }
}

resource "cloudflare_workers_script_subdomain" "production" {
  account_id  = var.account_id
  script_name = cloudflare_workers_script.production.script_name
  enabled     = var.production_workers_dev

  lifecycle {
    prevent_destroy = true
    ignore_changes  = all
  }
}

resource "cloudflare_workers_route" "production" {
  zone_id = var.zone_id
  pattern = "api.nyiregyhazimetodista.hu/*"
  script  = cloudflare_workers_script.production.script_name

  lifecycle {
    prevent_destroy = true
    ignore_changes  = all
  }
}

# V2 LIVE: a separate Worker for api.nyiregyhazimetodista.hu/v2/* (docs/DEPLOYMENT.md). The more
# specific route wins over the v1 route `/*`, so only /v2 requests reach it; v1 is untouched.
# Same bundle (it also contains v1, which no /v2 path reaches). No prevent_destroy: rolling back
# v2 = destroying this script and its route only.
resource "cloudflare_workers_script" "v2" {
  account_id         = var.account_id
  script_name        = "rust-api-v2"
  main_module        = "shim.js"
  content_file       = local.main
  content_sha256     = filesha256(local.main)
  compatibility_date = var.compatibility_date

  files = {
    (local.wasm) = { content_file = "${var.dist_dir}/${local.wasm}", content_type = "application/wasm" }
  }

  bindings = concat(local.common_bindings, local.graph_bindings, [
    { type = "plain_text", name = "ENVIRONMENT", text = "production" },
    { type = "plain_text", name = "GET_CACHE", text = "on" },
    { type = "plain_text", name = "SEARCH_CACHE", text = "on" },
    { type = "plain_text", name = "DATA_VERSION", text = var.data_version_production },
  ])

  observability = { enabled = true, head_sampling_rate = 1 }
}

# only reachable through the route (workers.dev off)
resource "cloudflare_workers_script_subdomain" "v2" {
  account_id  = var.account_id
  script_name = cloudflare_workers_script.v2.script_name
  enabled     = false
}

resource "cloudflare_workers_route" "v2" {
  zone_id = var.zone_id
  pattern = "api.nyiregyhazimetodista.hu/v2/*"
  script  = cloudflare_workers_script.v2.script_name
}

# M18 (docs/design/mcp-server.md §8): /robots.txt from the v2 bundle (same main(), which also serves v1), so the
# crawl rules ship without redeploying the v1 Worker. Exact path: more specific than /*.
resource "cloudflare_workers_route" "robots" {
  zone_id = var.zone_id
  pattern = "api.nyiregyhazimetodista.hu/robots.txt"
  script  = cloudflare_workers_script.v2.script_name
}

# M11: daily keep-alive search so the Qdrant Free cluster is not suspended (handler lands in M11)
resource "cloudflare_workers_cron_trigger" "staging" {
  count       = var.enable_keepalive_cron ? 1 : 0
  account_id  = var.account_id
  script_name = cloudflare_workers_script.staging.script_name
  schedules   = [{ cron = var.keepalive_cron }]
}

resource "cloudflare_workers_cron_trigger" "v2" {
  count       = var.enable_keepalive_cron ? 1 : 0
  account_id  = var.account_id
  script_name = cloudflare_workers_script.v2.script_name
  schedules   = [{ cron = var.keepalive_cron }]
}
