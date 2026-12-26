#!/bin/bash
# Adopt the resources that already exist (runbook step A3). `terraform import` only writes the
# local state; nothing remote changes. Reads terraform.tfvars for the other variables.
#   ACCOUNT_ID=... ZONE_ID=... ROUTE_ID=... ./import.sh            (TF=tofu ./import.sh for OpenTofu)
set -euo pipefail
cd "$(dirname "$0")"
TF="${TF:-terraform}"
: "${ACCOUNT_ID:?}" "${ZONE_ID:?}" "${ROUTE_ID:?}"
$TF import cloudflare_d1_database.search_translations "$ACCOUNT_ID/106a5169-cdfd-4c9e-96df-3a8bd5d1f2f2"
$TF import cloudflare_d1_database.bible_v2 "$ACCOUNT_ID/cfa906b8-7369-4295-869e-54d66a343224"
$TF import cloudflare_workers_script.production "$ACCOUNT_ID/rust-api-production"
$TF import cloudflare_workers_script_subdomain.production "$ACCOUNT_ID/rust-api-production"
$TF import cloudflare_workers_route.production "$ZONE_ID/$ROUTE_ID"
$TF state list
