-- M13: person / place names per verse for the `entity` field on words (local_api.mark_names).
-- Filled offline by bible-research/v2db/build_names.py from the graph (Neo4j):
--   id    verse id (book_ord * 10^6 + chapter * 10^3 + verse)
--   names JSON {strong: [entity_id, name prefix]} (prefix = fold(name_hu) without spaces, 4 chars)
CREATE TABLE IF NOT EXISTS verse_names (id INTEGER PRIMARY KEY, names TEXT);
