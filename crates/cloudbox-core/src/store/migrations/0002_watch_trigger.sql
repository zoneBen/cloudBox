-- 0002: sync_runs.trigger 允许 'watch'（实时监听触发）；SQLite 无法修改 CHECK，重建表（迁移期间 foreign_keys=OFF）

CREATE TABLE sync_runs_new (
  id            TEXT PRIMARY KEY,
  task_id       TEXT NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
  trigger       TEXT NOT NULL CHECK (trigger IN ('manual','schedule','watch','auto_resume','startup')),
  state         TEXT NOT NULL,
  plan_only     INTEGER NOT NULL DEFAULT 0,
  stats_json    TEXT NOT NULL DEFAULT '{}',
  error         TEXT,
  paused_reason TEXT,
  auto_resume   INTEGER NOT NULL DEFAULT 1,
  started_at    INTEGER NOT NULL,
  finished_at   INTEGER
);

INSERT INTO sync_runs_new (id, task_id, trigger, state, plan_only, stats_json, error, paused_reason, auto_resume, started_at, finished_at)
SELECT id, task_id, trigger, state, plan_only, stats_json, error, paused_reason, auto_resume, started_at, finished_at FROM sync_runs;

DROP TABLE sync_runs;
ALTER TABLE sync_runs_new RENAME TO sync_runs;

CREATE INDEX idx_runs_task ON sync_runs(task_id, started_at DESC);
CREATE INDEX idx_runs_state ON sync_runs(state);
