-- Option B for /v2/words/{strong}/occurrences (plan §3.5, CPU gate 1). Additive columns, filled
-- offline by bible-research/v2db/build_option_b.py:
--   verse_terms.norm        = Python's sum(w * w for w in terms.values()) ** 0.5 (0.0 when empty)
--   strong_index.verse_ids  = JSON int array of the distinct verse ids in `hits`, first-seen order
-- Not applied to the remote D1 (needs the owner's approval: ~45k row writes for the values).
ALTER TABLE verse_terms ADD COLUMN norm REAL;
ALTER TABLE strong_index ADD COLUMN verse_ids TEXT;
