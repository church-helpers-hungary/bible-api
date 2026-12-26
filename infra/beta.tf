# Beta frontend on https://beta.nyiregyhazimetodista.hu (docs/DEPLOYMENT.md): public since 2026-11-17
# (the Access login and its email policy were removed), kept out of search engines by
# beta_worker.js (robots.txt disallows all, every response has X-Robots-Tag: noindex).
# The API (api.nyiregyhazimetodista.hu/v2) is public as well.

locals {
  beta_hostname = "beta.nyiregyhazimetodista.hu"
}

resource "cloudflare_workers_script" "beta" {
  account_id         = var.account_id
  script_name        = "bible-beta"
  main_module        = "beta_worker.js"
  content_file       = "${path.module}/beta_worker.js"
  content_sha256     = filesha256("${path.module}/beta_worker.js")
  compatibility_date = var.compatibility_date

  assets = {
    directory = var.beta_build_dir
    config = {
      not_found_handling = "single-page-application"
      html_handling      = "auto-trailing-slash"
      run_worker_first   = true # every response passes the Worker and gets the noindex header
    }
  }

  bindings = [{ type = "assets", name = "ASSETS" }]
}

# workers.dev off: one public address only
resource "cloudflare_workers_script_subdomain" "beta" {
  account_id  = var.account_id
  script_name = cloudflare_workers_script.beta.script_name
  enabled     = false
}

# Creates the proxied DNS record and certificate for the hostname.
resource "cloudflare_workers_custom_domain" "beta" {
  account_id = var.account_id
  zone_id    = var.zone_id
  hostname   = local.beta_hostname
  service    = cloudflare_workers_script.beta.script_name
}

# Cloudflare's "managed robots.txt" (zone-wide) prepended "User-agent: * / Allow: /" to beta's
# robots.txt, which overrode its Disallow. Off for the whole zone since 2026-11-17; only this
# attribute is set, the zone's other bot settings stay as they are.
resource "cloudflare_bot_management" "zone" {
  zone_id               = var.zone_id
  is_robots_txt_managed = false
}
