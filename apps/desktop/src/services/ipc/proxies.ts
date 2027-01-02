import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { GroupView, NodeDelayContext, NodeDelayOutcome, SiteResult } from "@/types";

export const proxiesIpc = {
  testSite: (id: string) => invoke<SiteResult>("test_site", { id }),
  selectProxy: (group: string, name: string) => invoke<void>("select_proxy", { group, name }),
  resetProxySelection: (group: string) => invoke<void>("reset_proxy_selection", { group }),
  proxiesTestSnapshot: () =>
    invoke<{ context: NodeDelayContext; groups: GroupView[] } | null>("proxies_test_snapshot"),
  beginNodeDelayTest: (context: NodeDelayContext, nodeCount: number) =>
    invoke<{ id: string; budgetMs: number } | null>("begin_node_delay_test", {
      context,
      nodeCount,
    }),
  testNodeDelayStructured: (taskId: string, node: string) =>
    invoke<NodeDelayOutcome>("test_node_delay_structured", { taskId, node }),
  endNodeDelayTest: (taskId: string) => invoke<void>("end_node_delay_test", { taskId }),
  onProxySelectionChanged: (cb: () => void) => listen("proxy://selection-changed", cb),
};
