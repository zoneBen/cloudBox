import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { toApiError, type CloudboxClient, type Unsubscribe } from "./client";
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

async function cmd<T>(name: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(name, args);
  } catch (e) {
    throw toApiError(e);
  }
}

/** Tauri 桌面端实现：1:1 调用 src-tauri 薄命令层（包装同一 AppService）。 */
export class TauriClient implements CloudboxClient {
  readonly kind = "tauri" as const;

  accountsList = () => cmd<AccountDto[]>("account_list");
  accountGet = (id: string) => cmd<AccountDto>("account_get", { id });
  accountCreate = (input: AccountInput) => cmd<AccountDto>("account_create", { input });
  accountUpdate = (id: string, input: AccountUpdate) =>
    cmd<AccountDto>("account_update", { id, input });
  accountDelete = (id: string) => cmd<void>("account_delete", { id });
  accountTest = (id: string) => cmd<ProbeResult>("account_test", { id });

  tasksList = () => cmd<SyncTaskDto[]>("task_list");
  taskGet = (id: string) => cmd<SyncTaskDto>("task_get", { id });
  taskCreate = (input: TaskInput) => cmd<SyncTaskDto>("task_create", { input });
  taskUpdate = (id: string, input: TaskUpdate) => cmd<SyncTaskDto>("task_update", { id, input });
  taskDelete = (id: string) => cmd<void>("task_delete", { id });
  taskScan = (id: string) => cmd<ScanPreviewDto>("task_scan", { id });
  taskRun = (id: string) => cmd<RunDto>("task_run", { id });
  taskPause = (id: string) => cmd<RunDto>("task_pause", { id });
  taskResume = (id: string, opts: ResumeOpts) => cmd<RunDto>("task_resume", { id, opts });
  taskCancel = (id: string) => cmd<RunDto>("task_cancel", { id });
  taskStatus = (id: string) => cmd<TaskStatusDto>("task_status", { id });

  runsList = (taskId: string, limit = 20) => cmd<RunDto[]>("run_list", { taskId, limit });
  runGet = (runId: string) => cmd<RunDto>("run_get", { runId });
  runActions = (runId: string) => cmd<ActionDto[]>("run_actions", { runId });

  conflictsList = (taskId?: string) =>
    cmd<ConflictDto[]>("conflict_list", { taskId: taskId ?? null });
  conflictResolve = (id: string, resolution: ConflictResolution) =>
    cmd<ConflictDto>("conflict_resolve", { id, input: { resolution } });

  trashList = (filter: TrashFilter) =>
    cmd<TrashEntryDto[]>("trash_list", {
      taskId: filter.taskId ?? null,
      side: filter.side || null,
      stateFilter: filter.state || null,
    });
  trashRestore = (id: string, onConflict: RestoreConflict) =>
    cmd<RestoreResultDto>("trash_restore", { id, input: { onConflict } });
  trashPurge = (id: string) => cmd<void>("trash_purge", { id });
  trashPurgeExpired = (taskId?: string) =>
    cmd<PurgeSummaryDto>("trash_purge_expired", { taskId: taskId ?? null });

  quotaStatus = () => cmd<QuotaStatusDto>("quota_status");
  quotaUsage = (days: number, scopeType?: QuotaScope, scopeId?: string) =>
    cmd<DailyUsageDto[]>("quota_usage", {
      days,
      scopeType: scopeType ?? null,
      scopeId: scopeId ?? null,
    });
  quotaSetLimit = (input: QuotaLimitInput) => cmd<void>("quota_set_limit", { input });
  quotaAdjust = (input: AdjustmentInput) => cmd<QuotaAdjustmentDto>("quota_adjust", { input });
  rateLimitsGet = () => cmd<RateLimitDto[]>("rate_limits_get");
  rateLimitsSet = (input: RateLimitInput) => cmd<void>("rate_limits_set", { input });

  settingsGet = () => cmd<SettingsDto>("settings_get");
  settingsUpdate = (patch: SettingsPatch) => cmd<SettingsDto>("settings_update", { patch });

  autostartGet = () => cmd<boolean>("autostart_get");
  autostartSet = (enabled: boolean) => cmd<boolean>("autostart_set", { enabled });

  subscribe(onEvent: (ev: CloudboxEvent) => void): Unsubscribe {
    let unlisten: (() => void) | null = null;
    let disposed = false;
    listen<CloudboxEvent>("cloudbox://event", (e) => onEvent(e.payload))
      .then((f) => {
        if (disposed) f();
        else unlisten = f;
      })
      .catch(() => {
        /* 非 Tauri 环境忽略 */
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }
}
