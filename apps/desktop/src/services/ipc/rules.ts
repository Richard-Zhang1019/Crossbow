import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  CustomGroup,
  CustomGroupStatus,
  GroupResolution,
  ProcessRuleStatus,
  RuleSetDraft,
  RuleSetsStatus,
  UserRule,
  UserRuleStatus,
} from "@/types";

export const rulesIpc = {
  customGroups: () => invoke<CustomGroupStatus>("custom_groups_get"),
  previewCustomGroup: (draft: CustomGroup, sourceContext: string) =>
    invoke<GroupResolution>("preview_custom_group", { draft, sourceContext }),
  setCustomGroups: (expected: CustomGroup[], groups: CustomGroup[], sourceContext: string) =>
    invoke<void>("custom_groups_set", { expected, groups, sourceContext }),
  userRules: () => invoke<UserRuleStatus>("user_rules_get"),
  setUserRules: (expected: UserRule[], rules: UserRule[]) =>
    invoke<void>("user_rules_set", { expected, rules }),
  ruleSets: () => invoke<RuleSetsStatus>("rule_sets_get"),
  saveRuleSet: (draft: RuleSetDraft) => invoke<void>("rule_set_save", { draft }),
  updateRuleSet: (id: string) => invoke<void>("rule_set_update", { id }),
  changeRuleSet: (id: string, action: "enable" | "disable" | "up" | "down" | "remove") =>
    invoke<void>("rule_set_change", { id, action }),
  onRuleSetsUpdated: (cb: () => void) => listen("rulesets://updated", cb),
  // 按进程分流规则（#570）：变更走 commit_config_change（内核热重载）。
  processRules: () => invoke<ProcessRuleStatus>("process_rules_get"),
  setProcessRule: (id: string | null, process: string, target: string) =>
    invoke<void>("process_rule_set", { id: id ?? "", process, target }),
  removeProcessRule: (id: string) => invoke<void>("process_rule_remove", { id }),
};
