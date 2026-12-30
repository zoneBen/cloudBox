import { useEffect, useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, PlugZap, Plus, Trash2, UserRound } from "lucide-react";
import type { CloudboxClient } from "../api";
import type { AccountDto, AccountInput, AccountUpdate, ProbeResult, Protocol } from "../api/types";
import { ConfirmDialog, EmptyState } from "../components/ui";
import { useToast } from "../components/toast";
import { errorText } from "../lib/format";

interface AccForm {
  name: string;
  protocol: Protocol;
  host: string;
  port: string;
  username: string;
  password: string;
  passphrase: string;
  rootPath: string;
  webdavScheme: string;
  webdavVerifyTls: boolean;
  webdavAuth: string;
  ftpTls: string;
  sftpHostKeyPolicy: string;
  sftpKeyPath: string;
  concurrency: string;
  enabled: boolean;
}

const EMPTY_FORM: AccForm = {
  name: "",
  protocol: "sftp",
  host: "",
  port: "",
  username: "",
  password: "",
  passphrase: "",
  rootPath: "/",
  webdavScheme: "https",
  webdavVerifyTls: true,
  webdavAuth: "basic",
  ftpTls: "none",
  sftpHostKeyPolicy: "strict",
  sftpKeyPath: "",
  concurrency: "4",
  enabled: true,
};

function formFromAccount(a: AccountDto): AccForm {
  return {
    name: a.name,
    protocol: a.protocol,
    host: a.host,
    port: String(a.port),
    username: a.username,
    password: "",
    passphrase: "",
    rootPath: a.rootPath,
    webdavScheme: a.options.webdav.scheme,
    webdavVerifyTls: a.options.webdav.verifyTls,
    webdavAuth: a.options.webdav.auth,
    ftpTls: a.options.ftp.tls,
    sftpHostKeyPolicy: a.options.sftp.hostKeyPolicy,
    sftpKeyPath: a.options.sftp.keyPath ?? "",
    concurrency: String(a.options.concurrency),
    enabled: a.enabled,
  };
}

const PROTOCOL_LABEL: Record<Protocol, string> = {
  webdav: "WebDAV",
  ftp: "FTP",
  ftps: "FTPS",
  sftp: "SFTP",
};

function buildOptions(base: AccountDto | null, f: AccForm) {
  const defaults = base?.options;
  return {
    concurrency: Math.max(1, parseInt(f.concurrency || "4", 10) || 4),
    connectTimeoutSecs: defaults?.connectTimeoutSecs ?? 15,
    ioTimeoutSecs: defaults?.ioTimeoutSecs ?? 60,
    webdav: {
      auth: f.webdavAuth,
      scheme: f.webdavScheme,
      verifyTls: f.webdavVerifyTls,
      caCertPath: defaults?.webdav.caCertPath ?? null,
    },
    ftp: {
      tls: f.ftpTls,
      verifyTls: defaults?.ftp.verifyTls ?? true,
      passive: defaults?.ftp.passive ?? true,
      encoding: defaults?.ftp.encoding ?? "utf-8",
    },
    sftp: {
      hostKeyPolicy: f.sftpHostKeyPolicy,
      knownHostsPath: defaults?.sftp.knownHostsPath ?? null,
      keyPath: f.sftpKeyPath.trim() || null,
    },
  };
}

