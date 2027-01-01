export type PayloadMode = "structured" | "string";

export type PayloadParseResult<T> = { ok: true; value: T } | { ok: false; error: unknown };

/**
 * Parse a Tauri event payload consistently.
 * - `"structured"`: objects/arrays/booleans/null pass through; strings are JSON-parsed.
 * - `"string"`: plain strings pass through; JSON-quoted string literals are unwrapped.
 */
export function parseEventPayload<T>(
  raw: unknown,
  mode: PayloadMode = "structured",
): PayloadParseResult<T> {
  if (mode === "string") {
    if (typeof raw !== "string") {
      return { ok: false, error: new Error(`expected string payload, got ${typeof raw}`) };
    }
    if (raw.length >= 2 && raw.startsWith('"') && raw.endsWith('"')) {
      try {
        const parsed: unknown = JSON.parse(raw);
        if (typeof parsed !== "string") {
          return {
            ok: false,
            error: new Error(`expected JSON string payload, got ${typeof parsed}`),
          };
        }
        return { ok: true, value: parsed as T };
      } catch (error) {
        return { ok: false, error };
      }
    }
    return { ok: true, value: raw as T };
  }

  if (typeof raw === "string") {
    try {
      return { ok: true, value: JSON.parse(raw) as T };
    } catch (error) {
      return { ok: false, error };
    }
  }
  return { ok: true, value: raw as T };
}
