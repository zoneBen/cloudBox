import type { CloudboxClient } from "./client";
import { HttpClient } from "./http";
import { TauriClient } from "./tauri";

export { ApiError, toApiError } from "./client";
export type { CloudboxClient, Unsubscribe } from "./client";
export * from "./types";

/** 根据运行环境选择实现：Tauri WebView 内用 IPC，浏览器 / Linux Web 用 HTTP API。 */
export function createClient(): CloudboxClient {
  const w = window as unknown as { __TAURI_INTERNALS__?: unknown };
  if (w.__TAURI_INTERNALS__) {
    return new TauriClient();
  }
  return new HttpClient();
}
