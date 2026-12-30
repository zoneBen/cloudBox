-- cloudBox 初始 schema（只追加，不修改已发布迁移）

CREATE TABLE accounts (
  id            TEXT PRIMARY KEY,
  name          TEXT NOT NULL UNIQUE,
  protocol      TEXT NOT NULL CHECK (protocol IN ('webdav','ftp','ftps','sftp')),
  host          TEXT NOT NULL,
  port          INTEGER NOT NULL,
  username      TEXT NOT NULL,
  root_path     TEXT NOT NULL DEFAULT '/',
  options_json  TEXT NOT NULL DEFAULT '{}',
  enabled       INTEGER NOT NULL DEFAULT 1,
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL
);

CREATE TABLE secrets (
  secret_ref   TEXT PRIMARY KEY,
  nonce        BLOB NOT NULL,
  ciphertext   BLOB NOT NULL,
  updated_at   INTEGER NOT NULL
);

CREATE TABLE sync_tasks (
  id                    TEXT PRIMARY KEY,
  name                  TEXT NOT NULL UNIQUE,
  account_id            TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
  local_path            TEXT NOT NULL,
  remote_path           TEXT NOT NULL DEFAULT '',
  mode                  TEXT NOT NULL CHECK (mode IN ('two_way','local_to_remote','remote_to_local')),
  conflict_policy       TEXT NOT NULL DEFAULT 'keep_both',
  on_local_delete       TEXT NOT NULL DEFAULT 'trash' CHECK (on_local_delete IN ('keep','delete','trash')),
  on_remote_delete      TEXT NOT NULL DEFAULT 'trash' CHECK (on_remote_delete IN ('keep','delete','trash')),
  trash_retention_days  INTEGER NOT NULL DEFAULT 30,
  trash_max_bytes       INTEGER,
  filters_json          TEXT NOT NULL DEFAULT '{}',
  schedule_json         TEXT NOT NULL DEFAULT '{"kind":"manual"}',
  max_delete_ratio      REAL NOT NULL DEFAULT 0.2,
  max_delete_count      INTEGER NOT NULL DEFAULT 100,
  enabled               INTEGER NOT NULL DEFAULT 1,
  created_at            INTEGER NOT NULL,
  updated_at            INTEGER NOT NULL
);

CREATE TABLE sync_entries (
  task_id           TEXT NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
  rel_path          TEXT NOT NULL,
  kind              TEXT NOT NULL CHECK (kind IN ('file','dir')),
  local_size        INTEGER,
  local_mtime_ms    INTEGER,
  local_hash        TEXT,
  remote_size       INTEGER,
  remote_mtime_ms   INTEGER,
  remote_etag       TEXT,
  remote_hash       TEXT,
  last_synced_at    INTEGER NOT NULL,
  tombstone         TEXT CHECK (tombstone IN ('local_deleted_kept','remote_deleted_kept')),
  PRIMARY KEY (task_id, rel_path)
);

CREATE TABLE sync_runs (
  id            TEXT PRIMARY KEY,
  task_id       TEXT NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
  trigger       TEXT NOT NULL CHECK (trigger IN ('manual','schedule','auto_resume','startup')),
  state         TEXT NOT NULL,
  plan_only     INTEGER NOT NULL DEFAULT 0,
  stats_json    TEXT NOT NULL DEFAULT '{}',
  error         TEXT,
  paused_reason TEXT,
  auto_resume   INTEGER NOT NULL DEFAULT 1,
  started_at    INTEGER NOT NULL,
  finished_at   INTEGER
);
CREATE INDEX idx_runs_task ON sync_runs(task_id, started_at DESC);
CREATE INDEX idx_runs_state ON sync_runs(state);

CREATE TABLE sync_actions (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id      TEXT NOT NULL REFERENCES sync_runs(id) ON DELETE CASCADE,
  seq         INTEGER NOT NULL,
  rel_path    TEXT NOT NULL,
  kind        TEXT NOT NULL,
  state       TEXT NOT NULL DEFAULT 'pending',
  bytes_total INTEGER,
  bytes_done  INTEGER NOT NULL DEFAULT 0,
  detail_json TEXT,
  error       TEXT,
  updated_at  INTEGER NOT NULL
);
CREATE INDEX idx_actions_run ON sync_actions(run_id, seq);

