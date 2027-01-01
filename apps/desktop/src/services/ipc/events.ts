import { listen } from "@tauri-apps/api/event";
import { reportDiagError } from "@/lib/diagLog";
import { parseEventPayload, type PayloadMode } from "../ipcPayload";

/** 统一解析 Tauri 事件载荷；解析失败显式写入 diag_log，不再静默透传。 */
export function listenParsed<T>(
  event: string,
  cb: (payload: T) => void,
  mode: PayloadMode = "structured",
) {
  return listen<unknown>(event, (e) => {
    const parsed = parseEventPayload<T>(e.payload, mode);
    if (!parsed.ok) {
      reportDiagError(`ipc-event:${event}`, parsed.error);
      return;
    }
    cb(parsed.value);
  });
}
