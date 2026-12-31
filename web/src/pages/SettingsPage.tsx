import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { KeyRound, Power, Save } from "lucide-react";
import type { CloudboxClient } from "../api";
import { getStoredToken, setStoredToken } from "../api/http";
import { useToast } from "../components/toast";
import { errorText } from "../lib/format";

interface SForm {
  quotaTimezone: string;
  quotaResetHour: string;
  trashDirName: string;
  partDirName: string;
  maxWorkers: string;
  retryMax: string;
  logLevel: string;
  trashRetentionDaysDefault: string;
}

export default function SettingsPage({ client }: { client: CloudboxClient }) {
  const toast = useToast();
  const qc = useQueryClient();
  const settingsQ = useQuery({ queryKey: ["settings"], queryFn: () => client.settingsGet() });
  const [form, setForm] = useState<SForm | null>(null);
  const [token, setToken] = useState(getStoredToken());

  const autostartQ = useQuery({
    queryKey: ["autostart"],
    queryFn: () => client.autostartGet(),
    enabled: client.kind === "tauri",
    retry: false,
  });
  const autostartMut = useMutation({
    mutationFn: (enabled: boolean) => client.autostartSet(enabled),
    onSuccess: (enabled) => {
      qc.setQueryData(["autostart"], enabled);
      toast.success(enabled ? "已开启开机自启" : "已关闭开机自启");
    },
    onError: (e) => toast.error(errorText(e)),
  });

  useEffect(() => {
    const s = settingsQ.data;
    if (s) {
      setForm({
        quotaTimezone: s.quotaTimezone,
        quotaResetHour: String(s.quotaResetHour),
        trashDirName: s.trashDirName,
        partDirName: s.partDirName,
        maxWorkers: String(s.maxWorkers),
        retryMax: String(s.retryMax),
        logLevel: s.logLevel,
        trashRetentionDaysDefault: String(s.trashRetentionDaysDefault),
      });
    }
  }, [settingsQ.data]);

  const saveMut = useMutation({
    mutationFn: (f: SForm) =>
      client.settingsUpdate({
        quotaTimezone: f.quotaTimezone.trim(),
        quotaResetHour: Math.min(23, Math.max(0, parseInt(f.quotaResetHour || "0", 10) || 0)),
        trashDirName: f.trashDirName.trim(),
        partDirName: f.partDirName.trim(),
        maxWorkers: Math.max(1, parseInt(f.maxWorkers || "8", 10) || 8),
        retryMax: Math.min(10, Math.max(0, parseInt(f.retryMax || "3", 10) || 3)),
        logLevel: f.logLevel,
        trashRetentionDaysDefault: Math.max(1, parseInt(f.trashRetentionDaysDefault || "30", 10) || 30),
      }),
    onSuccess: () => {
      toast.success("设置已保存");
      qc.invalidateQueries({ queryKey: ["settings"] });
      qc.invalidateQueries({ queryKey: ["quotaStatus"] });
    },
    onError: (e) => toast.error(errorText(e)),
  });

  const s = settingsQ.data;

  return (
    <section className="col-main" style={{ paddingRight: "var(--sp-5)", maxWidth: 860 }}>
      <div className="card">
        <div className="card-title">
          <span>运行设置</span>
        </div>
        {!form ? (
          <div className="muted">加载中…</div>
        ) : (
          <>
            <div className="form-grid">
              <div>
                <label className="small-label">额度时区（IANA，留空用系统时区）</label>
                <input className="input" placeholder="Asia/Shanghai" value={form.quotaTimezone} onChange={(e) => setForm({ ...form, quotaTimezone: e.target.value })} />
              </div>
              <div>
                <label className="small-label">额度日切小时（0-23，0 表示自然日零点）</label>
                <input className="input" value={form.quotaResetHour} onChange={(e) => setForm({ ...form, quotaResetHour: e.target.value.replace(/[^0-9]/g, "") })} />
              </div>
              <div>
                <label className="small-label">回收站目录名（同步根下）</label>
                <input className="input mono" value={form.trashDirName} onChange={(e) => setForm({ ...form, trashDirName: e.target.value })} />
              </div>
              <div>
                <label className="small-label">临时文件目录名（同步根下）</label>
                <input className="input mono" value={form.partDirName} onChange={(e) => setForm({ ...form, partDirName: e.target.value })} />
              </div>
              <div>
                <label className="small-label">默认回收站保留天数</label>
                <input className="input" value={form.trashRetentionDaysDefault} onChange={(e) => setForm({ ...form, trashRetentionDaysDefault: e.target.value.replace(/[^0-9]/g, "") })} />
              </div>
              <div>
                <label className="small-label">最大并发工作数</label>
                <input className="input" value={form.maxWorkers} onChange={(e) => setForm({ ...form, maxWorkers: e.target.value.replace(/[^0-9]/g, "") })} />
              </div>
              <div>
                <label className="small-label">失败重试次数（指数退避 250ms/1s/4s）</label>
                <input className="input" value={form.retryMax} onChange={(e) => setForm({ ...form, retryMax: e.target.value.replace(/[^0-9]/g, "") })} />
              </div>
              <div>
                <label className="small-label">日志级别</label>
                <select className="select" value={form.logLevel} onChange={(e) => setForm({ ...form, logLevel: e.target.value })}>
                  {["trace", "debug", "info", "warn", "error"].map((l) => (
                    <option key={l} value={l}>
                      {l}
                    </option>
                  ))}
                </select>
              </div>
            </div>
            <div className="row" style={{ marginTop: "var(--sp-4)" }}>
              <div className="spacer" />
              <button className="btn btn-primary" disabled={saveMut.isPending} onClick={() => saveMut.mutate(form)}>
                <Save size={15} /> {saveMut.isPending ? "保存中…" : "保存设置"}
              </button>
            </div>
          </>
        )}
      </div>

      {client.kind === "tauri" && (
        <div className="card">
          <div className="card-title">
            <span>桌面端行为</span>
          </div>
          <div className="row" style={{ marginBottom: "var(--sp-3)" }}>
            <label className="switch">
              <input
                type="checkbox"
                checked={autostartQ.data === true}
                disabled={autostartMut.isPending || autostartQ.isLoading}
                onChange={(e) => autostartMut.mutate(e.target.checked)}
              />
              <Power size={15} />
              开机自动启动 cloudBox
            </label>
            <div className="spacer" />
            <span className="faint">{autostartQ.data ? "已开启" : "未开启"}</span>
          </div>
          <div className="faint">
            关闭或最小化主窗口时，cloudBox 会隐藏到系统托盘（任务栏托盘区的云朵图标）继续在后台监听与同步；左键单击托盘图标可重新显示窗口，右键菜单可选择「退出 cloudBox」。
          </div>
        </div>
      )}

      <div className="card">
        <div className="card-title">
          <span>连接信息</span>
        </div>
        <div className="form-grid">
          <div>
            <label className="small-label">数据目录</label>
            <input className="input mono" value={s?.dataDir ?? ""} readOnly />
          </div>
          <div>
            <label className="small-label">服务监听地址（cloudbox-server）</label>
            <input className="input mono" value={s?.serverBind ?? "仅桌面端本地运行"} readOnly />
          </div>
        </div>
        {client.kind === "http" && (
          <>
            <div className="field col" style={{ marginTop: "var(--sp-4)" }}>
              <label className="field-label">
                管理端 API Token（当服务端监听非回环地址时必填；保存在本浏览器）
              </label>
              <div className="row">
                <div className="input-wrap" style={{ flex: 1 }}>
                  <input
                    className="input"
                    type="password"
                    placeholder="Bearer Token"
                    value={token}
                    onChange={(e) => setToken(e.target.value)}
                  />
                </div>
                <button
                  className="btn"
                  onClick={() => {
                    setStoredToken(token.trim());
                    toast.success("Token 已保存，页面将重新加载");
                    window.setTimeout(() => window.location.reload(), 400);
                  }}
                >
                  <KeyRound size={15} /> 保存并刷新
                </button>
              </div>
            </div>
            <div className="faint">服务端默认仅监听 127.0.0.1:8787，此时无需 Token；若修改为 0.0.0.0 等非回环地址，必须在 config.toml 配置 server.api_token 后重启服务。</div>
          </>
        )}
      </div>
    </section>
  );
}
