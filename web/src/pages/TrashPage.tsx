import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Eraser, RotateCcw, Trash2 } from "lucide-react";
import type { CloudboxClient } from "../api";
import type { RestoreConflict, TrashEntryDto, TrashSide } from "../api/types";
import { ConfirmDialog, EmptyState } from "../components/ui";
import { useToast } from "../components/toast";
import { errorText, formatBytes, formatTime } from "../lib/format";

export default function TrashPage({ client }: { client: CloudboxClient }) {
  const toast = useToast();
  const qc = useQueryClient();
  const [taskId, setTaskId] = useState("");
  const [side, setSide] = useState<"" | TrashSide>("");
  const [state, setState] = useState("present");
  const [purgeTarget, setPurgeTarget] = useState<TrashEntryDto | null>(null);
  const [restoreTarget, setRestoreTarget] = useState<TrashEntryDto | null>(null);

  const tasksQ = useQuery({ queryKey: ["tasks"], queryFn: () => client.tasksList() });
  const trashQ = useQuery({
    queryKey: ["trash", taskId, side, state],
    queryFn: () => client.trashList({ taskId: taskId || undefined, side, state }),
  });
  const entries = trashQ.data ?? [];
  const tasks = tasksQ.data ?? [];
  const taskName = useMemo(() => {
    const m = new Map(tasks.map((t) => [t.id, t.name]));
    return (id: string) => m.get(id) ?? id.slice(0, 8);
  }, [tasks]);

  const invalidate = () => qc.invalidateQueries({ queryKey: ["trash"] });

  const restoreMut = useMutation({
    mutationFn: ({ id, mode }: { id: string; mode: RestoreConflict }) => client.trashRestore(id, mode),
    onSuccess: (r) => {
      toast.success(`已恢复到 ${r.restoredPath}`);
      setRestoreTarget(null);
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });
  const purgeMut = useMutation({
    mutationFn: (id: string) => client.trashPurge(id),
    onSuccess: () => {
      toast.success("已彻底删除");
      setPurgeTarget(null);
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });
  const purgeExpiredMut = useMutation({
    mutationFn: () => client.trashPurgeExpired(taskId || undefined),
    onSuccess: (r) => {
      toast.success(`清理完成：彻底删除 ${r.purged} 项，释放 ${formatBytes(r.freedBytes)}`);
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });

  const rows = entries.filter((e) => (state ? e.state === state : true));

  return (
    <>
      <section className="col-main" style={{ paddingRight: "var(--sp-5)" }}>
        <div className="card">
          <div className="card-title">
            <span>回收站</span>
            <button className="btn btn-sm" onClick={() => purgeExpiredMut.mutate()} disabled={purgeExpiredMut.isPending}>
              <Eraser size={14} /> 清理过期 / 超容量
            </button>
          </div>
          <div className="row wrap">
            <div>
              <label className="small-label">任务</label>
              <select className="select" style={{ width: 180 }} value={taskId} onChange={(e) => setTaskId(e.target.value)}>
                <option value="">全部任务</option>
                {tasks.map((t) => (
                  <option key={t.id} value={t.id}>
                    {t.name}
                  </option>
                ))}
              </select>
            </div>
            <div>
              <label className="small-label">位置</label>
              <select className="select" style={{ width: 130 }} value={side} onChange={(e) => setSide(e.target.value as "" | TrashSide)}>
                <option value="">全部</option>
                <option value="local">本地</option>
                <option value="remote">远端</option>
              </select>
            </div>
            <div>
              <label className="small-label">状态</label>
              <select className="select" style={{ width: 130 }} value={state} onChange={(e) => setState(e.target.value)}>
                <option value="present">在回收站中</option>
                <option value="restored">已恢复</option>
                <option value="purged">已彻底删除</option>
                <option value="">全部</option>
              </select>
            </div>
          </div>
        </div>

        <div className="card" style={{ flex: 1, display: "flex", flexDirection: "column" }}>
          {rows.length === 0 ? (
            <EmptyState
              icon={<Trash2 size={40} />}
              title="回收站为空"
              hint="当同步触发删除且删除策略为“移入回收站”时，被删除的文件会出现在这里，可在保留期内恢复。"
            />
          ) : (
            <div className="table-wrap">
              <table className="table">
                <thead>
                  <tr>
                    <th>原路径</th>
                    <th>位置</th>
                    <th>来源</th>
                    <th className="right">大小</th>
                    <th>删除时间</th>
                    <th>过期时间</th>
                    <th>状态</th>
                    <th className="right">操作</th>
                  </tr>
                </thead>
                <tbody>
                  {rows.map((e) => (
                    <tr key={e.id}>
                      <td>
                        <div className="path" title={e.originalRelPath}>
                          {e.originalRelPath}
                        </div>
                        <div className="faint">{taskName(e.taskId)}</div>
                      </td>
                      <td>
                        <span className="badge">{e.side === "local" ? "本地" : "远端"}</span>
                      </td>
                      <td className="faint">
                        {e.origin === "local_delete" ? "本地删除" : e.origin === "remote_delete" ? "远端删除" : "手动"}
                      </td>
                      <td className="right num muted">{formatBytes(e.sizeBytes)}</td>
                      <td className="muted num">{formatTime(e.deletedAt)}</td>
                      <td className="muted num">{e.state === "present" ? formatTime(e.expiresAt) : "-"}</td>
                      <td>
                        <span className={`badge ${e.state === "present" ? "badge-blue" : e.state === "restored" ? "badge-green" : ""}`}>
                          {e.state === "present" ? "在回收站" : e.state === "restored" ? "已恢复" : "已清除"}
                        </span>
                      </td>
                      <td className="right">
                        {e.state === "present" && (
                          <div className="row" style={{ justifyContent: "flex-end" }}>
                            <button className="btn btn-sm" onClick={() => setRestoreTarget(e)}>
                              <RotateCcw size={13} /> 恢复
                            </button>
                            <button className="btn btn-sm btn-danger" onClick={() => setPurgeTarget(e)}>
                              <Trash2 size={13} /> 彻底删除
                            </button>
                          </div>
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </section>

      {restoreTarget && (
        <ConfirmDialog
          title="恢复文件"
          confirmText="恢复（原路径被占用时自动改名）"
          loading={restoreMut.isPending}
          onCancel={() => setRestoreTarget(null)}
          onConfirm={() => restoreMut.mutate({ id: restoreTarget.id, mode: "rename" })}
        >
          <div>
            将 <span className="mono">{restoreTarget.originalRelPath}</span> 从
            {restoreTarget.side === "local" ? "本地" : "远端"}回收站恢复到原路径。若原路径已被占用，将以
            <span className="mono"> .restored-时间戳 </span> 后缀保存。恢复后下一次同步会把该文件当作新文件重新对齐到另一端。
          </div>
        </ConfirmDialog>
      )}
      {purgeTarget && (
        <ConfirmDialog
          title="彻底删除"
          danger
          confirmText="彻底删除"
          loading={purgeMut.isPending}
          onCancel={() => setPurgeTarget(null)}
          onConfirm={() => purgeMut.mutate(purgeTarget.id)}
        >
          <div>确定要永久删除回收站中的「{purgeTarget.originalRelPath}」吗？此操作不可恢复。</div>
        </ConfirmDialog>
      )}
    </>
  );
}
