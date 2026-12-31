import type {
  AccountDto,
  AccountInput,
  AccountUpdate,
  ActionDto,
  AdjustmentInput,
  CloudboxEvent,
  ConflictDto,
  ConflictResolution,
  DailyUsageDto,
  ProbeResult,
  PurgeSummaryDto,
  QuotaAdjustmentDto,
  QuotaLimitInput,
  QuotaScope,
  QuotaStatusDto,
  RateLimitDto,
  RateLimitInput,
  RestoreConflict,
  RestoreResultDto,
  ResumeOpts,
  RunDto,
  ScanPreviewDto,
  SettingsDto,
  SettingsPatch,
  SyncTaskDto,
  TaskInput,
  TaskStatusDto,
  TaskUpdate,
  TrashEntryDto,
  TrashFilter,
} from "./types";

export class ApiError extends Error {
  code: string;
  details: unknown;
  constructor(code: string, message: string, details?: unknown) {
    super(message);
    this.name = "ApiError";
    this.code = code;
    this.details = details;
  }
}

export interface Unsubscribe {
  (): void;
}

/** 前端唯一访问层：HTTP（Linux Web）与 Tauri（桌面端）双实现。 */
export interface CloudboxClient {
  readonly kind: "http" | "tauri";

  accountsList(): Promise<AccountDto[]>;
  accountGet(id: string): Promise<AccountDto>;
  accountCreate(input: AccountInput): Promise<AccountDto>;
  accountUpdate(id: string, input: AccountUpdate): Promise<AccountDto>;
  accountDelete(id: string): Promise<void>;
  accountTest(id: string): Promise<ProbeResult>;

  tasksList(): Promise<SyncTaskDto[]>;
  taskGet(id: string): Promise<SyncTaskDto>;
  taskCreate(input: TaskInput): Promise<SyncTaskDto>;
  taskUpdate(id: string, input: TaskUpdate): Promise<SyncTaskDto>;
  taskDelete(id: string): Promise<void>;
  taskScan(id: string): Promise<ScanPreviewDto>;
  taskRun(id: string): Promise<RunDto>;
  taskPause(id: string): Promise<RunDto>;
  taskResume(id: string, opts: ResumeOpts): Promise<RunDto>;
  taskCancel(id: string): Promise<RunDto>;
  taskStatus(id: string): Promise<TaskStatusDto>;

  runsList(taskId: string, limit?: number): Promise<RunDto[]>;
  runGet(runId: string): Promise<RunDto>;
  runActions(runId: string): Promise<ActionDto[]>;

  conflictsList(taskId?: string): Promise<ConflictDto[]>;
  conflictResolve(id: string, resolution: ConflictResolution): Promise<ConflictDto>;

  trashList(filter: TrashFilter): Promise<TrashEntryDto[]>;
  trashRestore(id: string, onConflict: RestoreConflict): Promise<RestoreResultDto>;
  trashPurge(id: string): Promise<void>;
  trashPurgeExpired(taskId?: string): Promise<PurgeSummaryDto>;

  quotaStatus(): Promise<QuotaStatusDto>;
  quotaUsage(days: number, scopeType?: QuotaScope, scopeId?: string): Promise<DailyUsageDto[]>;
  quotaSetLimit(input: QuotaLimitInput): Promise<void>;
  quotaAdjust(input: AdjustmentInput): Promise<QuotaAdjustmentDto>;
  rateLimitsGet(): Promise<RateLimitDto[]>;
  rateLimitsSet(input: RateLimitInput): Promise<void>;

  settingsGet(): Promise<SettingsDto>;
  settingsUpdate(patch: SettingsPatch): Promise<SettingsDto>;

  /** 仅桌面端：开机自启（读取 / 设置） */
  autostartGet(): Promise<boolean>;
  autostartSet(enabled: boolean): Promise<boolean>;

  subscribe(onEvent: (ev: CloudboxEvent) => void): Unsubscribe;
}

export function toApiError(e: unknown): ApiError {
  if (e instanceof ApiError) return e;
  if (e && typeof e === "object" && "code" in e && "message" in e) {
    const o = e as { code?: string; message?: string; details?: unknown };
    return new ApiError(o.code ?? "UNKNOWN", o.message ?? "未知错误", o.details);
  }
  return new ApiError("UNKNOWN", e instanceof Error ? e.message : String(e));
}
