CREATE TABLE kv (
  k TEXT PRIMARY KEY,
  v TEXT NOT NULL
);

CREATE TABLE sessions (
  token_hash TEXT PRIMARY KEY,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
);

CREATE TABLE login_failures (
  ip TEXT NOT NULL,
  at INTEGER NOT NULL
);
CREATE INDEX login_failures_at ON login_failures(at);

CREATE TABLE oauth_states (
  state TEXT PRIMARY KEY,
  provider TEXT NOT NULL,
  verifier TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE accounts (
  id INTEGER PRIMARY KEY,
  platform TEXT NOT NULL,              -- youtube | facebook | tiktok
  external_id TEXT NOT NULL,           -- channel id / page id / open_id
  name TEXT NOT NULL,
  username TEXT,
  avatar_url TEXT,
  access_token_enc BLOB,
  refresh_token_enc BLOB,
  user_token_enc BLOB,                 -- facebook: long-lived user token
  expires_at INTEGER,
  refresh_expires_at INTEGER,
  scopes TEXT,
  status TEXT NOT NULL DEFAULT 'ok',   -- ok | needs_reauth
  status_detail TEXT,
  disabled INTEGER NOT NULL DEFAULT 0,
  meta_json TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE(platform, external_id)
);

CREATE TABLE media (
  id TEXT PRIMARY KEY,
  filename TEXT NOT NULL,
  path TEXT NOT NULL,
  size INTEGER NOT NULL,
  mime TEXT,
  kind TEXT NOT NULL DEFAULT 'video',  -- video | image
  sha256 TEXT,
  duration REAL,
  width INTEGER,
  height INTEGER,
  thumb_path TEXT,
  state TEXT NOT NULL,                 -- uploading | ready | failed
  error TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX media_created ON media(created_at);

CREATE TABLE posts (
  id INTEGER PRIMARY KEY,
  media_id TEXT REFERENCES media(id) ON DELETE SET NULL,
  thumbnail_media_id TEXT REFERENCES media(id) ON DELETE SET NULL,
  title TEXT NOT NULL DEFAULT '',
  caption TEXT NOT NULL DEFAULT '',
  scheduled_at INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE post_targets (
  id INTEGER PRIMARY KEY,
  post_id INTEGER NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  title TEXT,
  caption TEXT,
  settings_json TEXT NOT NULL DEFAULT '{}',
  state TEXT NOT NULL,                 -- draft | scheduled | uploading | publishing | processing | published | inbox_sent | failed | unknown | canceled
  run_at INTEGER,
  attempt INTEGER NOT NULL DEFAULT 0,
  next_retry_at INTEGER,
  session_json TEXT,
  progress_bytes INTEGER NOT NULL DEFAULT 0,
  external_id TEXT,
  external_url TEXT,
  last_error TEXT,
  published_at INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX post_targets_due ON post_targets(state, run_at);

CREATE TABLE attempts (
  id INTEGER PRIMARY KEY,
  target_id INTEGER NOT NULL REFERENCES post_targets(id) ON DELETE CASCADE,
  started_at INTEGER NOT NULL,
  ended_at INTEGER,
  step TEXT,
  outcome TEXT,
  http_status INTEGER,
  raw_error TEXT
);
