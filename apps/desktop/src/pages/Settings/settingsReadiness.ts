import { parsePort } from "../../lib/stateReliability.ts";

export type SettingsSection = "general" | "network" | "app";

export const REQUIRED_SETTINGS: Record<SettingsSection, readonly string[]> = {
  network: ["engine", "tun", "binary"],
  general: ["ui", "autostart", "activity"],
  app: ["logs", "updates"],
};

export function evaluateSettingsReadiness(
  section: SettingsSection,
  known: ReadonlySet<string>,
  errors: ReadonlySet<string>,
): { ready: boolean; readFailed: boolean } {
  const required = REQUIRED_SETTINGS[section];
  return {
    ready: required.every((key) => known.has(key) && !errors.has(key)),
    readFailed: required.some((key) => errors.has(key)),
  };
}

export function resolveFocusAnchorIds(focusControl: string): string[] {
  if (focusControl === "mixed-port") return [focusControl, "cb-port-setting"];
  if (focusControl === "cb-core-download") return [focusControl, "cb-engine-setting"];
  return [focusControl];
}

export type PortApplyDecision =
  | { action: "invalid" }
  | { action: "unchanged" }
  | { action: "save"; port: number };

export function planPortApply(portDraft: string, currentPort: number): PortApplyDecision {
  const port = parsePort(portDraft);
  if (port === null) return { action: "invalid" };
  if (port === currentPort) return { action: "unchanged" };
  return { action: "save", port };
}
