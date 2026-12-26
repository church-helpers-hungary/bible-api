# Cloudflare resources of the Bible API (v1 + v2): D1 databases and the Rust Worker for staging and
# the v1 production Worker (frozen) and rust-api-v2. Terraform >= 1.7 or OpenTofu >= 1.7.
#
# Provider: cloudflare ~> 5.29. The ~> 4.50 pin in bible-research/infra cannot express this Worker:
# v4 has no AI binding and uploads Wasm only for service-worker syntax, while this Worker is an ES
# module (shim.js) importing a .wasm module; v5's cloudflare_workers_script takes extra modules in
# `files` and all bindings in one `bindings` list.
terraform {
  required_version = ">= 1.7"

  required_providers {
    cloudflare = {
      source  = "cloudflare/cloudflare"
      version = "~> 5.29"
    }
  }
}

# API token from the environment: export CLOUDFLARE_API_TOKEN=... (never in a file here).
# Permissions: Account > Workers Scripts:Edit, D1:Edit; Zone (nyiregyhazimetodista.hu) > Workers Routes:Edit.
provider "cloudflare" {}
