import { createContext, useCallback, useContext, useMemo, useRef, useState, type ReactNode } from "react";
import { AlertCircle, CheckCircle2, Info, X } from "lucide-react";

type ToastKind = "info" | "success" | "error";
interface ToastItem {
  id: number;
  kind: ToastKind;
  text: string;
}
interface ToastApi {
  push: (kind: ToastKind, text: string) => void;
  info: (text: string) => void;
  success: (text: string) => void;
  error: (text: string) => void;
}

const ToastCtx = createContext<ToastApi | null>(null);

export function ToastProvider({ children }: { children: ReactNode }) {
  const [items, setItems] = useState<ToastItem[]>([]);
  const seq = useRef(0);

  const remove = useCallback((id: number) => {
    setItems((list) => list.filter((t) => t.id !== id));
  }, []);

  const push = useCallback(
    (kind: ToastKind, text: string) => {
      const id = ++seq.current;
      setItems((list) => [...list.slice(-4), { id, kind, text }]);
      if (kind !== "error") {
        window.setTimeout(() => remove(id), 4000);
      }
    },
    [remove],
  );

  const api = useMemo<ToastApi>(
    () => ({
      push,
      info: (t) => push("info", t),
      success: (t) => push("success", t),
      error: (t) => push("error", t),
    }),
    [push],
  );

  return (
    <ToastCtx.Provider value={api}>
      {children}
      <div className="toast-stack" role="status" aria-live="polite">
        {items.map((t) => (
          <div key={t.id} className={`toast ${t.kind}`}>
            {t.kind === "error" ? (
              <AlertCircle size={16} color="var(--danger)" />
            ) : t.kind === "success" ? (
              <CheckCircle2 size={16} color="var(--success)" />
            ) : (
              <Info size={16} color="var(--primary)" />
            )}
            <span style={{ flex: 1, wordBreak: "break-word" }}>{t.text}</span>
            <button className="btn-icon" style={{ width: 22, height: 22 }} onClick={() => remove(t.id)} aria-label="关闭">
              <X size={14} />
            </button>
          </div>
        ))}
      </div>
    </ToastCtx.Provider>
  );
}

export function useToast(): ToastApi {
  const ctx = useContext(ToastCtx);
  if (!ctx) throw new Error("useToast 必须在 ToastProvider 内使用");
  return ctx;
}
