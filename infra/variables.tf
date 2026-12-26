variable "account_id" {
  description = "Cloudflare account id"
  type        = string
}

variable "zone_id" {
  description = "Zone id of nyiregyhazimetodista.hu (for the production route)"
  type        = string
}

variable "production_route_id" {
  description = "Id of the existing route api.nyiregyhazimetodista.hu/* (runbook step A2 shows how to find it)"
  type        = string
}

variable "qdrant_url" {
  description = "Qdrant Cloud cluster URL, no trailing slash (secret binding QDRANT_URL)"
  type        = string
  sensitive   = true
}

variable "qdrant_api_key" {
  description = "Qdrant Cloud API key (secret binding QDRANT_API_KEY)"
  type        = string
  sensitive   = true
}

variable "neo4j_url" {
  description = "Neo4j HTTP endpoint for the Query API, e.g. https://<id>.databases.neo4j.io (var NEO4J_URL). Empty = graph not configured"
  type        = string
  default     = ""
}

variable "neo4j_db" {
  description = "Neo4j database name (var NEO4J_DB)"
  type        = string
  default     = "neo4j"
}

variable "neo4j_user" {
  description = "Neo4j user (var NEO4J_USER)"
  type        = string
  default     = "neo4j"
}

variable "neo4j_password" {
  description = "Neo4j password (secret binding NEO4J_PASSWORD); required when neo4j_url is set"
  type        = string
  default     = ""
  sensitive   = true
  validation {
    condition     = var.neo4j_url == "" || var.neo4j_password != ""
    error_message = "neo4j_password is required when neo4j_url is set."
  }
}

variable "dist_dir" {
  description = "Bundle from ./build.sh: shim.js + <hash>-index_bg.wasm"
  type        = string
  default     = "dist"
}

variable "compatibility_date" {
  type    = string
  default = "2026-11-14"
}

variable "data_version_staging" {
  description = "DATA_VERSION (cache key part): bump after every D1 load or Qdrant re-upload"
  type        = string
  default     = "2026-11-14"
}

variable "data_version_production" {
  description = "DATA_VERSION of rust-api-v2 (live /v2): bump after every D1 load or Qdrant re-upload"
  type        = string
  default     = "2026-11-14"
}

variable "production_workers_dev" {
  description = "Keep production on *.workers.dev as today (wrangler.toml workers_dev = true); check before the first apply"
  type        = bool
  default     = true
}

variable "enable_keepalive_cron" {
  description = "M11: daily Qdrant keep-alive cron (the scheduled handler is still a no-op until M11)"
  type        = bool
  default     = false
}

variable "keepalive_cron" {
  type    = string
  default = "17 3 * * *"
}

variable "beta_emails" {
  description = "Email addresses allowed into beta.nyiregyhazimetodista.hu (Access policy). Only in terraform.tfvars, never committed."
  type        = list(string)
  sensitive   = true
}

variable "beta_build_dir" {
  description = "Static build of the frontend from ./build_beta.sh"
  type        = string
  default     = "beta_dist"
}
