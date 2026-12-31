// 与 Rust DTO（cloudbox-core::dto / domain，#[serde(rename_all = "camelCase")]）一一对应。

export type Protocol = "webdav" | "ftp" | "ftps" | "sftp";
export type SyncMode = "two_way" | "local_to_remote" | "remote_to_local";
export type ConflictPolicy = "keep_both" | "newer_wins" | "local_wins" | "remote_wins" | "ask";
export type DeletePolicy = "keep" | "delete" | "trash";
export type EntryKind = "file" | "dir";
export type RunState =
  | "queued"
  | "scanning"
  | "planning"
  | "running"
  | "paused_quota"
  | "paused_user"
  | "paused_safety"
  | "paused_error"
  | "completed"
  | "cancelled"
  | "failed";
export type ActionKind =
  | "upload"
  | "download"
  | "delete_local"
  | "delete_remote"
  | "trash_local"
  | "trash_remote"
  | "mkdir_local"
  | "mkdir_remote"
  | "conflict"
  | "skip";
export type ActionState = "pending" | "running" | "done" | "failed" | "paused" | "skipped";
export type TrashSide = "local" | "remote";
export type TrashOrigin = "local_delete" | "remote_delete" | "manual";
export type Trigger = "manual" | "schedule" | "watch" | "auto_resume" | "startup";
export type QuotaScope = "global" | "account" | "task";
export type ConflictResolution = "local" | "remote" | "keep_both";
export type RestoreConflict = "rename" | "overwrite" | "fail";

export interface WebDavOptions {
  auth: string;
  scheme: string;
  verifyTls: boolean;
  caCertPath: string | null;
}
export interface FtpOptions {
  tls: string;
  verifyTls: boolean;
  passive: boolean;
  encoding: string;
}
export interface SftpOptions {
  hostKeyPolicy: string;
  knownHostsPath: string | null;
  keyPath: string | null;
}
export interface AccountOptions {
  concurrency: number;
  connectTimeoutSecs: number;
  ioTimeoutSecs: number;
  webdav: WebDavOptions;
  ftp: FtpOptions;
  sftp: SftpOptions;
}

export interface AccountDto {
  id: string;
  name: string;
  protocol: Protocol;
  host: string;
  port: number;
  username: string;
  rootPath: string;
  options: AccountOptions;
  enabled: boolean;
  hasPassword: boolean;
  hasKeyPassphrase: boolean;
  createdAt: number;
  updatedAt: number;
}

export interface AccountInput {
  name: string;
  protocol: Protocol;
  host: string;
  port: number;
  username: string;
  password?: string | null;
  keyPassphrase?: string | null;
  rootPath?: string | null;
  options?: AccountOptions | null;
  enabled?: boolean | null;
}

export type AccountUpdate = Partial<Omit<AccountInput, "protocol">> & { protocol?: Protocol };

export interface Capabilities {
  uploadResume: "append" | "none";
  downloadResume: boolean;
  atomicRename: boolean;
  serverSideMove: boolean;
  mtimePrecisionMs: number;
  etagStrong: boolean;
  maxConnections: number;
}
export interface ProbeResult {
  server: string;
  rootExists: boolean;
  capabilities: Capabilities;
}

export interface FilterConfig {
  include: string[];
  exclude: string[];
  syncEmptyDirs: boolean;
  followSymlinks: boolean;
  maxFileBytes: number | null;
  verifyContent: boolean;
}
export type Schedule =
  | { kind: "manual" }
  | { kind: "interval"; minutes: number }
  | { kind: "daily"; time: string }
  | { kind: "watch" };

export interface SyncTaskDto {
  id: string;
  name: string;
  accountId: string;
  accountName: string | null;
  localPath: string;
  remotePath: string;
  mode: SyncMode;
  conflictPolicy: ConflictPolicy;
  onLocalDelete: DeletePolicy;
  onRemoteDelete: DeletePolicy;
  trashRetentionDays: number;
  trashMaxBytes: number | null;
  filters: FilterConfig;
  schedule: Schedule;
  maxDeleteRatio: number;
  maxDeleteCount: number;
  enabled: boolean;
  createdAt: number;
  updatedAt: number;
}

export interface TaskInput {
  name: string;
  accountId: string;
  localPath: string;
  remotePath?: string | null;
  mode?: SyncMode | null;
  conflictPolicy?: ConflictPolicy | null;
  onLocalDelete?: DeletePolicy | null;
  onRemoteDelete?: DeletePolicy | null;
  trashRetentionDays?: number | null;
  trashMaxBytes?: number | null;
  filters?: FilterConfig | null;
  schedule?: Schedule | null;
  maxDeleteRatio?: number | null;
  maxDeleteCount?: number | null;
  enabled?: boolean | null;
}
export type TaskUpdate = Partial<TaskInput>;

