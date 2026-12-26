# Neo4j for the v2 graph routes, self-hosted (docker compose: neo4j + cloudflared). No port is open:
# cloudflared dials out to this tunnel, and the hostname reaches only the Query API.
# Cloudflare Access lets through only requests carrying the Worker's service token
# (CF-Access-Client-Id / CF-Access-Client-Secret); Neo4j's own Basic auth stays on top of that.
#
# The cloudflared run token is the sensitive output `neo4j_tunnel_token` (goes into the container's
# environment file, never into the repo). Needs a token with Account > Cloudflare Tunnel:Edit,
# Access: Apps and Policies:Edit, Access: Service Tokens:Edit, Zone > DNS:Edit (the beta token).

locals {
  neo4j_hostname = "neo4j.nyiregyhazimetodista.hu"
}

resource "cloudflare_zero_trust_tunnel_cloudflared" "neo4j" {
  account_id = var.account_id
  name       = "bible-neo4j"
  config_src = "cloudflare"
}

data "cloudflare_zero_trust_tunnel_cloudflared_token" "neo4j" {
  account_id = var.account_id
  tunnel_id  = cloudflare_zero_trust_tunnel_cloudflared.neo4j.id
}

resource "cloudflare_zero_trust_tunnel_cloudflared_config" "neo4j" {
  account_id = var.account_id
  tunnel_id  = cloudflare_zero_trust_tunnel_cloudflared.neo4j.id
  config = {
    ingress = [
      # only the Query API; the browser UI and everything else answer 404
      { hostname = local.neo4j_hostname, path = "^/db/neo4j/query/v2$", service = "http://neo4j:7474" },
      { service = "http_status:404" },
    ]
  }
}

resource "cloudflare_zero_trust_access_service_token" "neo4j_worker" {
  account_id = var.account_id
  name       = "rust-api-v2 -> neo4j"
  duration   = "8760h"
}

resource "cloudflare_zero_trust_access_policy" "neo4j" {
  account_id = var.account_id
  name       = "Bible API Worker service token"
  decision   = "non_identity"
  include    = [{ service_token = { token_id = cloudflare_zero_trust_access_service_token.neo4j_worker.id } }]
}

resource "cloudflare_zero_trust_access_application" "neo4j" {
  account_id           = var.account_id
  name                 = "Bible Neo4j (the self-hosted Neo4j server)"
  type                 = "self_hosted"
  domain               = local.neo4j_hostname
  destinations         = [{ type = "public", uri = local.neo4j_hostname }]
  session_duration     = "24h"
  app_launcher_visible = false
  policies             = [{ id = cloudflare_zero_trust_access_policy.neo4j.id, precedence = 1 }]
}

# Created after Access protects the host, so the tunnel is never reachable without the token.
resource "cloudflare_dns_record" "neo4j" {
  zone_id = var.zone_id
  name    = local.neo4j_hostname
  type    = "CNAME"
  content = "${cloudflare_zero_trust_tunnel_cloudflared.neo4j.id}.cfargotunnel.com"
  proxied = true
  ttl     = 1
  comment = "Cloudflare Tunnel to Neo4j on the home Proxmox the self-hosted Neo4j server (infra/neo4j.tf)"

  depends_on = [cloudflare_zero_trust_access_application.neo4j]
}

output "neo4j_tunnel_token" {
  value     = data.cloudflare_zero_trust_tunnel_cloudflared_token.neo4j.token
  sensitive = true
}

output "neo4j_access_client_id" {
  value = cloudflare_zero_trust_access_service_token.neo4j_worker.client_id
}

output "neo4j_access_client_secret" {
  value     = cloudflare_zero_trust_access_service_token.neo4j_worker.client_secret
  sensitive = true
}