export default function AccountsPage({ client }: { client: CloudboxClient }) {
  const toast = useToast();
  const qc = useQueryClient();
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [form, setForm] = useState<AccForm>(EMPTY_FORM);
  const [probe, setProbe] = useState<ProbeResult | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);

  const accountsQ = useQuery({ queryKey: ["accounts"], queryFn: () => client.accountsList() });
  const accounts = accountsQ.data ?? [];
  const selected = creating ? null : accounts.find((a) => a.id === selectedId) ?? null;

  useEffect(() => {
    if (!creating && !selectedId && accounts.length > 0) setSelectedId(accounts[0].id);
  }, [accounts, selectedId, creating]);

  useEffect(() => {
    if (creating) {
      setForm(EMPTY_FORM);
      setProbe(null);
    } else if (selected) {
      setForm(formFromAccount(selected));
      setProbe(null);
    }
  }, [selected?.id, creating]); // eslint-disable-line react-hooks/exhaustive-deps

  const invalidate = () => qc.invalidateQueries({ queryKey: ["accounts"] });

  const saveMut = useMutation({
    mutationFn: async () => {
      const port = parseInt(form.port || "0", 10) || 0;
      const options = buildOptions(selected, form);
      if (creating) {
        const input: AccountInput = {
          name: form.name.trim(),
          protocol: form.protocol,
          host: form.host.trim(),
          port,
          username: form.username.trim(),
          password: form.password || null,
          keyPassphrase: form.passphrase || null,
          rootPath: form.rootPath.trim() || "/",
          options,
          enabled: form.enabled,
        };
        return client.accountCreate(input);
      }
      const upd: AccountUpdate = {
        name: form.name.trim(),
        protocol: form.protocol,
        host: form.host.trim(),
        port,
        username: form.username.trim(),
        password: form.password || undefined,
        keyPassphrase: form.passphrase || undefined,
        rootPath: form.rootPath.trim() || "/",
        options,
        enabled: form.enabled,
      };
      return client.accountUpdate(selected!.id, upd);
    },
    onSuccess: (acc) => {
      toast.success(creating ? "账户已创建" : "账户已保存");
      setCreating(false);
      setSelectedId(acc.id);
      setForm(formFromAccount(acc));
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });

  const testMut = useMutation({
    mutationFn: () => client.accountTest(selected!.id),
    onSuccess: (r) => {
      setProbe(r);
      toast.success(`连接成功：${r.server}`);
    },
    onError: (e) => {
      setProbe(null);
      toast.error(`连接失败：${errorText(e)}`);
    },
  });

  const deleteMut = useMutation({
    mutationFn: (id: string) => client.accountDelete(id),
    onSuccess: () => {
      toast.success("账户已删除");
      setSelectedId(null);
      invalidate();
    },
    onError: (e) => toast.error(errorText(e)),
  });

  const portPlaceholder = useMemo(() => {
    if (form.protocol === "webdav") return form.webdavScheme === "http" ? "80" : "443";
    if (form.protocol === "sftp") return "22";
    return "21";
  }, [form.protocol, form.webdavScheme]);

  const pwPlaceholder =
    !creating && selected?.hasPassword ? "已保存（留空则不修改）" : form.protocol === "webdav" && form.webdavAuth === "bearer" ? "Bearer Token" : "密码";

  return (
    <>
      <aside className="col-left">
        <div className="left-head">
          <h2 className="section-title">账户</h2>
          <div className="faint">远端存储凭证，可在多个任务间复用</div>
        </div>
        <div className="list">
          {accounts.map((a) => (
            <button
              key={a.id}
              className={`list-item ${!creating && a.id === selectedId ? "active" : ""}`}
              onClick={() => {
                setCreating(false);
                setSelectedId(a.id);
              }}
            >
              <div className="list-item-title">
                <span>{a.name}</span>
                <span className="badge">{PROTOCOL_LABEL[a.protocol]}</span>
              </div>
              <div className="list-item-sub">
                {a.username}@{a.host}:{a.port}
                {a.enabled ? "" : " · 已停用"}
              </div>
            </button>
          ))}
          {accounts.length === 0 && <div className="faint" style={{ padding: "12px 8px" }}>尚未添加账户</div>}
        </div>
        <div className="left-foot">
          <button className="btn btn-primary" style={{ flex: 1 }} onClick={() => setCreating(true)}>
            <Plus size={15} /> 新建账户
          </button>
        </div>
      </aside>

      <section className="col-main">
        {!selected && !creating ? (
          <EmptyState
            icon={<UserRound size={40} />}
            title="添加一个远端存储账户"
            hint="支持 WebDAV、FTP / FTPS、SFTP。凭证加密保存，保存后可一键测试连接。"
            action={
              <button className="btn btn-primary" onClick={() => setCreating(true)}>
                <Plus size={15} /> 新建账户
              </button>
            }
          />
        ) : (
          <div className="card" style={{ maxWidth: 640 }}>
            <div className="card-title">
              <span>{creating ? "新建账户" : `账户：${selected?.name ?? ""}`}</span>
              {!creating && selected?.hasPassword && (
                <span className="badge badge-green">
                  <CheckCircle2 size={12} /> 凭证已加密保存
                </span>
              )}
            </div>
            <div className="form-grid">
              <div>
                <label className="small-label">名称</label>
                <input className="input" value={form.name} placeholder="如：家里的 NAS" onChange={(e) => setForm({ ...form, name: e.target.value })} />
              </div>
              <div>
                <label className="small-label">协议</label>
                <select
                  className="select"
                  value={form.protocol}
                  onChange={(e) => {
                    const p = e.target.value as Protocol;
                    setForm({ ...form, protocol: p, port: "" });
                  }}
                >
                  {(Object.keys(PROTOCOL_LABEL) as Protocol[]).map((p) => (
                    <option key={p} value={p}>
                      {PROTOCOL_LABEL[p]}
                    </option>
                  ))}
                </select>
              </div>
            </div>
            <div className="form-grid" style={{ marginTop: "var(--sp-3)" }}>
              <div>
                <label className="small-label">主机</label>
                <input className="input" value={form.host} placeholder="192.168.1.10 或 example.com" onChange={(e) => setForm({ ...form, host: e.target.value })} />
              </div>
              <div>
                <label className="small-label">端口</label>
                <input className="input" value={form.port} placeholder={`默认 ${portPlaceholder}`} onChange={(e) => setForm({ ...form, port: e.target.value.replace(/[^0-9]/g, "") })} />
              </div>
              <div>
                <label className="small-label">用户名</label>
                <input className="input" value={form.username} onChange={(e) => setForm({ ...form, username: e.target.value })} />
              </div>
              {form.protocol !== "sftp" || !form.sftpKeyPath.trim() ? (
                <div>
                  <label className="small-label">{form.protocol === "webdav" && form.webdavAuth === "bearer" ? "令牌" : "密码"}</label>
                  <input
                    className="input"
                    type="password"
                    autoComplete="new-password"
                    value={form.password}
                    placeholder={pwPlaceholder}
                    onChange={(e) => setForm({ ...form, password: e.target.value })}
                  />
                </div>
              ) : (
                <div />
              )}
              <div>
                <label className="small-label">远端根路径</label>
                <input className="input mono" value={form.rootPath} placeholder="/" onChange={(e) => setForm({ ...form, rootPath: e.target.value })} />
              </div>
              <div>
                <label className="small-label">并发连接数</label>
                <input className="input" value={form.concurrency} onChange={(e) => setForm({ ...form, concurrency: e.target.value.replace(/[^0-9]/g, "") })} />
              </div>
            </div>

            {form.protocol === "webdav" && (
              <div className="form-grid" style={{ marginTop: "var(--sp-3)" }}>
                <div>
                  <label className="small-label">协议类型</label>
                  <select className="select" value={form.webdavScheme} onChange={(e) => setForm({ ...form, webdavScheme: e.target.value })}>
                    <option value="https">HTTPS</option>
                    <option value="http">HTTP（不推荐）</option>
                  </select>
                </div>
                <div>
                  <label className="small-label">认证方式</label>
                  <select className="select" value={form.webdavAuth} onChange={(e) => setForm({ ...form, webdavAuth: e.target.value })}>
                    <option value="basic">Basic</option>
                    <option value="bearer">Bearer Token</option>
                  </select>
                </div>
                <div style={{ gridColumn: "1 / -1", marginTop: 8 }}>
                  <label className="switch">
                    <input type="checkbox" checked={form.webdavVerifyTls} onChange={(e) => setForm({ ...form, webdavVerifyTls: e.target.checked })} />
                    校验 TLS 证书
                  </label>
                </div>
              </div>
            )}

            {form.protocol === "sftp" && (
              <div className="form-grid" style={{ marginTop: "var(--sp-3)" }}>
                <div>
                  <label className="small-label">SSH 私钥路径（可选，留空用密码）</label>
                  <input className="input mono" value={form.sftpKeyPath} placeholder="~/.ssh/id_ed25519" onChange={(e) => setForm({ ...form, sftpKeyPath: e.target.value })} />
                </div>
                <div>
                  <label className="small-label">私钥口令（可选）</label>
                  <input
                    className="input"
                    type="password"
                    autoComplete="new-password"
                    value={form.passphrase}
                    placeholder={!creating && selected?.hasKeyPassphrase ? "已保存（留空不修改）" : ""}
                    onChange={(e) => setForm({ ...form, passphrase: e.target.value })}
                  />
                </div>
                <div>
                  <label className="small-label">主机指纹策略</label>
                  <select className="select" value={form.sftpHostKeyPolicy} onChange={(e) => setForm({ ...form, sftpHostKeyPolicy: e.target.value })}>
                    <option value="strict">严格校验 known_hosts</option>
                    <option value="accept_new">首次连接自动记录</option>
                  </select>
                </div>
              </div>
            )}

            {(form.protocol === "ftp" || form.protocol === "ftps") && (
              <div className="form-grid" style={{ marginTop: "var(--sp-3)" }}>
                <div>
                  <label className="small-label">加密方式</label>
                  <select className="select" value={form.ftpTls} onChange={(e) => setForm({ ...form, ftpTls: e.target.value })}>
                    <option value="none">不加密（FTP）</option>
                    <option value="explicit">显式 TLS（FTPS）</option>
                  </select>
                </div>
              </div>
            )}

            <div className="row" style={{ marginTop: "var(--sp-4)" }}>
              <label className="switch">
                <input type="checkbox" checked={form.enabled} onChange={(e) => setForm({ ...form, enabled: e.target.checked })} />
                启用账户
              </label>
              <div className="spacer" />
              {!creating && selected && (
                <>
                  <button className="btn btn-danger" onClick={() => setConfirmDelete(true)}>
                    <Trash2 size={14} /> 删除
                  </button>
                  <button className="btn" onClick={() => testMut.mutate()} disabled={testMut.isPending}>
                    <PlugZap size={15} /> {testMut.isPending ? "测试中…" : "测试连接"}
                  </button>
                </>
              )}
              <button
                className="btn btn-primary"
                onClick={() => saveMut.mutate()}
                disabled={saveMut.isPending || !form.name.trim() || !form.host.trim() || !form.username.trim()}
              >
                {saveMut.isPending ? "保存中…" : creating ? "创建账户" : "保存"}
              </button>
            </div>

            {probe && (
              <div className="banner banner-info" style={{ marginTop: "var(--sp-4)" }}>
                <CheckCircle2 size={16} />
                <div>
                  连接成功：服务端 {probe.server}，根路径{probe.rootExists ? "存在" : "不存在（将尝试创建）"}；上传续传：
                  {probe.capabilities.uploadResume === "append" ? "支持" : "不支持（重传）"}，下载续传：
                  {probe.capabilities.downloadResume ? "支持" : "不支持"}。
                </div>
              </div>
            )}
          </div>
        )}
      </section>

      <aside className="col-right">
        <h3 className="panel-title">说明</h3>
        <div className="panel-body stack-sm muted">
          <p style={{ margin: 0 }}>账户仅保存远端存储连接信息，密码 / 私钥口令以 AES-256-GCM 密文存入本地数据库，接口与日志永不回显明文。</p>
          <p style={{ margin: 0 }}>WebDAV 上传不支持断点续传：额度用尽或中断后次日需从头重传；SFTP 与 FTP 支持断点续传。</p>
          <p style={{ margin: 0 }}>SFTP 默认严格校验 known_hosts，首次连接新主机建议先确认指纹后在策略中选择“首次连接自动记录”。</p>
        </div>
      </aside>

      {confirmDelete && selected && (
        <ConfirmDialog
          title="删除账户"
          danger
          confirmText="删除"
          loading={deleteMut.isPending}
          onCancel={() => setConfirmDelete(false)}
          onConfirm={() => {
            setConfirmDelete(false);
            deleteMut.mutate(selected.id);
          }}
        >
          <div>确认删除账户「{selected.name}」？仍被同步任务引用的账户无法删除。</div>
        </ConfirmDialog>
      )}
    </>
  );
}
