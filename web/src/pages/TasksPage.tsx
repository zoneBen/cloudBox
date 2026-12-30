import { useEffect, useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowDownToLine,
  ArrowUpFromLine,
  CheckCircle2,
  FolderSync,
  Pause,
  Play,
  Plus,
  RefreshCw,
  ScanSearch,
  Square,
  Trash2,
  XCircle,
} from "lucide-react";
import type { CloudboxClient } from "../api";
import type {
  ActionKind,
  ConflictPolicy,
  DeletePolicy,
  RunDto,
  ScanPreviewDto,
  Schedule,
  SyncMode,
  SyncTaskDto,
  TaskInput,
} from "../api/types";
import { ConfirmDialog, EmptyState, Modal, ModeBadge, ProgressBar, StateBadge, StateChip, isRunActive } from "../components/ui";
import { useToast } from "../components/toast";
import { errorText, formatBytes, formatDuration, formatTime } from "../lib/format";

const KIND_LABEL: Record<ActionKind, string> = {
  upload: "上传",
  download: "下载",
  delete_local: "删除本地",
  delete_remote: "删除远端",
  trash_local: "本地入回收站",
  trash_remote: "远端入回收站",
  mkdir_local: "建本地目录",
  mkdir_remote: "建远端目录",
  conflict: "冲突处理",
  skip: "跳过",
};

const KIND_ICON: Record<ActionKind, typeof ArrowUpFromLine> = {
  upload: ArrowUpFromLine,
  download: ArrowDownToLine,
  delete_local: Trash2,
  delete_remote: Trash2,
  trash_local: Trash2,
  trash_remote: Trash2,
  mkdir_local: FolderSync,
  mkdir_remote: FolderSync,
  conflict: AlertTriangle,
  skip: XCircle,
};

const TRIGGER_TEXT: Record<string, string> = {
  manual: "手动",
  schedule: "计划",
  watch: "实时监听",
  auto_resume: "日切恢复",
  startup: "启动",
};

const MODE_TEXT: Record<SyncMode, string> = {
  two_way: "双向同步",
  local_to_remote: "仅上传",
  remote_to_local: "仅下载",
};

interface TaskForm {
  name: string;
  accountId: string;
  localPath: string;
  remotePath: string;
  mode: SyncMode;
  conflictPolicy: ConflictPolicy;
  onLocalDelete: DeletePolicy;
  onRemoteDelete: DeletePolicy;
  trashRetentionDays: string;
  trashMaxBytesGb: string;
  scheduleKind: "manual" | "interval" | "daily" | "watch";
  scheduleValue: string;
  enabled: boolean;
}

function formFromTask(t: SyncTaskDto): TaskForm {
  const s = t.schedule;
  return {
    name: t.name,
    accountId: t.accountId,
    localPath: t.localPath,
    remotePath: t.remotePath,
    mode: t.mode,
    conflictPolicy: t.conflictPolicy,
    onLocalDelete: t.onLocalDelete,
    onRemoteDelete: t.onRemoteDelete,
    trashRetentionDays: String(t.trashRetentionDays),
    trashMaxBytesGb: t.trashMaxBytes ? (t.trashMaxBytes / (1024 * 1024 * 1024)).toString() : "",
    scheduleKind: s.kind,
    scheduleValue: s.kind === "interval" ? String(s.minutes) : s.kind === "daily" ? s.time : "",
    enabled: t.enabled,
  };
}

function scheduleFromForm(f: TaskForm): Schedule {
  if (f.scheduleKind === "watch") {
    return { kind: "watch" };
  }
  if (f.scheduleKind === "interval") {
    return { kind: "interval", minutes: Math.max(1, parseInt(f.scheduleValue || "60", 10) || 60) };
  }
  if (f.scheduleKind === "daily") {
    return { kind: "daily", time: f.scheduleValue || "02:00" };
  }
  return { kind: "manual" };
}

function scopeLabel(reason: Record<string, unknown> | null): string {
  const st = String(reason?.scope_type ?? "");
  if (st === "account") return "账户";
  if (st === "task") return "任务";
  if (st === "global") return "全局";
  return "流量";
}

