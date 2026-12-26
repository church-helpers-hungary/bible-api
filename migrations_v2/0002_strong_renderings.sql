-- Precomputed renderings per Strong's number (plan §3.4), built offline by
-- bible-research/v2db/build_renderings.py. id = 1,000,000 + n (G) / 2,000,000 + n (H);
-- rk2011 / bsb hold the JSON [[word, count], ...] exactly as local_api.renderings_of() returns it.
CREATE TABLE IF NOT EXISTS strong_renderings (id INTEGER PRIMARY KEY, rk2011 TEXT, bsb TEXT);
