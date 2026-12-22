import type { NodeView } from "@/services/ipc";
import { comparableNodeDelay, nodeDelayValue, type NodeDelayDisplay } from "./nodeDelay.ts";
import { OTHER_REGION, REGIONS, type RegionKey, regionOfName } from "./regions.ts";

/** 订阅伪节点（流量/到期信息）按名识别，展示为组头小字而非网格卡片 */
export const INFO_NAME = /剩余流量|套餐到期|到期时间|官网|重置/;

export function nodeTestKey(group: string, node: string): string {
  return `${group}\u0000${node}`;
}

export function delayClass(ms: number | null): "g" | "y" | "r" | "" {
  if (ms == null) return "";
  if (ms === 0) return "r";
  if (ms <= 200) return "g";
  if (ms <= 500) return "y";
  return "r";
}

export function partitionGroupNodes(nodes: NodeView[]): {
  infoNodes: NodeView[];
  realNodes: NodeView[];
} {
  const infoNodes: NodeView[] = [];
  const realNodes: NodeView[] = [];
  for (const node of nodes) {
    if (INFO_NAME.test(node.name)) infoNodes.push(node);
    else realNodes.push(node);
  }
  return { infoNodes, realNodes };
}

export function buildRegionChips(realNodes: NodeView[]): Array<{ key: RegionKey; count: number }> {
  const counts = new Map<RegionKey, number>();
  for (const node of realNodes) {
    const key = regionOfName(node.name);
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  const ordered: Array<{ key: RegionKey; count: number }> = [];
  for (const region of REGIONS) {
    const count = counts.get(region.key);
    if (count) ordered.push({ key: region.key, count });
  }
  const other = counts.get(OTHER_REGION);
  if (other) ordered.push({ key: OTHER_REGION, count: other });
  return ordered;
}

export function filterAndSortNodes(params: {
  groupName: string;
  realNodes: NodeView[];
  region: "all" | RegionKey;
  query: string;
  onlyAlive: boolean;
  sortByLatency: boolean;
  results: Map<string, NodeDelayDisplay>;
}): NodeView[] {
  const { groupName, realNodes, region, query, onlyAlive, sortByLatency, results } = params;
  const q = query.trim().toLowerCase();
  let list = realNodes.filter((node) => {
    if (region !== "all" && regionOfName(node.name) !== region) return false;
    if (q && !`${node.name} ${node.kind}`.toLowerCase().includes(q)) return false;
    const result = results.get(nodeTestKey(groupName, node.name));
    if (
      onlyAlive &&
      !(result?.class === "ok" || (node.alive && (nodeDelayValue(node, result) ?? 0) > 0))
    ) {
      return false;
    }
    return true;
  });
  if (sortByLatency) {
    list = [...list].sort(
      (a, b) =>
        comparableNodeDelay(a, results.get(nodeTestKey(groupName, a.name))) -
        comparableNodeDelay(b, results.get(nodeTestKey(groupName, b.name))),
    );
  }
  return list;
}

export function countIncompleteResults(params: {
  groupName: string;
  realNodes: NodeView[];
  busy: boolean;
  testingNodes: Set<string>;
  results: Map<string, NodeDelayDisplay>;
}): number {
  const { groupName, realNodes, busy, testingNodes, results } = params;
  if (busy) return 0;
  let count = 0;
  for (const node of realNodes) {
    const key = nodeTestKey(groupName, node.name);
    if (testingNodes.has(key)) continue;
    const result = results.get(key);
    if (
      result &&
      (result.class === "timeout" ||
        result.class === "failed" ||
        result.class === "controller" ||
        result.class === "skipped")
    ) {
      count++;
    }
  }
  return count;
}
