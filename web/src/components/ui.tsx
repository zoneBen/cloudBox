import type { ReactNode } from "react";
import { X } from "lucide-react";
import type { RunState, SyncMode } from "../api/types";

export function Modal({
  title,
  children,
  footer,
  onClose,
  width,
}: {
  title: string;
  children: ReactNode;
  footer?: ReactNode;
  onClose: () => void;
  width?: number;
}) {
  return (
    <div className="modal-mask" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal" style={width ? { width: `min(${width}px, calc(100vw - 32px))` } : undefined} role="dialog" aria-modal="true" aria-label={title}>
        <div className="row" style={{ marginBottom: "var(--sp-4)" }}>
          <h3 style={{ margin: 0, fontSize: "var(--fs-title)" }}>{title}</h3>
          <div className="spacer" />
          <button className="btn-icon" onClick={onClose} aria-label="关闭">
            <X size={16} />
          </button>
        </div>
        {children}
        {footer ? <div className="modal-foot">{footer}</div> : null}
      </div>
    </div>
  );
}

export function ProgressBar({ value, max, tone }: { value: number; max: number; tone?: "warn" | "danger" }) {
  const pct = max > 0 ? Math.max(0, Math.min(100, (value / max) * 100)) : 0;
  return (
    <div className={`progress ${tone ?? ""}`} title={`${pct.toFixed(1)}%`}>
      <i style={{ width: `${pct}%` }} />
    </div>
  );
}

const RUN_STATE_META: Record<string, { text: string; cls: string; pulse?: boolean }> = {
  idle: { text: "未运行", cls: "badge" },
  queued: { text: "排队中", cls: "badge badge-blue", pulse: true },
  scanning: { text: "扫描中", cls: "badge badge-blue", pulse: true },
  planning: { text: "生成计划", cls: "badge badge-blue", pulse: true },
  running: { text: "同步中", cls: "badge badge-blue", pulse: true },
  paused_quota: { text: "已暂停·额度", cls: "badge badge-orange" },
  paused_user: { text: "已暂停", cls: "badge badge-orange" },
  paused_safety: { text: "待确认删除", cls: "badge badge-orange" },
  paused_error: { text: "暂停·错误", cls: "badge badge-red" },
  completed: { text: "同步完成", cls: "badge badge-green" },
  cancelled: { text: "已取消", cls: "badge" },
  failed: { text: "失败", cls: "badge badge-red" },
};

export function StateBadge({ state }: { state: string }) {
  const meta = RUN_STATE_META[state] ?? { text: state, cls: "badge" };
  return (
    <span className={meta.cls}>
      <i className={`dot ${meta.pulse ? "pulse" : ""}`} />
      {meta.text}
    </span>
  );
}

const MODE_TEXT: Record<SyncMode, string> = {
  two_way: "双向同步",
  local_to_remote: "仅上传",
  remote_to_local: "仅下载",
};

export function ModeBadge({ mode }: { mode: SyncMode }) {
  return <span className="badge">{MODE_TEXT[mode]}</span>;
}

export function EmptyState({
  icon,
  title,
  hint,
  action,
}: {
  icon: ReactNode;
  title: string;
  hint?: string;
  action?: ReactNode;
}) {
  return (
    <div className="empty">
      {icon}
      <div style={{ fontSize: "var(--fs-title)", fontWeight: 600, color: "var(--text-1)" }}>{title}</div>
      {hint ? <div className="muted" style={{ maxWidth: 380 }}>{hint}</div> : null}
      {action}
    </div>
  );
}

export function StateChip({ state }: { state: string }) {
  const map: Record<string, string> = {
    pending: "等待",
    running: "进行中",
    done: "完成",
    failed: "失败",
    paused: "暂停",
    skipped: "跳过",
  };
  const cls =
    state === "done"
      ? "badge badge-green"
      : state === "failed"
        ? "badge badge-red"
        : state === "running"
          ? "badge badge-blue"
          : state === "paused"
            ? "badge badge-orange"
            : "badge";
  return <span className={cls}>{map[state] ?? state}</span>;
}

export function isRunActive(state: RunState | string | undefined): boolean {
  return state === "queued" || state === "scanning" || state === "planning" || state === "running";
}
export function isRunPaused(state: RunState | string | undefined): boolean {
  return state === "paused_quota" || state === "paused_user" || state === "paused_safety" || state === "paused_error";
}

export function ConfirmDialog({
  title,
  children,
  confirmText = "确认",
  cancelText = "取消",
  danger,
  loading,
  onConfirm,
  onCancel,
}: {
  title: string;
  children: ReactNode;
  confirmText?: string;
  cancelText?: string;
  danger?: boolean;
  loading?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  return (
    <Modal
      title={title}
      onClose={onCancel}
      footer={
        <>
          <button className="btn" onClick={onCancel} disabled={loading}>
            {cancelText}
          </button>
          <button className={`btn ${danger ? "btn-danger-solid" : "btn-primary"}`} onClick={onConfirm} disabled={loading}>
            {loading ? "处理中…" : confirmText}
          </button>
        </>
      }
    >
      <div className="muted" style={{ lineHeight: 1.7 }}>
        {children}
      </div>
    </Modal>
  );
}
