import { useEffect, useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Gauge, PencilLine, PlusCircle, Save, Trash2 } from "lucide-react";
import type { CloudboxClient } from "../api";
import type { DailyUsageDto, QuotaScope, QuotaScopeStatus } from "../api/types";
import { EmptyState, ProgressBar } from "../components/ui";
import { useToast } from "../components/toast";
import { bytesToGb, errorText, formatBytes } from "../lib/format";

function scopeName(scope: QuotaScope): string {
  return scope === "global" ? "全局" : scope === "account" ? "账户" : "任务";
}

/** 解析 GB 输入：留空 = null（不限）；非法/非正数抛错。 */
function parseGb(raw: string): number | null {
  const t = raw.trim();
  if (!t) return null;
  const n = Number(t);
  if (!Number.isFinite(n) || n <= 0) {
    throw new Error("额度必须为正数（单位 GB），留空表示不限");
  }
  return Math.round(n * 1024 * 1024 * 1024);
}

function toGbInput(v: number | null | undefined): string {
  if (v === null || v === undefined || v <= 0) return "";
  return bytesToGb(v);
}

interface ProgressRow {
  label: string;
  used: number;
  /** 原始限额（null = 不限） */
  limit: number | null;
  /** 有效限额（总流量含一次性调整） */
  effective: number | null;
  remaining: number | null;
  adjusted?: number;
}

function LimitLine({ row }: { row: ProgressRow }) {
  if (row.effective === null) {
    return (
      <div className="faint num" style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
        <span>{row.label}</span>
        <span>
          已用 {formatBytes(row.used)} · 不限
        </span>
      </div>
    );
  }
  const ratio = row.effective > 0 ? row.used / row.effective : row.used > 0 ? 1 : 0;
  const tone = ratio >= 1 ? "danger" : ratio >= 0.8 ? "warn" : undefined;
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
      <div className="faint num" style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
        <span>
          {row.label} · 剩余 {formatBytes(row.remaining ?? 0)}
          {row.adjusted ? `（调整 ${bytesToGb(row.adjusted)} GB）` : ""}
        </span>
        <span>
          {formatBytes(row.used)} / {formatBytes(row.effective)}
        </span>
      </div>
      <ProgressBar value={row.used} max={Math.max(1, row.effective)} tone={tone} />
    </div>
  );
}

function statusRows(s: QuotaScopeStatus): { rows: ProgressRow[]; level: "danger" | "warn" | "ok" } {
  const effectiveTotal = s.limit !== null ? Math.max(0, s.limit + s.adjusted) : null;
  const rows: ProgressRow[] = [
    {
      label: "总流量（上行+下行）",
      used: s.used,
      limit: s.limit,
      effective: effectiveTotal,
      remaining: s.remaining,
      adjusted: s.adjusted,
    },
    {
      label: "上行",
      used: s.usedUpload,
      limit: s.uploadLimit,
      effective: s.uploadLimit,
      remaining: s.uploadRemaining,
    },
    {
      label: "下行",
      used: s.usedDownload,
      limit: s.downloadLimit,
      effective: s.downloadLimit,
      remaining: s.downloadRemaining,
    },
  ];
  let level: "danger" | "warn" | "ok" = "ok";
  for (const r of rows) {
    if (r.effective === null) continue;
    const ratio = r.effective > 0 ? r.used / r.effective : r.used > 0 ? 1 : 0;
    if (ratio >= 1 || (r.remaining !== null && r.remaining <= 0 && r.effective > 0)) level = "danger";
    else if (ratio >= 0.8 && level === "ok") level = "warn";
  }
  return { rows, level };
}


