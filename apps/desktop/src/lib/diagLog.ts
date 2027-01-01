/**
 * Format an unknown thrown value into a concise diagnostic string preserving
 * stack traces when available.
 */
export function formatError(error: unknown): string {
  try {
    if (error instanceof Error) return error.stack || `${error.name}: ${error.message}`;
    if (typeof error === "string") return error;
    const serialized = JSON.stringify(error);
    if (serialized !== undefined) return serialized;
  } catch {
    // Fall back to String(error) for circular or non-serializable values.
  }
  try {
    return String(error);
  } catch {
    // Error reporting must not throw, including from componentDidCatch.
    return "Unprintable error";
  }
}

/**
 * Write a black-box diagnostic line to Rust's `webview.log` via `diag_log`.
 * Uses `__TAURI_INTERNALS__` directly so this module stays dependency-free and
 * can be imported from `services/ipc.ts`, `notifications/*`, and `main.tsx`
 * without circular dependencies.
 */
export function reportDiagLog(kind: string, message: string): void {
  if (typeof window === "undefined") return;
  try {
    const internals = (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ as
      | { invoke?: (cmd: string, args: object) => Promise<unknown> }
      | undefined;
    internals
      ?.invoke?.("diag_log", { line: `[${kind}] ${message}`.slice(0, 2000) })
      // diag_log itself cannot re-log or throw on transport failure.
      .catch(() => undefined);
  } catch {
    // diag_log itself must never recurse or throw.
  }
}

/**
 * Record a scoped frontend error in `webview.log`.
 */
export function reportDiagError(scope: string, error: unknown): void {
  reportDiagLog("error", `[${scope}] ${formatError(error)}`);
}
