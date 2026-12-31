-- 0003: 每日额度拆分为 总流量（上行+下行）/ 上行 / 下行 三个独立可选维度
-- 旧数据：原 daily_limit_bytes 视为总流量额度，上行/下行限额为 NULL（不限）

CREATE TABLE quota_limits_new (
  scope_type            TEXT NOT NULL CHECK (scope_type IN ('global','account','task')),
  scope_id              TEXT NOT NULL DEFAULT '',
  daily_limit_bytes     INTEGER,                -- 总流量（上行+下载）限额，NULL = 不限
  upload_limit_bytes    INTEGER,                -- 上行限额，NULL = 不限
  download_limit_bytes  INTEGER,                -- 下行限额，NULL = 不限
  enabled               INTEGER NOT NULL DEFAULT 1,
  PRIMARY KEY (scope_type, scope_id)
);

INSERT INTO quota_limits_new (scope_type, scope_id, daily_limit_bytes, upload_limit_bytes, download_limit_bytes, enabled)
SELECT scope_type, scope_id, daily_limit_bytes, NULL, NULL, enabled FROM quota_limits;

DROP TABLE quota_limits;
ALTER TABLE quota_limits_new RENAME TO quota_limits;
