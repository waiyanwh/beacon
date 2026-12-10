CREATE TABLE api_keys (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  key_hash TEXT NOT NULL UNIQUE,
  prefix TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  last_used_at INTEGER
);
-- Latest numbers for each published post on each channel.
CREATE TABLE post_metrics (
  target_id INTEGER PRIMARY KEY REFERENCES post_targets(id) ON DELETE CASCADE,
  views INTEGER, likes INTEGER, comments INTEGER, shares INTEGER,
  extra_json TEXT NOT NULL DEFAULT '{}',
  error TEXT,
  updated_at INTEGER NOT NULL
);
-- One row per channel per day, for growth charts.
CREATE TABLE channel_metrics (
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  day TEXT NOT NULL,
  followers INTEGER, total_views INTEGER, media_count INTEGER,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (account_id, day)
);