export interface RunStats {
  upload: number;
  download: number;
  delete: number;
  trash: number;
  mkdir: number;
  skip: number;
  conflict: number;
  failed: number;
  bytesUp: number;
  bytesDown: number;
  filesSeenLocal: number;
  filesSeenRemote: number;
  durationMs: number;
}
export interface RunDto {
  id: string;
  taskId: string;
  trigger: Trigger;
  state: RunState;
  planOnly: boolean;
  stats: RunStats;
  error: string | null;
  pausedReason: Record<string, unknown> | null;
  autoResume: boolean;
  startedAt: number;
  finishedAt: number | null;
}
export interface ActionDto {
  id: number;
  runId: string;
  seq: number;
  relPath: string;
  kind: ActionKind;
  state: ActionState;
  bytesTotal: number | null;
  bytesDone: number;
  detail: Record<string, unknown> | null;
  error: string | null;
  updatedAt: number;
}
export interface PlannedActionDto {
  relPath: string;
  kind: ActionKind;
  bytesTotal: number | null;
  detail: Record<string, unknown> | null;
}
export interface ScanPreviewDto {
  actions: PlannedActionDto[];
  counts: Record<string, number>;
  total: number;
  deleteLike: number;
  requiresDeleteConfirmation: boolean;
}
export interface ProgressDto {
  totalActions: number;
  doneActions: number;
  bytesTotal: number;
  bytesDone: number;
  currentRelPath: string | null;
}
export interface TaskStatusDto {
  taskId: string;
  state: string;
  run: RunDto | null;
  lastRun: RunDto | null;
  progress: ProgressDto;
}

export interface ConflictDto {
  id: string;
  taskId: string;
  runId: string | null;
  relPath: string;
  local: unknown;
  remote: unknown;
  reason: string;
  state: "open" | "resolved";
  resolution: string | null;
  detectedAt: number;
  resolvedAt: number | null;
}

export interface TrashEntryDto {
  id: string;
  taskId: string;
  side: TrashSide;
  trashId: string;
  originalRelPath: string;
  kind: EntryKind;
  origin: TrashOrigin;
  sizeBytes: number;
  state: "present" | "restored" | "purged";
  deletedAt: number;
  resolvedAt: number | null;
  expiresAt: number | null;
}
export interface RestoreResultDto {
  entry: TrashEntryDto;
  restoredPath: string;
}
export interface PurgeSummaryDto {
  purged: number;
  freedBytes: number;
}

export interface QuotaScopeStatus {
  scopeType: QuotaScope;
  scopeId: string;
  /** 总流量（上行+下行）限额；null = 不限 */
  limit: number | null;
  /** 上行限额；null = 不限 */
  uploadLimit: number | null;
  /** 下行限额；null = 不限 */
  downloadLimit: number | null;
  adjusted: number;
  usedUpload: number;
  usedDownload: number;
  used: number;
  /** 总流量剩余；null = 未设总流量限额 */
  remaining: number | null;
  uploadRemaining: number | null;
  downloadRemaining: number | null;
}
export interface QuotaStatusDto {
  dayKey: string;
  tz: string;
  resetHour: number;
  scopes: QuotaScopeStatus[];
}
export interface DailyUsageDto {
  dayKey: string;
  scopeType: QuotaScope;
  scopeId: string;
  upload: number;
  download: number;
}
export interface QuotaAdjustmentDto {
  id: string;
  dayKey: string;
  scopeType: QuotaScope;
  scopeId: string;
  extraBytes: number;
  reason: string | null;
  createdAt: number;
}
export interface QuotaLimitInput {
  scopeType: QuotaScope;
  scopeId: string;
  /** 总流量（上行+下行）限额；null = 不限 */
  dailyLimitBytes: number | null;
  /** 上行限额；null = 不限 */
  uploadLimitBytes: number | null;
  /** 下行限额；null = 不限 */
  downloadLimitBytes: number | null;
}
export interface AdjustmentInput {
  dayKey?: string | null;
  scopeType: QuotaScope;
  scopeId: string;
  extraBytes: number;
  reason?: string | null;
}
export interface RateLimitDto {
  scopeType: QuotaScope;
  scopeId: string;
  uploadBps: number | null;
  downloadBps: number | null;
}
export interface RateLimitInput {
  scopeType: QuotaScope;
  scopeId: string;
  uploadBps: number | null;
  downloadBps: number | null;
}

export interface SettingsDto {
  quotaTimezone: string;
  quotaResetHour: number;
  trashDirName: string;
  partDirName: string;
  maxWorkers: number;
  retryMax: number;
  logLevel: string;
  dataDir: string;
  trashRetentionDaysDefault: number;
  serverBind: string | null;
  apiToken: string | null;
}
export type SettingsPatch = Partial<
  Pick<
    SettingsDto,
    | "quotaTimezone"
    | "quotaResetHour"
    | "trashDirName"
    | "partDirName"
    | "maxWorkers"
    | "retryMax"
    | "logLevel"
    | "trashRetentionDaysDefault"
  >
>;

export interface ResumeOpts {
  confirmDeletions?: boolean;
}

export interface CloudboxEvent {
  type: string;
  [key: string]: unknown;
}

export interface TrashFilter {
  taskId?: string;
  side?: TrashSide | "";
  state?: string;
}
