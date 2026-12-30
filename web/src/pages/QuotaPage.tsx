import { useEffect, useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Gauge, PlusCircle, Save } from "lucide-react";
import type { CloudboxClient } from "../api";
import type { DailyUsageDto, QuotaScope } from "../api/types";
import { EmptyState, ProgressBar } from "../components/ui";
import { useToast } from "../components/toast";
import { bytesToGb, errorText, formatBytes, gbToBytes } from "../lib/format";

function scopeName(scope: QuotaScope): string {
  return scope === "global" ? "全局" : scope === "account" ? "账户" : "任务";
}

export default function QuotaPage({ client }: { client: CloudboxClient }) {
  const toast = useToast();
  const qc = useQueryClient();
  const [limitScope, setLimitScope] = useState<QuotaScope>("global");
  const [limitId, setLimitId] = useState("");
  const [limitGb, setLimitGb] = useState("");
  const [adjScope, setAdjScope] = useState<QuotaScope>("account");
  const [adjId, setAdjId] = useState("");
  const [adjGb, setAdjGb] = useState("");
  const [adjReason, setAdjReason] = useState("");
  const [chartScope, setChartScope] = useState("global:");
  const [rateScope, setRateScope] = useState<"global" | "account">("global");
  const [rateId, setRateId] = useState("");
  const [rateUp, setRateUp] = useState("");
  const [rateDown, setRateDown] = useState("");

  const statusQ = useQuery({ queryKey: ["quotaStatus"], queryFn: () => client.quotaStatus(), refetchInterval: 5000 });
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

  const invalidate = () => {
    qc.invalidateQueries({ queryKey: ["quotaStatus"] });
    qc.invalidateQueries({ queryKey: ["quotaUsage"] });
  };

  const setLimitMut = useMutation({
    mutationFn: () =>
      client.quotaSetLimit({
        scopeType: limitScope,
        scopeId: limitScope === "global" ? "" : limitId,
        dailyLimitBytes: gbToBytes(limitGb),
      }),
    onSuccess: () => {
      toast.success(limitGb.trim() ? "额度已保存" : "已清除该维度额度");
      setLimitGb("");
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });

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
      toast.success("已追加一次性调整");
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
        scopeId: rateScope === "global" ? "" : rateId,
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

  const status = statusQ.data;
  const scopes = status?.scopes ?? [];

  // 图表：按天聚合
  const days = useMemo(() => {
    const map = new Map<string, { up: number; down: number }>();
    for (const u of usageQ.data ?? []) {
      const cur = map.get(u.dayKey) ?? { up: 0, down: 0 };
      cur.up += u.upload;
      cur.down += u.download;
      map.set(u.dayKey, cur);
    }
    // 补齐最近 14 天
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

  const scopeTargets = (scope: QuotaScope) =>
    scope === "global" ? (
      <input className="input" value="—" disabled />
    ) : scope === "account" ? (
      <select className="select" value={limitId || adjId} onChange={() => undefined} disabled style={{ display: "none" }} />
    ) : null;
  void scopeTargets;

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
            hint="可对全局 / 账户 / 任务三个维度分别设置每日额度（上传 + 下载合计）。未设置额度时不限制流量、也不记账。"
          />
        ) : (
          <div className="metric-grid">
            {scopes.map((s) => {
              const name =
                s.scopeType === "global"
                  ? "全局"
                  : s.scopeType === "account"
                    ? accounts.find((a) => a.id === s.scopeId)?.name ?? s.scopeId.slice(0, 8)
                    : tasks.find((t) => t.id === s.scopeId)?.name ?? s.scopeId.slice(0, 8);
              const eff = Math.max(0, s.limit + s.adjusted);
              const ratio = eff > 0 ? s.used / eff : 0;
              const tone = ratio >= 1 ? "danger" : ratio >= 0.8 ? "warn" : undefined;
              return (
                <div key={`${s.scopeType}:${s.scopeId}`} className="metric-card">
                  <div className="metric-label">
                    <span>
                      {scopeName(s.scopeType)} · {name}
                    </span>
                    <span className={`badge ${ratio >= 1 ? "badge-red" : ratio >= 0.8 ? "badge-orange" : "badge-blue"}`}>
                      {ratio >= 1 ? "已用尽" : ratio >= 0.8 ? "接近上限" : "正常"}
                    </span>
                  </div>
                  <div className="metric-value num">
                    {formatBytes(s.used)} <small>/ {formatBytes(eff)}</small>
                  </div>
                  <ProgressBar value={s.used} max={Math.max(1, eff)} tone={tone} />
                  <div className="faint num">
                    上传 {formatBytes(s.usedUpload)} · 下载 {formatBytes(s.usedDownload)} · 剩余 {formatBytes(s.remaining)}
                    {s.adjusted !== 0 ? ` · 调整 ${bytesToGb(s.adjusted)} GB` : ""}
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
          <select className="select" style={{ width: 200, height: 30 }} value={chartScope} onChange={(e) => setChartScope(e.target.value)}>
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
              <div className="bar-col" key={d.day} title={`${d.day}\n上传 ${formatBytes(d.up)} · 下载 ${formatBytes(d.down)}`}>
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
            上传
          </span>
          <span>
            <i style={{ background: "#8bbcff" }} />
            下载
          </span>
          <span className="faint">峰值 {formatBytes(maxDay)}</span>
        </div>
      </div>

      <div className="row" style={{ alignItems: "flex-start", flexWrap: "wrap" }}>
        <div className="card" style={{ flex: "1 1 320px" }}>
          <div className="card-title">
            <span>设置每日额度</span>
          </div>
          <div className="stack-sm">
            <div className="row">
              <select className="select" style={{ width: 110 }} value={limitScope} onChange={(e) => { setLimitScope(e.target.value as QuotaScope); setLimitId(""); }}>
                <option value="global">全局</option>
                <option value="account">账户</option>
                <option value="task">任务</option>
              </select>
              {limitScope === "account" && (
                <select className="select" value={limitId} onChange={(e) => setLimitId(e.target.value)}>
                  {accounts.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.name}
                    </option>
                  ))}
                </select>
              )}
              {limitScope === "task" && (
                <select className="select" value={limitId} onChange={(e) => setLimitId(e.target.value)}>
                  {tasks.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.name}
                    </option>
                  ))}
                </select>
              )}
            </div>
            <div className="input-wrap">
              <input className="input with-suffix" inputMode="decimal" placeholder="每日额度（留空表示清除限制）" value={limitGb} onChange={(e) => setLimitGb(e.target.value)} />
              <span className="input-suffix">GB / 天</span>
            </div>
            <button className="btn btn-primary" disabled={setLimitMut.isPending || (limitScope !== "global" && !limitId)} onClick={() => setLimitMut.mutate()}>
              <Save size={15} /> 保存额度
            </button>
          </div>
        </div>

        <div className="card" style={{ flex: "1 1 320px" }}>
          <div className="card-title">
            <span>一次性调整（仅当日）</span>
          </div>
          <div className="stack-sm">
            <div className="row">
              <select className="select" style={{ width: 110 }} value={adjScope} onChange={(e) => { setAdjScope(e.target.value as QuotaScope); setAdjId(""); }}>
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
            <input className="input" placeholder="追加 GB（可为负数）" inputMode="decimal" value={adjGb} onChange={(e) => setAdjGb(e.target.value)} />
            <input className="input" placeholder="原因（可选）" value={adjReason} onChange={(e) => setAdjReason(e.target.value)} />
            <button className="btn" disabled={adjustMut.isPending || !adjId && adjScope !== "global"} onClick={() => adjustMut.mutate()}>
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
              <select className="select" style={{ width: 110 }} value={rateScope} onChange={(e) => setRateScope(e.target.value as "global" | "account")}>
                <option value="global">全局</option>
                <option value="account">账户</option>
              </select>
              {rateScope === "account" && (
                <select className="select" value={rateId || accounts[0]?.id || ""} onChange={(e) => setRateId(e.target.value)}>
                  {accounts.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.name}
                    </option>
                  ))}
                </select>
              )}
            </div>
            <div className="row">
              <input className="input" placeholder="上传 KB/s（空=不限）" inputMode="numeric" value={rateUp} onChange={(e) => setRateUp(e.target.value)} />
              <input className="input" placeholder="下载 KB/s（空=不限）" inputMode="numeric" value={rateDown} onChange={(e) => setRateDown(e.target.value)} />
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
        提示：仅当至少一个维度设置了每日额度时才会记账（统计的是文件内容负载字节，上传 + 下载合计）。
      </div>
    );
  }
  return null;
}
