import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { History } from "lucide-react";
import type { CloudboxClient } from "../api";
import type { RunDto } from "../api/types";
import { EmptyState, StateBadge, StateChip } from "../components/ui";
import { errorText, formatBytes, formatDuration, formatTime } from "../lib/format";

const KIND_TEXT: Record<string, string> = {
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

const TRIGGER_TEXT: Record<string, string> = {
  manual: "手动",
  schedule: "计划",
  auto_resume: "日切恢复",
  startup: "启动",
};

function runSummary(r: RunDto): string {
  const s = r.stats;
  const parts: string[] = [];
  if (s.upload) parts.push(`上传 ${s.upload}`);
  if (s.download) parts.push(`下载 ${s.download}`);
  if (s.delete) parts.push(`删除 ${s.delete}`);
  if (s.trash) parts.push(`回收站 ${s.trash}`);
  if (s.mkdir) parts.push(`目录 ${s.mkdir}`);
  if (s.conflict) parts.push(`冲突 ${s.conflict}`);
  if (s.skip) parts.push(`跳过 ${s.skip}`);
  if (s.failed) parts.push(`失败 ${s.failed}`);
  return parts.length ? parts.join(" · ") : "无动作";
}

export default function RunsPage({ client }: { client: CloudboxClient }) {
  const tasksQ = useQuery({ queryKey: ["tasks"], queryFn: () => client.tasksList() });
  const tasks = tasksQ.data ?? [];
  const [taskId, setTaskId] = useState("");
  const [runId, setRunId] = useState<string | null>(null);
  useEffect(() => {
    if (!taskId && tasks.length > 0) setTaskId(tasks[0].id);
  }, [tasks, taskId]);

  const runsQ = useQuery({
    queryKey: ["runs", taskId],
    queryFn: () => client.runsList(taskId, 50),
    enabled: !!taskId,
  });
  const runs = runsQ.data ?? [];
  useEffect(() => {
    if (runs.length > 0 && (!runId || !runs.some((r) => r.id === runId))) setRunId(runs[0].id);
  }, [runs, runId]);

  const actionsQ = useQuery({
    queryKey: ["runActions", runId],
    queryFn: () => client.runActions(runId!),
    enabled: !!runId,
  });
  const run = runs.find((r) => r.id === runId) ?? null;

  return (
    <>
      <aside className="col-left">
        <div className="left-head">
          <h2 className="section-title">运行记录</h2>
          <select className="select" value={taskId} onChange={(e) => { setTaskId(e.target.value); setRunId(null); }}>
            {tasks.map((t) => (
              <option key={t.id} value={t.id}>
                {t.name}
              </option>
            ))}
          </select>
        </div>
        <div className="list">
          {runs.map((r) => (
            <button key={r.id} className={`list-item ${r.id === runId ? "active" : ""}`} onClick={() => setRunId(r.id)}>
              <div className="list-item-title">
                <span>{formatTime(r.startedAt)}</span>
                <StateBadge state={r.state} />
              </div>
              <div className="list-item-sub">
                {TRIGGER_TEXT[r.trigger] ?? r.trigger} · {runSummary(r)}
              </div>
            </button>
          ))}
          {taskId && runs.length === 0 && !runsQ.isLoading && <div className="faint" style={{ padding: "12px 8px" }}>暂无运行记录</div>}
        </div>
      </aside>

      <section className="col-main" style={{ paddingRight: "var(--sp-5)" }}>
        {!run ? (
          <EmptyState icon={<History size={40} />} title="选择一条运行记录" hint="这里展示每次同步的统计摘要与逐文件动作明细。" />
        ) : (
          <>
            <div className="card">
              <div className="card-title">
                <span>运行 {run.id.slice(0, 8)}</span>
                <StateBadge state={run.state} />
              </div>
              <div className="row wrap faint" style={{ gap: "var(--sp-5)" }}>
                <span>触发：{TRIGGER_TEXT[run.trigger] ?? run.trigger}</span>
                <span>开始：{formatTime(run.startedAt)}</span>
                <span>结束：{formatTime(run.finishedAt)}</span>
                <span>耗时：{formatDuration(run.stats.durationMs)}</span>
                <span>本地扫描 {run.stats.filesSeenLocal} / 远端扫描 {run.stats.filesSeenRemote}</span>
                <span>
                  流量：↑{formatBytes(run.stats.bytesUp)} ↓{formatBytes(run.stats.bytesDown)}
                </span>
              </div>
              {run.error && (
                <div className="banner banner-danger" style={{ marginTop: "var(--sp-3)" }}>
                  {run.error}
                </div>
              )}
              {run.pausedReason && run.state.startsWith("paused") && (
                <div className="banner banner-warn" style={{ marginTop: "var(--sp-3)" }}>
                  暂停原因：{JSON.stringify(run.pausedReason)}
                </div>
              )}
            </div>
            <div className="card">
              <div className="card-title">
                <span>动作明细（{actionsQ.data?.length ?? 0}）</span>
              </div>
              {(actionsQ.data ?? []).length === 0 ? (
                <div className="muted">本次运行没有动作。</div>
              ) : (
                <div className="table-wrap">
                  <table className="table">
                    <thead>
                      <tr>
                        <th style={{ width: 48 }}>#</th>
                        <th>动作</th>
                        <th>路径</th>
                        <th className="right">字节</th>
                        <th>状态</th>
                        <th>说明</th>
                      </tr>
                    </thead>
                    <tbody>
                      {(actionsQ.data ?? []).map((a) => (
                        <tr key={a.id}>
                          <td className="faint num">{a.seq + 1}</td>
                          <td>
                            <span className="badge">{KIND_TEXT[a.kind] ?? a.kind}</span>
                          </td>
                          <td className="path" title={a.relPath}>
                            {a.relPath}
                          </td>
                          <td className="right num muted">
                            {a.bytesTotal != null ? `${formatBytes(a.bytesDone)} / ${formatBytes(a.bytesTotal)}` : formatBytes(a.bytesDone)}
                          </td>
                          <td>
                            <StateChip state={a.state} />
                          </td>
                          <td className="faint" style={{ maxWidth: 260 }}>
                            {a.error ?? (a.detail ? String(a.detail.reason ?? "") : "")}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </>
        )}
        {runsQ.error && <div className="banner banner-danger">{errorText(runsQ.error)}</div>}
      </section>
    </>
  );
}