CREATE TABLE transfer_checkpoints (
  task_id     TEXT NOT NULL,
  rel_path    TEXT NOT NULL,
  direction   TEXT NOT NULL CHECK (direction IN ('upload','download')),
  offset      INTEGER NOT NULL,
  total_size  INTEGER NOT NULL,
  part_path   TEXT NOT NULL,
  source_fp   TEXT NOT NULL,
  day_key     TEXT NOT NULL,
  created_at  INTEGER NOT NULL,
  updated_at  INTEGER NOT NULL,
  PRIMARY KEY (task_id, rel_path, direction)
);

CREATE TABLE conflicts (
  id           TEXT PRIMARY KEY,
  task_id      TEXT NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
  run_id       TEXT,
  rel_path     TEXT NOT NULL,
  local_json   TEXT NOT NULL,
  remote_json  TEXT NOT NULL,
  reason       TEXT NOT NULL,
  state        TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open','resolved')),
  resolution   TEXT,
  detected_at  INTEGER NOT NULL,
  resolved_at  INTEGER
);
CREATE INDEX idx_conflicts_task ON conflicts(task_id, state);

CREATE TABLE trash_entries (
  id                TEXT PRIMARY KEY,
  task_id           TEXT NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
  side              TEXT NOT NULL CHECK (side IN ('local','remote')),
  trash_id          TEXT NOT NULL,
  original_rel_path TEXT NOT NULL,
  kind              TEXT NOT NULL CHECK (kind IN ('file','dir')),
  origin            TEXT NOT NULL CHECK (origin IN ('local_delete','remote_delete','manual')),
  size_bytes        INTEGER NOT NULL DEFAULT 0,
  sha256            TEXT,
  meta_json         TEXT NOT NULL DEFAULT '{}',
  state             TEXT NOT NULL DEFAULT 'present' CHECK (state IN ('present','restored','purged')),
  deleted_at        INTEGER NOT NULL,
  resolved_at       INTEGER
);
CREATE INDEX idx_trash_task ON trash_entries(task_id, side, state, deleted_at);

CREATE TABLE quota_limits (
  scope_type         TEXT NOT NULL CHECK (scope_type IN ('global','account','task')),
  scope_id           TEXT NOT NULL DEFAULT '',
  daily_limit_bytes  INTEGER NOT NULL,
  enabled            INTEGER NOT NULL DEFAULT 1,
  PRIMARY KEY (scope_type, scope_id)
);

CREATE TABLE traffic_usage (
  day_key     TEXT NOT NULL,
  scope_type  TEXT NOT NULL,
  scope_id    TEXT NOT NULL,
  direction   TEXT NOT NULL CHECK (direction IN ('upload','download')),
  bytes       INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (day_key, scope_type, scope_id, direction)
);

CREATE TABLE quota_adjustments (
  id           TEXT PRIMARY KEY,
  day_key      TEXT NOT NULL,
  scope_type   TEXT NOT NULL,
  scope_id     TEXT NOT NULL DEFAULT '',
  extra_bytes  INTEGER NOT NULL,
  reason       TEXT,
  created_at   INTEGER NOT NULL
);
CREATE INDEX idx_adjust_day ON quota_adjustments(day_key, scope_type, scope_id);

CREATE TABLE rate_limits (
  scope_type   TEXT NOT NULL CHECK (scope_type IN ('global','account')),
  scope_id     TEXT NOT NULL DEFAULT '',
  upload_bps   INTEGER,
  download_bps INTEGER,
  PRIMARY KEY (scope_type, scope_id)
);

CREATE TABLE settings (
  key         TEXT PRIMARY KEY,
  value_json  TEXT NOT NULL,
  updated_at  INTEGER NOT NULL
);