export default function QuotaPage({ client }: { client: CloudboxClient }) {
  const toast = useToast();
  const qc = useQueryClient();
  const [limitScope, setLimitScope] = useState<QuotaScope>("global");
  const [limitId, setLimitId] = useState("");
  const [formTotal, setFormTotal] = useState("");
  const [formUp, setFormUp] = useState("");
  const [formDown, setFormDown] = useState("");
  const [loadedKey, setLoadedKey] = useState("");
  const [adjScope, setAdjScope] = useState<QuotaScope>("account");
  const [adjId, setAdjId] = useState("");
  const [adjGb, setAdjGb] = useState("");
  const [adjReason, setAdjReason] = useState("");
  const [chartScope, setChartScope] = useState("global:");
  const [rateScope, setRateScope] = useState<"global" | "account">("global");
  const [rateId, setRateId] = useState("");
  const [rateUp, setRateUp] = useState("");
  const [rateDown, setRateDown] = useState("");

  const statusQ = useQuery({
    queryKey: ["quotaStatus"],
    queryFn: () => client.quotaStatus(),
    refetchInterval: 5000,
  });
  const accountsQ = useQuery({ queryKey: ["accounts"], queryFn: () => client.accountsList() });
  const tasksQ = useQuery({ queryKey: ["tasks"], queryFn: () => client.tasksList() });
  const ratesQ = useQuery({ queryKey: ["rateLimits"], queryFn: () => client.rateLimitsGet() });

  const [chartType, chartId] = useMemo(() => {
    const [t, ...rest] = chartScope.split(":");
    return [t as QuotaScope, rest.join(":")] as const;
  }, [chartScope]);
  const usageQ = useQuery({
    queryKey: ["quotaUsage", chartScope],
    queryFn: () => client.quotaUsage(14, chartType, chartId),
  });

  const accounts = accountsQ.data ?? [];
  const tasks = tasksQ.data ?? [];
  const status = statusQ.data;
  const scopes = status?.scopes ?? [];

  useEffect(() => {
    if (limitScope === "account" && !limitId && accounts.length > 0) setLimitId(accounts[0].id);
    if (limitScope === "task" && !limitId && tasks.length > 0) setLimitId(tasks[0].id);
    if (limitScope === "global") setLimitId("");
  }, [limitScope, accounts, tasks, limitId]);
  useEffect(() => {
    if (adjScope === "account" && !adjId && accounts.length > 0) setAdjId(accounts[0].id);
    if (adjScope === "task" && !adjId && tasks.length > 0) setAdjId(tasks[0].id);
    if (adjScope === "global") setAdjId("");
  }, [adjScope, accounts, tasks, adjId]);

  // 选中的作用域变化时，从当前额度状态回填三个维度的输入框（便于修改已有额度）
  const selectionKey = `${limitScope}:${limitId}`;
  useEffect(() => {
    if (!status) return;
    if (loadedKey === selectionKey) return;
    const found = status.scopes.find(
      (s) => s.scopeType === limitScope && (limitScope === "global" || s.scopeId === limitId),
    );
    if (found) {
      setFormTotal(toGbInput(found.limit));
      setFormUp(toGbInput(found.uploadLimit));
      setFormDown(toGbInput(found.downloadLimit));
    } else {
      setFormTotal("");
      setFormUp("");
      setFormDown("");
    }
    setLoadedKey(selectionKey);
  }, [selectionKey, status, loadedKey, limitScope, limitId]);

  const invalidate = () => {
    qc.invalidateQueries({ queryKey: ["quotaStatus"] });
    qc.invalidateQueries({ queryKey: ["quotaUsage"] });
  };

  const setLimitMut = useMutation({
    mutationFn: (payload: { total: number | null; up: number | null; down: number | null }) =>
      client.quotaSetLimit({
        scopeType: limitScope,
        scopeId: limitScope === "global" ? "" : limitId,
        dailyLimitBytes: payload.total,
        uploadLimitBytes: payload.up,
        downloadLimitBytes: payload.down,
      }),
    onSuccess: () => {
      toast.success("额度已保存");
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });

  const saveLimit = () => {
    try {
      const payload = {
        total: parseGb(formTotal),
        up: parseGb(formUp),
        down: parseGb(formDown),
      };
      if (payload.total === null && payload.up === null && payload.down === null) {
        toast.error("三个维度均为空：将清除该维度的全部额度限制（点击“清除限额”可执行）");
        return;
      }
      setLimitMut.mutate(payload);
    } catch (e) {
      toast.error(errorText(e));
    }
  };
  const clearLimit = () => setLimitMut.mutate({ total: null, up: null, down: null });

  const editScope = (s: QuotaScopeStatus) => {
    setLimitScope(s.scopeType);
    setLimitId(s.scopeType === "global" ? "" : s.scopeId);
    setFormTotal(toGbInput(s.limit));
    setFormUp(toGbInput(s.uploadLimit));
    setFormDown(toGbInput(s.downloadLimit));
    setLoadedKey(`${s.scopeType}:${s.scopeType === "global" ? "" : s.scopeId}`);
  };

  const adjustMut = useMutation({
    mutationFn: () => {
      const n = Number(adjGb);
      if (!Number.isFinite(n) || n === 0) throw new Error("请输入非 0 的调整量（单位 GB，可为负）");
      return client.quotaAdjust({
        scopeType: adjScope,
        scopeId: adjScope === "global" ? "" : adjId,
        extraBytes: Math.round(n * 1024 * 1024 * 1024),
        reason: adjReason.trim() || undefined,
      });
    },
    onSuccess: () => {
      toast.success("已追加一次性调整（作用于总流量额度）");
      setAdjGb("");
      setAdjReason("");
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });

  const rateMut = useMutation({
    mutationFn: () =>
      client.rateLimitsSet({
        scopeType: rateScope,
        scopeId: rateScope === "global" ? "" : rateId || accounts[0]?.id || "",
        uploadBps: rateUp.trim() ? Math.round(Number(rateUp) * 1024) : null,
        downloadBps: rateDown.trim() ? Math.round(Number(rateDown) * 1024) : null,
      }),
    onSuccess: () => {
      toast.success("限速设置已保存（留空表示不限速）");
      setRateUp("");
      setRateDown("");
      qc.invalidateQueries({ queryKey: ["rateLimits"] });
    },
    onError: (e) => toast.error(errorText(e)),
  });

  // 图表：按天聚合
  const days = useMemo(() => {
    const map = new Map<string, { up: number; down: number }>();
    for (const u of usageQ.data ?? []) {
      const cur = map.get(u.dayKey) ?? { up: 0, down: 0 };
      cur.up += u.upload;
      cur.down += u.download;
      map.set(u.dayKey, cur);
    }
    const out: { day: string; up: number; down: number }[] = [];
    const now = new Date();
    for (let i = 13; i >= 0; i--) {
      const d = new Date(now.getTime() - i * 86_400_000);
      const key = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
      const v = map.get(key) ?? { up: 0, down: 0 };
      out.push({ day: key, up: v.up, down: v.down });
    }
    return out;
  }, [usageQ.data]);
  const maxDay = Math.max(1, ...days.map((d) => d.up + d.down));

  const scopeDisplayName = (s: QuotaScopeStatus) =>
    s.scopeType === "global"
      ? "全局"
      : s.scopeType === "account"
        ? accounts.find((a) => a.id === s.scopeId)?.name ?? s.scopeId.slice(0, 8)
        : tasks.find((t) => t.id === s.scopeId)?.name ?? s.scopeId.slice(0, 8);

  return (
    <section className="col-main" style={{ paddingRight: "var(--sp-5)" }}>
      <div className="card">
        <div className="card-title">
          <span>今日流量额度</span>
          <span className="faint">
            {status ? `日切日期 ${status.dayKey} · 时区 ${status.tz} · 重置 ${status.resetHour}:00` : ""}
          </span>
        </div>
        {scopes.length === 0 ? (
          <EmptyState
            icon={<Gauge size={36} />}
            title="尚未设置流量额度"
            hint="可对全局 / 账户 / 任务三个维度分别设置每日额度，每个维度支持 总流量（上行+下行）、上行、下行 三个独立限额（留空 = 不限）；任一限额用尽即在分块边界暂停，次日自动续传。"
          />
        ) : (
          <div className="metric-grid">
            {scopes.map((s) => {
              const { rows, level } = statusRows(s);
              return (
                <div key={`${s.scopeType}:${s.scopeId}`} className="metric-card">
                  <div className="metric-label">
                    <span>
                      {scopeName(s.scopeType)} · {scopeDisplayName(s)}
                    </span>
                    <span className="row" style={{ gap: 6 }}>
                      <span
                        className={`badge ${level === "danger" ? "badge-red" : level === "warn" ? "badge-orange" : "badge-blue"}`}
                      >
                        {level === "danger" ? "已用尽" : level === "warn" ? "接近上限" : "正常"}
                      </span>
                      <button
                        className="btn btn-sm"
                        title="填入下方表单以修改该维度额度"
                        onClick={() => editScope(s)}
                      >
                        <PencilLine size={12} /> 修改
                      </button>
                    </span>
                  </div>
                  <div className="metric-value num">
                    {formatBytes(s.used)}
                    <small>
                      {" "}
                      / {s.limit !== null ? formatBytes(Math.max(0, s.limit + s.adjusted)) : "不限"}
                    </small>
                  </div>
                  <div className="stack-sm" style={{ gap: 8 }}>
                    {rows.map((r) => (
                      <LimitLine key={r.label} row={r} />
                    ))}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      <div className="card">
        <div className="card-title">
          <span>近 14 天用量</span>
          <select
            className="select"
            style={{ width: 200, height: 30 }}
            value={chartScope}
            onChange={(e) => setChartScope(e.target.value)}
          >
            <option value="global:">全局合计</option>
            {accounts.map((a) => (
              <option key={a.id} value={`account:${a.id}`}>
                账户 · {a.name}
              </option>
            ))}
            {tasks.map((t) => (
              <option key={t.id} value={`task:${t.id}`}>
                任务 · {t.name}
              </option>
            ))}
          </select>
        </div>
        <div className="bars" role="img" aria-label="近 14 天流量柱状图">
          {days.map((d) => {
            const total = d.up + d.down;
            const h = Math.max(2, (total / maxDay) * 130);
            const upH = total > 0 ? (d.up / total) * h : 0;
            const downH = h - upH;
            return (
              <div
                className="bar-col"
                key={d.day}
                title={`${d.day}\n上传 ${formatBytes(d.up)} · 下载 ${formatBytes(d.down)}`}
              >
                <div className="bar-stack" style={{ height: `${h}px` }}>
                  <div className="bar-up" style={{ height: `${upH}px` }} />
                  <div className="bar-down" style={{ height: `${downH}px` }} />
                </div>
                <span className="bar-label">{d.day.slice(5)}</span>
              </div>
            );
          })}
        </div>
        <div className="legend">
          <span>
            <i style={{ background: "var(--primary)" }} />
            上传（上行）
          </span>
          <span>
            <i style={{ background: "#8bbcff" }} />
            下载（下行）
          </span>
          <span className="faint">峰值 {formatBytes(maxDay)}</span>
        </div>
      </div>

      <div className="row" style={{ alignItems: "flex-start", flexWrap: "wrap" }}>
        <div className="card" style={{ flex: "1 1 340px" }}>
          <div className="card-title">
            <span>设置 / 修改每日额度</span>
            <span className="faint">留空 = 该维度不限</span>
          </div>
          <div className="stack-sm">
            <div className="row">
              <select
                className="select"
                style={{ width: 110 }}
                value={limitScope}
                onChange={(e) => {
                  setLimitScope(e.target.value as QuotaScope);
                  setLimitId("");
                  setLoadedKey("");
                }}
              >
                <option value="global">全局</option>
                <option value="account">账户</option>
                <option value="task">任务</option>
              </select>
              {limitScope === "account" && (
                <select
                  className="select"
                  value={limitId}
                  onChange={(e) => {
                    setLimitId(e.target.value);
                    setLoadedKey("");
                  }}
                >
                  {accounts.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.name}
                    </option>
                  ))}
                </select>
              )}
              {limitScope === "task" && (
                <select
                  className="select"
                  value={limitId}
                  onChange={(e) => {
                    setLimitId(e.target.value);
                    setLoadedKey("");
                  }}
                >
                  {tasks.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.name}
                    </option>
                  ))}
                </select>
              )}
            </div>
            <div className="input-wrap">
              <input
                className="input with-suffix"
                inputMode="decimal"
                placeholder="总流量（上行 + 下行）每日额度"
                value={formTotal}
                onChange={(e) => setFormTotal(e.target.value)}
              />
              <span className="input-suffix">GB / 天</span>
            </div>
            <div className="input-wrap">
              <input
                className="input with-suffix"
                inputMode="decimal"
                placeholder="上行（上传）每日额度"
                value={formUp}
                onChange={(e) => setFormUp(e.target.value)}
              />
              <span className="input-suffix">GB / 天</span>
            </div>
            <div className="input-wrap">
              <input
                className="input with-suffix"
                inputMode="decimal"
                placeholder="下行（下载）每日额度"
                value={formDown}
                onChange={(e) => setFormDown(e.target.value)}
              />
              <span className="input-suffix">GB / 天</span>
            </div>
            <div className="row">
              <button
                className="btn btn-primary"
                style={{ flex: 1 }}
                disabled={setLimitMut.isPending || (limitScope !== "global" && !limitId)}
                onClick={saveLimit}
              >
                <Save size={15} /> 保存额度
              </button>
              <button
                className="btn btn-danger"
                disabled={setLimitMut.isPending || (limitScope !== "global" && !limitId)}
                onClick={clearLimit}
              >
                <Trash2 size={14} /> 清除该维度限额
              </button>
            </div>
          </div>
          <div className="faint" style={{ marginTop: 8 }}>
            三个维度同时生效、各自独立：上行耗尽只暂停上传，下行耗尽只暂停下载，总流量按「上行 + 下行」合计；修改已有额度后直接保存即可覆盖。
          </div>
        </div>

        <div className="card" style={{ flex: "1 1 320px" }}>
          <div className="card-title">
            <span>一次性调整（仅当日 · 作用于总流量）</span>
          </div>
          <div className="stack-sm">
            <div className="row">
              <select
                className="select"
                style={{ width: 110 }}
                value={adjScope}
                onChange={(e) => {
                  setAdjScope(e.target.value as QuotaScope);
                  setAdjId("");
                }}
              >
                <option value="global">全局</option>
                <option value="account">账户</option>
                <option value="task">任务</option>
              </select>
              {adjScope === "account" && (
                <select className="select" value={adjId} onChange={(e) => setAdjId(e.target.value)}>
                  {accounts.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.name}
                    </option>
                  ))}
                </select>
              )}
              {adjScope === "task" && (
                <select className="select" value={adjId} onChange={(e) => setAdjId(e.target.value)}>
                  {tasks.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.name}
                    </option>
                  ))}
                </select>
              )}
            </div>
            <input
              className="input"
              placeholder="追加 GB（可为负数）"
              inputMode="decimal"
              value={adjGb}
              onChange={(e) => setAdjGb(e.target.value)}
            />
            <input
              className="input"
              placeholder="原因（可选）"
              value={adjReason}
              onChange={(e) => setAdjReason(e.target.value)}
            />
            <button
              className="btn"
              disabled={adjustMut.isPending || (!adjId && adjScope !== "global")}
              onClick={() => adjustMut.mutate()}
            >
              <PlusCircle size={15} /> 追加调整
            </button>
          </div>
        </div>

        <div className="card" style={{ flex: "1 1 320px" }}>
          <div className="card-title">
            <span>带宽限速（令牌桶）</span>
          </div>
          <div className="stack-sm">
            <div className="row">
              <select
                className="select"
                style={{ width: 110 }}
                value={rateScope}
                onChange={(e) => setRateScope(e.target.value as "global" | "account")}
              >
                <option value="global">全局</option>
                <option value="account">账户</option>
              </select>
              {rateScope === "account" && (
                <select
                  className="select"
                  value={rateId || accounts[0]?.id || ""}
                  onChange={(e) => setRateId(e.target.value)}
                >
                  {accounts.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.name}
                    </option>
                  ))}
                </select>
              )}
            </div>
            <div className="row">
              <input
                className="input"
                placeholder="上传 KB/s（空=不限）"
                inputMode="numeric"
                value={rateUp}
                onChange={(e) => setRateUp(e.target.value)}
              />
              <input
                className="input"
                placeholder="下载 KB/s（空=不限）"
                inputMode="numeric"
                value={rateDown}
                onChange={(e) => setRateDown(e.target.value)}
              />
            </div>
            <button className="btn" disabled={rateMut.isPending} onClick={() => rateMut.mutate()}>
              <Save size={15} /> 保存限速
            </button>
            <div className="faint">
              {(ratesQ.data ?? []).length === 0
                ? "当前未配置限速"
                : (ratesQ.data ?? [])
                    .map(
                      (r) =>
                        `${r.scopeType === "global" ? "全局" : accounts.find((a) => a.id === r.scopeId)?.name ?? r.scopeId.slice(0, 8)}：↑${r.uploadBps ? `${Math.round(r.uploadBps / 1024)}KB/s` : "不限"} ↓${r.downloadBps ? `${Math.round(r.downloadBps / 1024)}KB/s` : "不限"}`,
                    )
                    .join("；")}
            </div>
          </div>
        </div>
      </div>

      <UsageHint data={usageQ.data} />
    </section>
  );
}

function UsageHint({ data }: { data: DailyUsageDto[] | undefined }) {
  if (!data || data.length === 0) {
    return (
      <div className="faint">
        提示：仅当至少一个维度设置了每日额度时才会记账（统计的是文件内容负载字节，上行 = 上传、下行 = 下载）。
      </div>
    );
  }
  return null;
}
