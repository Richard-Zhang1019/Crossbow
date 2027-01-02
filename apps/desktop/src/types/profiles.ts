/** 配置源、覆写、配置包与快照相关类型（与 Rust 侧对齐）。 */
export type OverrideKind = "merge" | "script";

export interface OverrideDef {
  id: string;
  name: string;
  kind: OverrideKind;
  enabled: boolean;
  content: string;
  last_error?: string | null;
}

export interface UpdateOutcome {
  ok: boolean;
  changes?: { added: number; removed: number; changed: number } | null;
  detail?: string | null;
  at: number;
}

export interface TrafficInfo {
  upload: number;
  download: number;
  total: number;
  expire: number;
}

export interface Profile {
  id: string;
  name: string;
  kind: "remote" | "local";
  url?: string | null;
  update_interval_min: number;
  override_ids: string[];
  last_updated?: number | null;
  traffic?: TrafficInfo | null;
  last_update?: UpdateOutcome | null;
  trust_inbounds?: boolean;
}

export interface ProfileStatus {
  id: string;
  last_success: number | null;
  next_update: number | null;
  retry: boolean;
  failure: string | null;
  failure_at?: number | null;
  using_previous: boolean;
  changes: { added: number; removed: number; changed: number } | null;
}

export interface ConfigSnapshot {
  id: string;
  at: number;
  profiles: number;
  overrides: number;
  active: string | null;
}

export interface PackagePreview {
  id: string;
  report: {
    added_profiles: number;
    replaced_profiles: number;
    added_overrides: number;
    replaced_overrides: number;
    selects_profile: boolean;
    added_process_rules?: number;
    replaced_process_rules?: number;
    added_rule_sets?: number;
    replaced_rule_sets?: number;
    policy_conflicts?: number;
    same_name_items?: number;
    unverified_targets?: number;
  };
}

export interface ConfigDiagnostic {
  severity: "warning" | "info";
  code: string;
  subject: string;
  count: number;
}

export interface ImportInspection {
  engine: "mihomo" | "singbox";
  tested_version: string;
  status:
    | "empty"
    | "remote"
    | "invalid"
    | "compatible"
    | "compatible_with_warnings"
    | "unsupported";
  node_count: number;
  skipped_node_count?: number;
  protocols: string[];
  capabilities: {
    protocol: "hy2" | "tuic" | "reality";
    mihomo: "subset" | "limited" | "unsupported";
    singbox: "subset" | "limited" | "unsupported";
  }[];
  diagnostics?: ConfigDiagnostic[];
}