export default function TasksPage({ client }: { client: CloudboxClient }) {
  const toast = useToast();
  const qc = useQueryClient();
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [preview, setPreview] = useState<ScanPreviewDto | null>(null);
  const [showNew, setShowNew] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [confirmSafety, setConfirmSafety] = useState(false);
  const [form, setForm] = useState<TaskForm | null>(null);

  const tasksQ = useQuery({ queryKey: ["tasks"], queryFn: () => client.tasksList() });
  const accountsQ = useQuery({ queryKey: ["accounts"], queryFn: () => client.accountsList() });
  const tasks = tasksQ.data ?? [];
  const accounts = accountsQ.data ?? [];

  useEffect(() => {
    if (!selectedId && tasks.length > 0) setSelectedId(tasks[0].id);
    if (selectedId && tasks.length > 0 && !tasks.some((t) => t.id === selectedId)) {
      setSelectedId(tasks[0].id);
    }
  }, [tasks, selectedId]);

  const selected = tasks.find((t) => t.id === selectedId) ?? null;

  useEffect(() => {
    setForm(selected ? formFromTask(selected) : null);
    setPreview(null);
  }, [selected?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const statusQ = useQuery({
    queryKey: ["taskStatus", selectedId],
    queryFn: () => client.taskStatus(selectedId!),
    enabled: !!selectedId,
    refetchInterval: 2000,
  });
  const status = statusQ.data;
  const currentRun: RunDto | null = status?.run ?? null;
  const displayRun = currentRun ?? status?.lastRun ?? null;

  const conflictsQ = useQuery({
    queryKey: ["conflicts", selectedId],
    queryFn: () => client.conflictsList(selectedId!),
    enabled: !!selectedId,
  });
  const conflicts = (conflictsQ.data ?? []).filter((c) => c.state === "open");

  const actionsQ = useQuery({
    queryKey: ["runActions", displayRun?.id],
    queryFn: () => client.runActions(displayRun!.id),
    enabled: !!displayRun,
  });

  const invalidate = () => {
    qc.invalidateQueries({ queryKey: ["tasks"] });
    qc.invalidateQueries({ queryKey: ["taskStatus"] });
    qc.invalidateQueries({ queryKey: ["conflicts"] });
  };

  const scanMut = useMutation({
    mutationFn: (id: string) => client.taskScan(id),
    onSuccess: (data) => setPreview(data),
    onError: (e) => toast.error(errorText(e)),
  });
  const runMut = useMutation({
    mutationFn: (id: string) => client.taskRun(id),
    onSuccess: () => {
      setPreview(null);
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });
  const pauseMut = useMutation({
    mutationFn: (id: string) => client.taskPause(id),
    onSuccess: () => invalidate(),
    onError: (e) => toast.error(errorText(e)),
  });
  const resumeMut = useMutation({
    mutationFn: ({ id, confirm }: { id: string; confirm: boolean }) =>
      client.taskResume(id, { confirmDeletions: confirm }),
    onSuccess: () => invalidate(),
    onError: (e) => toast.error(errorText(e)),
  });
  const cancelMut = useMutation({
    mutationFn: (id: string) => client.taskCancel(id),
    onSuccess: () => invalidate(),
    onError: (e) => toast.error(errorText(e)),
  });
  const deleteMut = useMutation({
    mutationFn: (id: string) => client.taskDelete(id),
    onSuccess: () => {
      toast.success("任务已删除");
      setSelectedId(null);
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });
  const saveMut = useMutation({
    mutationFn: ({ id, f }: { id: string; f: TaskForm }) => {
      const gb = parseFloat(f.trashMaxBytesGb);
      return client.taskUpdate(id, {
        name: f.name,
        accountId: f.accountId,
        localPath: f.localPath,
        remotePath: f.remotePath,
        mode: f.mode,
        conflictPolicy: f.conflictPolicy,
        onLocalDelete: f.onLocalDelete,
        onRemoteDelete: f.onRemoteDelete,
        trashRetentionDays: Math.max(1, parseInt(f.trashRetentionDays || "30", 10) || 30),
        trashMaxBytes: Number.isFinite(gb) && gb > 0 ? Math.round(gb * 1024 * 1024 * 1024) : 0,
        schedule: scheduleFromForm(f),
        enabled: f.enabled,
      });
    },
    onSuccess: () => {
      toast.success("任务设置已保存");
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });
  const resolveMut = useMutation({
    mutationFn: ({ id, res }: { id: string; res: "local" | "remote" | "keep_both" }) =>
      client.conflictResolve(id, res),
    onSuccess: () => {
      toast.success("冲突已解决，下次运行生效");
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });

  const busy = runMut.isPending || scanMut.isPending;
  const runningActive = currentRun ? isRunActive(currentRun.state) : false;
  const pausedRun = currentRun && !runningActive ? currentRun : null;
  const progress = status?.progress;
  const pctMax = progress?.totalActions ?? 0;

  const createMut = useMutation({
    mutationFn: async (v: { name: string; accountId: string; localPath: string; remotePath: string; mode: SyncMode }) => {
      const input: TaskInput = {
        name: v.name,
        accountId: v.accountId,
        localPath: v.localPath,
        remotePath: v.remotePath,
        mode: v.mode,
      };
      return client.taskCreate(input);
    },
    onSuccess: (t) => {
      toast.success("任务已创建");
      setShowNew(false);
      setSelectedId(t.id);
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });

  return (
    <>
      <aside className="col-left">
        <div className="left-head">
          <h2 className="section-title">同步任务</h2>
          <div className="faint">共 {tasks.length} 个任务</div>
        </div>
        <div className="list">
          {tasks.map((t) => (
            <button
              key={t.id}
              className={`list-item ${t.id === selectedId ? "active" : ""}`}
              onClick={() => setSelectedId(t.id)}
            >
              <div className="list-item-title">
                <span>{t.name}</span>
                {!t.enabled && <span className="badge">已停用</span>}
              </div>
              <div className="list-item-sub">
                {t.accountName ?? "未知账户"} · {MODE_TEXT[t.mode]}
              </div>
            </button>
          ))}
          {tasks.length === 0 && (
            <div className="faint" style={{ padding: "12px 8px" }}>
              还没有同步任务
            </div>
          )}
        </div>
        <div className="left-foot">
          <button className="btn btn-primary" style={{ flex: 1 }} onClick={() => setShowNew(true)} disabled={accounts.length === 0}>
            <Plus size={15} />
            新建任务
          </button>
        </div>
      </aside>

      <section className="col-main">
        {!selected && (
          <EmptyState
            icon={<FolderSync size={40} />}
            title="选择或创建一个同步任务"
            hint={accounts.length === 0 ? "请先在「账户」页添加一个远端存储账户，再创建同步任务。" : "在左侧选择一个任务查看差异预览与运行状态，或点击“新建任务”。"}
            action={
              accounts.length === 0 ? undefined : (
                <button className="btn btn-primary" onClick={() => setShowNew(true)}>
                  <Plus size={15} /> 新建任务
                </button>
              )
            }
          />
        )}
        {selected && (
          <>
            <div className="card">
              <div className="row wrap">
                <h2 style={{ margin: 0, fontSize: "var(--fs-heading)", fontWeight: 600 }}>{selected.name}</h2>
                <ModeBadge mode={selected.mode} />
                {status && <StateBadge state={status.state} />}
                <div className="spacer" />
                <span className="faint">
                  {selected.accountName ?? "未知账户"} · 本地 {selected.localPath}
                  {selected.remotePath ? ` ↔ 远端 ${selected.remotePath}` : " ↔ 远端 /"}
                </span>
              </div>
              {displayRun && (
                <div className="faint" style={{ marginTop: 6 }}>
                  最近运行：{formatTime(displayRun.startedAt)} · 触发 {TRIGGER_TEXT[displayRun.trigger] ?? displayRun.trigger} · 上传 {displayRun.stats.upload} · 下载{" "}
                  {displayRun.stats.download} · 删除 {displayRun.stats.delete} · 回收站 {displayRun.stats.trash} · 冲突{" "}
                  {displayRun.stats.conflict}
                  {displayRun.stats.failed > 0 ? ` · 失败 ${displayRun.stats.failed}` : ""} · 耗时{" "}
                  {formatDuration(displayRun.stats.durationMs)}
                </div>
              )}
            </div>

            {pausedRun && pausedRun.state === "paused_quota" && (
              <div className="banner banner-warn">
                <AlertTriangle size={18} />
                <div style={{ flex: 1 }}>
                  <strong>{scopeLabel(pausedRun.pausedReason)}额度今日已用完</strong>
                  <div>
                    {pausedRun.pausedReason?.scope_type === "global" ? "全局" : pausedRun.pausedReason?.scope_type === "account" ? "账户" : "任务"}
                    维度达到上限（日切 {String(pausedRun.pausedReason?.day_key ?? "")}），已保存检查点，次日 00:00 将自动从断点继续。
                  </div>
                </div>
                <button className="btn btn-sm" onClick={() => resumeMut.mutate({ id: selected.id, confirm: false })}>
                  立即重试
                </button>
              </div>
            )}
            {pausedRun && pausedRun.state === "paused_user" && (
              <div className="banner banner-info">
                <Pause size={18} />
                <div style={{ flex: 1 }}>运行已手动暂停，可随时继续（从检查点续传）。</div>
                <button className="btn btn-sm btn-primary" onClick={() => resumeMut.mutate({ id: selected.id, confirm: false })}>
                  继续
                </button>
              </div>
            )}
            {pausedRun && pausedRun.state === "paused_safety" && (
              <div className="banner banner-warn">
                <AlertTriangle size={18} />
                <div style={{ flex: 1 }}>
                  <strong>批量删除保护</strong>
                  <div>
                    本次计划包含 {String(pausedRun.pausedReason?.delete_count ?? "?")} 个删除/入回收站动作，超过安全阈值，需确认后才会执行。
                  </div>
                </div>
                <button className="btn btn-sm btn-danger-solid" onClick={() => setConfirmSafety(true)}>
                  确认并继续
                </button>
              </div>
            )}
            {pausedRun && pausedRun.state === "paused_error" && (
              <div className="banner banner-danger">
                <XCircle size={18} />
                <div style={{ flex: 1 }}>
                  <strong>运行暂停</strong>
                  <div>{pausedRun.error ?? String(pausedRun.pausedReason?.message ?? "执行遇到错误")}</div>
                </div>
                <button className="btn btn-sm" onClick={() => resumeMut.mutate({ id: selected.id, confirm: false })}>
                  重试
                </button>
              </div>
            )}

            {(runningActive || pausedRun) && progress && (
              <div className="card">
                <div className="card-title">
                  <span>运行进度</span>
                  <span className="faint num">
                    {progress.doneActions}/{progress.totalActions} 项 · {formatBytes(progress.bytesDone)} / {formatBytes(progress.bytesTotal)}
                  </span>
                </div>
                <ProgressBar value={progress.doneActions} max={Math.max(1, pctMax)} />
                {progress.currentRelPath && (
                  <div className="faint mono" style={{ marginTop: 8 }}>
                    当前：{progress.currentRelPath}
                  </div>
                )}
              </div>
            )}

            {conflicts.length > 0 && (
              <div className="card">
                <div className="card-title">
                  <span>待处理冲突（{conflicts.length}）</span>
                </div>
                <div className="stack-sm">
                  {conflicts.map((c) => (
                    <div key={c.id} className="row wrap" style={{ padding: "6px 0", borderBottom: "1px solid var(--border)" }}>
                      <div className="mono" style={{ flex: 1, minWidth: 160, overflow: "hidden", textOverflow: "ellipsis" }}>
                        {c.relPath}
                      </div>
                      <span className="badge badge-orange">{c.reason}</span>
                      <button className="btn btn-sm" onClick={() => resolveMut.mutate({ id: c.id, res: "local" })}>
                        本地为准
                      </button>
                      <button className="btn btn-sm" onClick={() => resolveMut.mutate({ id: c.id, res: "remote" })}>
                        远端为准
                      </button>
                      <button className="btn btn-sm" onClick={() => resolveMut.mutate({ id: c.id, res: "keep_both" })}>
                        保留双方
                      </button>
                    </div>
                  ))}
                </div>
              </div>
            )}

            {preview && (
              <div className="card">
                <div className="card-title">
                  <span>差异预览（{preview.total} 项）</span>
                  <button className="btn btn-sm btn-ghost" onClick={() => setPreview(null)}>
                    关闭
                  </button>
                </div>
                {preview.requiresDeleteConfirmation && (
                  <div className="banner banner-warn" style={{ marginBottom: 12 }}>
                    <AlertTriangle size={16} /> 计划包含 {preview.deleteLike} 个删除类动作，执行时会被安全闸门暂停并要求确认。
                  </div>
                )}
                {preview.actions.length === 0 ? (
                  <div className="muted">两端完全一致，无需同步。</div>
                ) : (
                  <div className="table-wrap" style={{ maxHeight: 320 }}>
                    <table className="table">
                      <thead>
                        <tr>
                          <th>动作</th>
                          <th>路径</th>
                          <th className="right">大小</th>
                          <th>原因</th>
                        </tr>
                      </thead>
                      <tbody>
                        {preview.actions.map((a, i) => {
                          const Icon = KIND_ICON[a.kind];
                          return (
                            <tr key={i}>
                              <td>
                                <span className="badge">
                                  <Icon size={12} /> {KIND_LABEL[a.kind]}
                                </span>
                              </td>
                              <td className="path">{a.relPath}</td>
                              <td className="right num muted">{a.bytesTotal != null ? formatBytes(a.bytesTotal) : "-"}</td>
                              <td className="faint">{String(a.detail?.reason ?? "")}</td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            )}

            <div className="card">
              <div className="card-title">
                <span>运行明细{displayRun ? ` · ${displayRun.id.slice(0, 8)}` : ""}</span>
                {displayRun && <span className="faint">{formatTime(displayRun.startedAt)}</span>}
              </div>
              {!displayRun && <div className="muted">尚未运行过。点击“预演”查看将要执行的动作，或直接“开始同步”。</div>}
              {displayRun && (actionsQ.data ?? []).length === 0 && <div className="muted">本次运行没有需要执行的动作。</div>}
              {displayRun && (actionsQ.data ?? []).length > 0 && (
                <div className="table-wrap" style={{ maxHeight: 340 }}>
                  <table className="table">
                    <thead>
                      <tr>
                        <th>动作</th>
                        <th>路径</th>
                        <th className="right">进度</th>
                        <th>状态</th>
                      </tr>
                    </thead>
                    <tbody>
                      {(actionsQ.data ?? []).map((a) => {
                        const Icon = KIND_ICON[a.kind];
                        return (
                          <tr key={a.id}>
                            <td>
                              <span className="badge">
                                <Icon size={12} /> {KIND_LABEL[a.kind]}
                              </span>
                            </td>
                            <td className="path" title={a.error ?? a.relPath}>
                              {a.relPath}
                              {a.error ? <span className="faint" style={{ color: "var(--danger)" }}> — {a.error}</span> : null}
                            </td>
                            <td className="right num muted">
                              {a.bytesTotal != null ? `${formatBytes(a.bytesDone)} / ${formatBytes(a.bytesTotal)}` : "-"}
                            </td>
                            <td>
                              <StateChip state={a.state} />
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </div>

            <div className="action-bar">
              <span className="faint">
                {preview ? `预演：共 ${preview.total} 项` : selected.enabled ? "准备就绪" : "任务已停用"}
              </span>
              <div className="spacer" />
              <button className="btn" disabled={busy || runningActive} onClick={() => scanMut.mutate(selected.id)}>
                <ScanSearch size={15} /> {scanMut.isPending ? "扫描中…" : "预演"}
              </button>
              {runningActive ? (
                <>
                  <button className="btn" onClick={() => pauseMut.mutate(selected.id)} disabled={pauseMut.isPending}>
                    <Pause size={15} /> 暂停
                  </button>
                  <button className="btn btn-danger" onClick={() => cancelMut.mutate(selected.id)} disabled={cancelMut.isPending}>
                    <Square size={14} /> 取消
                  </button>
                </>
              ) : pausedRun ? (
                <>
                  <button
                    className="btn btn-primary"
                    disabled={resumeMut.isPending}
                    onClick={() =>
                      pausedRun.state === "paused_safety"
                        ? setConfirmSafety(true)
                        : resumeMut.mutate({ id: selected.id, confirm: false })
                    }
                  >
                    <Play size={15} /> 继续
                  </button>
                  <button className="btn btn-danger" onClick={() => cancelMut.mutate(selected.id)} disabled={cancelMut.isPending}>
                    <Square size={14} /> 放弃本次运行
                  </button>
                </>
              ) : (
                <>
                  <button className="btn btn-danger" onClick={() => setConfirmDelete(true)}>
                    <Trash2 size={14} /> 删除任务
                  </button>
                  <button className="btn btn-primary" disabled={busy || !selected.enabled} onClick={() => runMut.mutate(selected.id)}>
                    <RefreshCw size={15} /> {runMut.isPending ? "启动中…" : "开始同步"}
                  </button>
                </>
              )}
            </div>
          </>
        )}
      </section>

      <aside className="col-right">
        {selected && form ? (
          <>
            <h3 className="panel-title">任务设置</h3>
            <div className="panel-body">
              <div className="field">
                <label className="field-label">名称</label>
                <input className="input" value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} />
              </div>
              <div className="field">
                <label className="field-label">账户</label>
                <select className="select" value={form.accountId} onChange={(e) => setForm({ ...form, accountId: e.target.value })}>
                  {accounts.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.name}（{a.protocol}）
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label className="field-label">本地路径</label>
                <input className="input" value={form.localPath} onChange={(e) => setForm({ ...form, localPath: e.target.value })} />
              </div>
              <div className="field">
                <label className="field-label">远端路径</label>
                <input className="input" placeholder="/（账户根目录）" value={form.remotePath} onChange={(e) => setForm({ ...form, remotePath: e.target.value })} />
              </div>

              <div className="field col">
                <span className="field-label">同步模式</span>
                <div className="mode-cards">
                  {(
                    [
                      { id: "two_way", label: "双向同步", icon: <ArrowLeftRightIcon /> },
                      { id: "local_to_remote", label: "仅上传", icon: <ArrowUpFromLine size={22} /> },
                      { id: "remote_to_local", label: "仅下载", icon: <ArrowDownToLine size={22} /> },
                    ] as { id: SyncMode; label: string; icon: React.ReactNode }[]
                  ).map((m) => (
                    <button
                      type="button"
                      key={m.id}
                      className={`select-card ${form.mode === m.id ? "active" : ""}`}
                      onClick={() => setForm({ ...form, mode: m.id })}
                    >
                      {m.icon}
                      {m.label}
                    </button>
                  ))}
                </div>
              </div>

              <div className="field">
                <label className="field-label">冲突策略</label>
                <select
                  className="select"
                  value={form.conflictPolicy}
                  onChange={(e) => setForm({ ...form, conflictPolicy: e.target.value as ConflictPolicy })}
                >
                  <option value="keep_both">保留双方（冲突副本）</option>
                  <option value="newer_wins">较新者优先</option>
                  <option value="local_wins">本地优先</option>
                  <option value="remote_wins">远端优先</option>
                  <option value="ask">人工处理</option>
                </select>
              </div>
              <div className="field">
                <label className="field-label">本地删除时</label>
                <select
                  className="select"
                  value={form.onLocalDelete}
                  onChange={(e) => setForm({ ...form, onLocalDelete: e.target.value as DeletePolicy })}
                >
                  <option value="trash">云端副本移入回收站</option>
                  <option value="keep">保留云端（不传播）</option>
                  <option value="delete">同步删除云端</option>
                </select>
              </div>
              <div className="field">
                <label className="field-label">远端删除时</label>
                <select
                  className="select"
                  value={form.onRemoteDelete}
                  onChange={(e) => setForm({ ...form, onRemoteDelete: e.target.value as DeletePolicy })}
                >
                  <option value="trash">本地副本移入回收站</option>
                  <option value="keep">保留本地（不传播）</option>
                  <option value="delete">同步删除本地</option>
                </select>
              </div>
              <div className="field">
                <label className="field-label">回收站保留</label>
                <div className="input-wrap">
                  <input
                    className="input with-suffix"
                    inputMode="numeric"
                    value={form.trashRetentionDays}
                    onChange={(e) => setForm({ ...form, trashRetentionDays: e.target.value })}
                  />
                  <span className="input-suffix">天</span>
                </div>
              </div>
              <div className="field">
                <label className="field-label">回收站容量</label>
                <div className="input-wrap">
                  <input
                    className="input with-suffix"
                    inputMode="decimal"
                    placeholder="不限"
                    value={form.trashMaxBytesGb}
                    onChange={(e) => setForm({ ...form, trashMaxBytesGb: e.target.value })}
                  />
                  <span className="input-suffix">GB</span>
                </div>
              </div>
              <div className="field">
                <label className="field-label">执行计划</label>
                <select
                  className="select"
                  value={form.scheduleKind}
                  onChange={(e) =>
                    setForm({
                      ...form,
                      scheduleKind: e.target.value as TaskForm["scheduleKind"],
                      scheduleValue: e.target.value === "interval" ? "60" : e.target.value === "daily" ? "02:00" : "",
                    })
                  }
                >
                  <option value="watch">实时监听（本地变化立即同步）</option>
                  <option value="manual">手动触发</option>
                  <option value="interval">每隔 N 分钟</option>
                  <option value="daily">每日定时</option>
                </select>
              </div>
              {(form.scheduleKind === "interval" || form.scheduleKind === "daily") && (
                <div className="field">
                  <label className="field-label">{form.scheduleKind === "interval" ? "间隔" : "时间"}</label>
                  <input
                    className="input"
                    placeholder={form.scheduleKind === "interval" ? "分钟" : "HH:MM"}
                    value={form.scheduleValue}
                    onChange={(e) => setForm({ ...form, scheduleValue: e.target.value })}
                  />
                </div>
              )}
              {form.scheduleKind === "watch" && (
                <div className="banner banner-info" style={{ marginBottom: "var(--sp-3)", fontSize: "var(--fs-caption)" }}>
                  实时监听本地目录：文件新增 / 修改 / 删除停止约 10 秒后自动触发一次同步（连续写入会合并）；没有变化时不扫描、不访问远端。
                </div>
              )}
              <label className="switch" style={{ marginTop: 4 }}>
                <input type="checkbox" checked={form.enabled} onChange={(e) => setForm({ ...form, enabled: e.target.checked })} />
                启用任务
              </label>
            </div>
            <div className="panel-foot">
              <button className="btn" onClick={() => setForm(formFromTask(selected))} disabled={saveMut.isPending}>
                重置
              </button>
              <button
                className="btn btn-primary"
                disabled={saveMut.isPending}
                onClick={() => saveMut.mutate({ id: selected.id, f: form })}
              >
                {saveMut.isPending ? "保存中…" : "保存"}
              </button>
            </div>
          </>
        ) : (
          <div className="panel-body faint">选择任务后在此编辑其策略与计划。</div>
        )}
      </aside>

      {showNew && (
        <NewTaskModal
          accounts={accounts.map((a) => ({ id: a.id, name: a.name, protocol: a.protocol }))}
          submitting={createMut.isPending}
          onClose={() => setShowNew(false)}
          onSubmit={(v) => createMut.mutate(v)}
        />
      )}
      {confirmDelete && selected && (
        <ConfirmDialog
          title="删除任务"
          danger
          confirmText="删除"
          loading={deleteMut.isPending}
          onCancel={() => setConfirmDelete(false)}
          onConfirm={() => {
            setConfirmDelete(false);
            deleteMut.mutate(selected.id);
          }}
        >
          <div>
            确认删除任务「{selected.name}」？将同时清除其同步基线、运行记录与回收站索引（远端/本地文件不会被删除）。
          </div>
        </ConfirmDialog>
      )}
      {confirmSafety && selected && (
        <ConfirmDialog
          title="确认批量删除"
          danger
          confirmText="我确认执行"
          loading={resumeMut.isPending}
          onCancel={() => setConfirmSafety(false)}
          onConfirm={() => {
            setConfirmSafety(false);
            resumeMut.mutate({ id: selected.id, confirm: true });
          }}
        >
          <div>
            本次运行将删除或移入回收站 {String(pausedRun?.pausedReason?.delete_count ?? "")} 个文件（占计划动作的{" "}
            {pausedRun?.pausedReason ? `${Math.round((Number(pausedRun.pausedReason.delete_count ?? 0) / Math.max(1, Number(pausedRun.pausedReason.total_actions ?? 1))) * 100)}%` : "-"}）。
            删除的文件会按策略移入回收站，可在「回收站」页恢复。是否继续？
          </div>
        </ConfirmDialog>
      )}
    </>
  );
}

function ArrowLeftRightIcon() {
  return (
    <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M8 3 4 7l4 4" />
      <path d="M4 7h16" />
      <path d="m16 21 4-4-4-4" />
      <path d="M20 17H4" />
    </svg>
  );
}

function NewTaskModal({
  accounts,
  submitting,
  onClose,
  onSubmit,
}: {
  accounts: { id: string; name: string; protocol: string }[];
  submitting: boolean;
  onClose: () => void;
  onSubmit: (v: { name: string; accountId: string; localPath: string; remotePath: string; mode: SyncMode }) => void;
}) {
  const [name, setName] = useState("");
  const [accountId, setAccountId] = useState(accounts[0]?.id ?? "");
  const [localPath, setLocalPath] = useState("");
  const [remotePath, setRemotePath] = useState("");
  const [mode, setMode] = useState<SyncMode>("two_way");
  const valid = useMemo(() => name.trim() !== "" && accountId !== "" && localPath.trim() !== "", [name, accountId, localPath]);

  return (
    <Modal
      title="新建同步任务"
      onClose={onClose}
      footer={
        <>
          <button className="btn" onClick={onClose}>
            取消
          </button>
          <button
            className="btn btn-primary"
            disabled={!valid || submitting}
            onClick={() => onSubmit({ name, accountId, localPath: localPath.trim(), remotePath: remotePath.trim(), mode })}
          >
            {submitting ? "创建中…" : "创建"}
          </button>
        </>
      }
    >
      <div className="field">
        <label className="field-label">任务名称</label>
        <input className="input" placeholder="如：照片备份" value={name} onChange={(e) => setName(e.target.value)} autoFocus />
      </div>
      <div className="field">
        <label className="field-label">远端账户</label>
        <select className="select" value={accountId} onChange={(e) => setAccountId(e.target.value)}>
          {accounts.map((a) => (
            <option key={a.id} value={a.id}>
              {a.name}（{a.protocol}）
            </option>
          ))}
        </select>
      </div>
      <div className="field">
        <label className="field-label">本地目录</label>
        <input className="input mono" placeholder="D:\backup\photos 或 /data/photos" value={localPath} onChange={(e) => setLocalPath(e.target.value)} />
      </div>
      <div className="field">
        <label className="field-label">远端目录</label>
        <input className="input mono" placeholder="/photos（留空表示账户根目录）" value={remotePath} onChange={(e) => setRemotePath(e.target.value)} />
      </div>
      <div className="field">
        <label className="field-label">同步模式</label>
        <select className="select" value={mode} onChange={(e) => setMode(e.target.value as SyncMode)}>
          <option value="two_way">双向同步</option>
          <option value="local_to_remote">仅上传（本地 → 云端）</option>
          <option value="remote_to_local">仅下载（云端 → 本地）</option>
        </select>
      </div>
      <div className="faint" style={{ marginTop: 4 }}>
        <CheckCircle2 size={12} style={{ verticalAlign: -2 }} /> 创建后可在右侧面板调整删除策略、冲突策略、回收站与执行计划。
      </div>
    </Modal>
  );
}
