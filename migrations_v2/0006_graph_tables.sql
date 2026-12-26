-- M14: graph-side tables for /v2/entities and /v2/names, precomputed by
-- bible-research/v2db/build_graph_d1.py with local_api's own functions (the graph structure stays in Neo4j):
--   entity_desc  descriptions_for("entity", id) after add_hungarian, as JSON split into parts
--   hu_en        hu_text(en) for entity brief / summary and event titles (en stripped)
--   name_forms   name_forms(trans): per translation ord and folded form, [[entity, n], ...] and the
--                count of the same form not used as a name
CREATE TABLE IF NOT EXISTS entity_desc (id TEXT NOT NULL, part INTEGER NOT NULL, chunk TEXT NOT NULL, PRIMARY KEY (id, part));
CREATE TABLE IF NOT EXISTS hu_en (en TEXT PRIMARY KEY, hu TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS name_forms (ord INTEGER NOT NULL, form TEXT NOT NULL, names TEXT NOT NULL, other INTEGER NOT NULL, PRIMARY KEY (ord, form));
