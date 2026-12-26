-- M13: Hungarian parts of /v2/words/{strong}, precomputed by bible-research/v2db/build_word_hu.py
-- with local_api's own functions:
--   id             Strong id (G: 1,000,000 + n, H: 2,000,000 + n)
--   gloss_mt       hu_text(gloss_en): gloss_hu fallback when the lexicon has none
--   definition_hu  format_definition(hu_text(def_en) or "")
--   descriptions   JSON of descriptions_for("word", strong) after add_hungarian
CREATE TABLE IF NOT EXISTS word_hu (id INTEGER PRIMARY KEY, gloss_mt TEXT, definition_hu TEXT, descriptions TEXT);
