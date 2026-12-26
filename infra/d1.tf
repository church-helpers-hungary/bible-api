# Both databases exist and hold the data: imported (imports.tf), never created or replaced here.
# "When a D1 Database is replaced all the data is lost" (provider docs): prevent_destroy makes any
# plan that would destroy or replace them fail.

resource "cloudflare_d1_database" "search_translations" {
  account_id = var.account_id
  name       = "search_translations"

  lifecycle {
    prevent_destroy = true
    ignore_changes  = all # managed only for its id; computed fields (num_tables, file_size, version) drift
  }
}

resource "cloudflare_d1_database" "bible_v2" {
  account_id = var.account_id
  name       = "bible_v2"

  lifecycle {
    prevent_destroy = true
    ignore_changes  = all # managed only for its id; computed fields (num_tables, file_size, version) drift
  }
}
