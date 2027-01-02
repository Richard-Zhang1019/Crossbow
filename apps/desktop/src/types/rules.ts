/** 规则集、进程规则、用户规则与自定义分组相关类型（与 Rust 侧对齐）。 */

/** #571: rule-set editor and metadata; cache payload stays in Rust. */
export interface RuleSetDraft {
  id: string | null;
  name: string;
  url: string;
  behavior: "domain" | "ipcidr" | "classical";
  target: string;
  interval_secs: number;
}

export interface RuleSetView extends Omit<RuleSetDraft, "id"> {
  id: string;
  enabled: boolean;
  updated_at: number;
  last_error: string | null;
  count: number;
}

export interface RuleSetsStatus {
  sets: RuleSetView[];
  targets: string[];
}

/** 一条按进程分流规则（#570）：进程名 → 策略目标。 */
export interface ProcessRule {
  id: string;
  process: string;
  target: string;
}

export interface ProcessRuleStatus {
  rules: ProcessRule[];
  /** 当前订阅可用目标：DIRECT/REJECT + proxy-groups 名。 */
  targets: string[];
}

export interface UserRule {
  id: string;
  kind: "DOMAIN" | "DOMAIN_SUFFIX" | "IP_CIDR";
  value: string;
  target: string;
  enabled: boolean;
}

export interface UserRuleStatus {
  rules: UserRule[];
  targets: string[];
  overlaps?: [number, number][];
}

export interface CustomGroup {
  id: string;
  profile_id: string;
  name: string;
  kind: "select" | "url-test";
  membership: "explicit" | "filter";
  members: string[];
  filter: string;
  url: string;
  interval: number;
  tolerance: number;
}

export interface GroupResolution {
  members: string[];
  missing: string[];
  error: string | null;
}

export interface CustomGroupStatus {
  sources?: [string, string][];
  groups: CustomGroup[];
  profile_id: string | null;
  profile_name: string | null;
  candidates: string[];
  context: string;
  error: string | null;
  resolutions: [string, GroupResolution][];
}
