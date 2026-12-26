-- Keyword leg of the hybrid search (BM25 next to bge-m3), bible-research/v2db/build_verse_fts.py.
-- Contentless FTS5 over the verse text of rk2011 (hu) and bsb (en); rowid = verses.id, so a query
-- keeps to one translation with a rowid range. Filled from `verses` (scripts/v2_remote_load_sql.py --set m16).
CREATE VIRTUAL TABLE IF NOT EXISTS verse_fts USING fts5(text, content='', tokenize='unicode61 remove_diacritics 2');
