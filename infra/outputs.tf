output "bible_v2_id" {
  value = cloudflare_d1_database.bible_v2.id
}

output "search_translations_id" {
  value = cloudflare_d1_database.search_translations.id
}

output "wasm_module" {
  description = "Bundle module uploaded with the scripts"
  value       = local.wasm
}

output "v2_url" {
  value = "https://api.nyiregyhazimetodista.hu/v2/"
}
