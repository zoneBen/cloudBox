import { useEffect } from "react";
import type { QueryClient } from "@tanstack/react-query";
import type { CloudboxClient } from "../api";

/** 订阅核心事件（HTTP SSE / Tauri event），驱动 TanStack Query 缓存刷新。 */
export function useCloudboxEvents(client: CloudboxClient, qc: QueryClient) {
  useEffect(() => {
    let timer: number | null = null;
    const later = (fn: () => void) => {
      if (timer !== null) return;
      timer = window.setTimeout(() => {
        timer = null;
        fn();
      }, 350);
    };
    const unsub = client.subscribe((ev) => {
      const type = ev.type;
      switch (type) {
        case "scan_progress":
        case "action_progress":
          later(() => {
            qc.invalidateQueries({ queryKey: ["taskStatus"] });
            qc.invalidateQueries({ queryKey: ["runActions"] });
          });
          break;
        case "task_state_changed":
        case "run_finished":
        case "plan_ready":
        case "action_finished":
          later(() => {
            qc.invalidateQueries({ queryKey: ["taskStatus"] });
            qc.invalidateQueries({ queryKey: ["runs"] });
            qc.invalidateQueries({ queryKey: ["runActions"] });
            qc.invalidateQueries({ queryKey: ["conflicts"] });
          });
          break;
        case "quota_updated":
          later(() => {
            qc.invalidateQueries({ queryKey: ["quotaStatus"] });
            qc.invalidateQueries({ queryKey: ["quotaUsage"] });
          });
          break;
        case "conflict_detected":
          later(() => qc.invalidateQueries({ queryKey: ["conflicts"] }));
          break;
        case "trash_updated":
          later(() => qc.invalidateQueries({ queryKey: ["trash"] }));
          break;
        default:
          break;
      }
    });
    return () => {
      if (timer !== null) window.clearTimeout(timer);
      unsub();
    };
  }, [client, qc]);
}
