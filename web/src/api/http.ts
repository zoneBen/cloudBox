import { ApiError, type CloudboxClient, type Unsubscribe } from "./client";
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

const TOKEN_KEY = "cloudbox_api_token";
const BASE = "/api/v1";

export function getStoredToken(): string {
  try {
    return localStorage.getItem(TOKEN_KEY) ?? "";
  } catch {
    return "";
  }
}
export function setStoredToken(token: string) {
  try {
    if (token) localStorage.setItem(TOKEN_KEY, token);
    else localStorage.removeItem(TOKEN_KEY);
  } catch {
    /* ignore */
  }
}

interface Envelope<T> {
  ok: boolean;
  data?: T;
  error?: { code: string; message: string; details?: unknown };
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  const token = getStoredToken();
  if (token) headers["Authorization"] = `Bearer ${token}`;
  if (body !== undefined) headers["Content-Type"] = "application/json";
  let resp: Response;
  try {
    resp = await fetch(`${BASE}${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch (e) {
    throw new ApiError("NETWORK", `无法连接到服务端: ${e instanceof Error ? e.message : String(e)}`);
  }
  let env: Envelope<T> | null = null;
  try {
    env = (await resp.json()) as Envelope<T>;
  } catch {
    /* non-json */
  }
  if (!resp.ok || !env || env.ok === false) {
    const err = env?.error;
    throw new ApiError(
      err?.code ?? (resp.status === 401 ? "UNAUTHORIZED" : "HTTP_ERROR"),
      err?.message ?? `请求失败 (HTTP ${resp.status})`,
      err?.details,
    );
  }
  return env.data as T;
}

const qs = (params: Record<string, string | number | undefined | null>) => {
  const sp = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== null && v !== "") sp.set(k, String(v));
  }
  const s = sp.toString();
  return s ? `?${s}` : "";
};

export class HttpClient implements CloudboxClient {
  readonly kind = "http" as const;

  accountsList = () => request<AccountDto[]>("GET", "/accounts");
  accountGet = (id: string) => request<AccountDto>("GET", `/accounts/${encodeURIComponent(id)}`);
  accountCreate = (input: AccountInput) => request<AccountDto>("POST", "/accounts", input);
  accountUpdate = (id: string, input: AccountUpdate) =>
    request<AccountDto>("PUT", `/accounts/${encodeURIComponent(id)}`, input);
  accountDelete = (id: string) =>
    request<null>("DELETE", `/accounts/${encodeURIComponent(id)}`).then(() => undefined);
  accountTest = (id: string) =>
    request<ProbeResult>("POST", `/accounts/${encodeURIComponent(id)}/test`);

  tasksList = () => request<SyncTaskDto[]>("GET", "/tasks");
  taskGet = (id: string) => request<SyncTaskDto>("GET", `/tasks/${encodeURIComponent(id)}`);
  taskCreate = (input: TaskInput) => request<SyncTaskDto>("POST", "/tasks", input);
  taskUpdate = (id: string, input: TaskUpdate) =>
    request<SyncTaskDto>("PUT", `/tasks/${encodeURIComponent(id)}`, input);
  taskDelete = (id: string) =>
    request<null>("DELETE", `/tasks/${encodeURIComponent(id)}`).then(() => undefined);
  taskScan = (id: string) =>
    request<ScanPreviewDto>("POST", `/tasks/${encodeURIComponent(id)}/scan`);
  taskRun = (id: string) => request<RunDto>("POST", `/tasks/${encodeURIComponent(id)}/run`);
  taskPause = (id: string) => request<RunDto>("POST", `/tasks/${encodeURIComponent(id)}/pause`);
  taskResume = (id: string, opts: ResumeOpts) =>
    request<RunDto>("POST", `/tasks/${encodeURIComponent(id)}/resume`, opts);
  taskCancel = (id: string) => request<RunDto>("POST", `/tasks/${encodeURIComponent(id)}/cancel`);
  taskStatus = (id: string) =>
    request<TaskStatusDto>("GET", `/tasks/${encodeURIComponent(id)}/status`);

  runsList = (taskId: string, limit = 20) =>
    request<RunDto[]>("GET", `/tasks/${encodeURIComponent(taskId)}/runs${qs({ limit })}`);
  runGet = (runId: string) => request<RunDto>("GET", `/runs/${encodeURIComponent(runId)}`);
  runActions = (runId: string) =>
    request<ActionDto[]>("GET", `/runs/${encodeURIComponent(runId)}/actions`);

  conflictsList = (taskId?: string) =>
    request<ConflictDto[]>("GET", `/conflicts${qs({ task_id: taskId })}`);
  conflictResolve = (id: string, resolution: ConflictResolution) =>
    request<ConflictDto>("POST", `/conflicts/${encodeURIComponent(id)}/resolve`, { resolution });

  trashList = (filter: TrashFilter) =>
    request<TrashEntryDto[]>(
      "GET",
      `/trash${qs({ task_id: filter.taskId, side: filter.side, state: filter.state })}`,
    );
  trashRestore = (id: string, onConflict: RestoreConflict) =>
    request<RestoreResultDto>("POST", `/trash/${encodeURIComponent(id)}/restore`, {
      onConflict,
    });
  trashPurge = (id: string) =>
    request<null>("DELETE", `/trash/${encodeURIComponent(id)}`).then(() => undefined);
  trashPurgeExpired = (taskId?: string) =>
    request<PurgeSummaryDto>("POST", `/trash/purge-expired${qs({ task_id: taskId })}`);

  quotaStatus = () => request<QuotaStatusDto>("GET", "/quota/status");
  quotaUsage = (days: number, scopeType?: QuotaScope, scopeId?: string) =>
    request<DailyUsageDto[]>(
      "GET",
      `/quota/usage${qs({ days, scope_type: scopeType, scope_id: scopeId })}`,
    );
  quotaSetLimit = (input: QuotaLimitInput) =>
    request<null>("PUT", "/quota/limits", input).then(() => undefined);
  quotaAdjust = (input: AdjustmentInput) =>
    request<QuotaAdjustmentDto>("POST", "/quota/adjust", input);
  rateLimitsGet = () => request<RateLimitDto[]>("GET", "/rate-limits");
  rateLimitsSet = (input: RateLimitInput) =>
    request<null>("PUT", "/rate-limits", input).then(() => undefined);

  settingsGet = () => request<SettingsDto>("GET", "/settings");
  settingsUpdate = (patch: SettingsPatch) =>
    request<SettingsDto>("PUT", "/settings", patch);

  autostartGet = (): Promise<boolean> => {
    throw new ApiError("UNSUPPORTED", "开机自启仅桌面端支持（Linux 服务端由 systemd 管理）");
  };
  autostartSet = (_enabled: boolean): Promise<boolean> => {
    throw new ApiError("UNSUPPORTED", "开机自启仅桌面端支持（Linux 服务端由 systemd 管理）");
  };

  subscribe(onEvent: (ev: CloudboxEvent) => void): Unsubscribe {
    const token = getStoredToken();
    const url = `${BASE}/events${token ? `?token=${encodeURIComponent(token)}` : ""}`;
    const es = new EventSource(url);
    const handler = (e: MessageEvent) => {
      try {
        onEvent(JSON.parse(e.data) as CloudboxEvent);
      } catch {
        /* ignore malformed */
      }
    };
    // 后端使用具名事件（event: <name>）
    const names = [
      "task_state_changed",
      "scan_progress",
      "plan_ready",
      "action_progress",
      "action_finished",
      "quota_updated",
      "conflict_detected",
      "trash_updated",
      "run_finished",
      "log_line",
    ];
    for (const n of names) es.addEventListener(n, handler as EventListener);
    return () => es.close();
  }
}
