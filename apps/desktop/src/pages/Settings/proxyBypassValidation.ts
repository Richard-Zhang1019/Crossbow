export const MAX_PROXY_BYPASS_ENTRIES = 128;
export const MAX_PROXY_BYPASS_ENTRY_LEN = 253;

export interface BypassValidationIssue {
  key: "settings.bypass.errTooMany" | "settings.bypass.errTooLong" | "settings.bypass.errInvalid";
  params?: Record<string, string | number>;
}

const VALID_BYPASS_ENTRY = /^[A-Za-z0-9._\-:*[\]/]+$/;

export function parseBypassDraft(raw: string): string[] {
  const seen = new Set<string>();
  const result: string[] = [];
  for (const part of raw.split(/[\n,，;；]+/)) {
    const trimmed = part.trim();
    if (!trimmed) continue;
    const normalized = trimmed.toLowerCase() === "<local>" ? "<local>" : trimmed;
    const dedupeKey = normalized.toLowerCase();
    if (!seen.has(dedupeKey)) {
      seen.add(dedupeKey);
      result.push(normalized);
    }
  }
  return result;
}

export function validateBypassEntries(entries: string[]): BypassValidationIssue | null {
  if (entries.length > MAX_PROXY_BYPASS_ENTRIES) {
    return { key: "settings.bypass.errTooMany", params: { max: MAX_PROXY_BYPASS_ENTRIES } };
  }
  for (const entry of entries) {
    if (entry.length > MAX_PROXY_BYPASS_ENTRY_LEN) {
      return {
        key: "settings.bypass.errTooLong",
        params: { max: MAX_PROXY_BYPASS_ENTRY_LEN },
      };
    }
    if (entry.toLowerCase() === "<local>") continue;
    if (
      entry.startsWith("-") ||
      entry.toLowerCase() === "empty" ||
      !VALID_BYPASS_ENTRY.test(entry)
    ) {
      return { key: "settings.bypass.errInvalid", params: { value: entry } };
    }
  }
  return null;
}

export function equalBypassLists(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((item, index) => item === b[index]);
}
