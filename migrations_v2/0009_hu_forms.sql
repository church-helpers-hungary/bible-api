-- Word forms of the Hungarian Bibles (2026-11-18), bible-research/v2db/build_hu_forms.py: folded form ->
-- the spelling the Bibles use most ("testverei" -> "testvérei"); sure = 1 when that spelling may replace
-- an accent-less query word. The Worker restores a query's accents before embedding it and takes no
-- word of the texts for a mistyped name. Filled by scripts/v2_remote_load_sql.py --set m17.
CREATE TABLE IF NOT EXISTS hu_forms (form TEXT PRIMARY KEY, word TEXT NOT NULL, sure INTEGER NOT NULL);
