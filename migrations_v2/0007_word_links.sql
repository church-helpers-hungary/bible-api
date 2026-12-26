-- Old and New Testament words joined through the Septuagint, precomputed by
-- bible-research/v2db/build_word_links.py from Abbott-Smith's "[in LXX for ...]" lists:
--   id     Strong id (G: 1,000,000 + n, H: 2,000,000 + n)
--   links  JSON [{strong, lemma, translit, gloss_hu, gloss_en, occurrences, uncertain}], both directions
CREATE TABLE IF NOT EXISTS word_links (id INTEGER PRIMARY KEY, links TEXT);
