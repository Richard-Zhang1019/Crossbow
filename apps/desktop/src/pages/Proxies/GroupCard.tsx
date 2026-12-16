import SegmentedControl from "@/components/SegmentedControl";
import { SearchField } from "@/components/Controls";
import PopoverPanel from "@/components/PopoverPanel";
import { friendlyKind } from "@/layouts/layout";
import Select from "@/components/Select";
import NodeName from "@/components/NodeName";
import { nodeNameText } from "@/components/NodeName/nodeFlags";
import { useMemo, useState } from "react";
import { Button, ButtonBase } from "@/components/Button";
import type { GroupView, NodeView } from "@/services/ipc";
import { lookup, useT } from "@/i18n/i18n";
import { EmptyState } from "@/components/EmptyState";
import { Icon } from "@/components/Icon";
import { comparableNodeDelay, nodeDelayValue, type NodeDelayDisplay } from "./nodeDelay";

/** 地区聚类（#141）：旗标优先，名称关键词兜底；顺序即 chips 顺序。 */
const REGIONS: { key: string; flags: string[]; words: string[] }[] = [
  { key: "hk", flags: ["🇭🇰"], words: ["香港", "hong kong", "\\bhk\\b"] },
  { key: "tw", flags: ["🇹🇼"], words: ["台湾", "新北", "彰化", "\\btw\\b"] },
  { key: "jp", flags: ["🇯🇵"], words: ["日本", "东京", "大阪", "\\bjp\\b"] },
  { key: "sg", flags: ["🇸🇬"], words: ["新加坡", "狮城", "\\bsg\\b"] },
  { key: "kr", flags: ["🇰🇷"], words: ["韩国", "首尔", "\\bkr\\b"] },
  {
    key: "us",
    flags: ["🇺🇸"],
    words: ["美国", "洛杉矶", "圣何塞", "西雅图", "纽约", "\\bus\\b"],
  },
  { key: "mo", flags: ["🇲🇴"], words: ["澳门"] },
  {
    key: "eu",
    flags: ["🇬🇧", "🇫🇷", "🇩🇪", "🇮🇹", "🇳🇱", "🇷🇺", "🇪🇸", "🇵🇱", "🇸🇪", "🇨🇭", "🇦🇹", "🇧🇪", "🇺🇦", "🇨🇿"],
    words: [
      "英国",
      "法国",
      "德国",
      "意大利",
      "荷兰",
      "俄罗斯",
      "西班牙",
      "波兰",
      "瑞典",
      "瑞士",
      "伦敦",
      "法兰克福",
      "\\buk\\b",
      "\\bde\\b",
      "\\bfr\\b",
      "\\bnl\\b",
    ],
  },
];
const OTHER_REGION = "other";

/** 订阅伪节点（流量/到期信息）按名识别，展示为组头小字而非网格卡片 */
export const INFO_NAME = /剩余流量|套餐到期|到期时间|官网|重置/;

function regionOf(node: NodeView): string {
  for (const region of REGIONS) {
    if (region.flags.some((f) => node.name.includes(f))) return region.key;
    if (
      region.words.some((w) =>
        w.startsWith("\\")
          ? new RegExp(w, "i").test(node.name)
          : node.name.toLowerCase().includes(w),
      )
    ) {
      return region.key;
    }
  }
  return OTHER_REGION;
}

export function GroupCard({
  group,
  automaticGroup,
  busy,
  testingNodes,
  results,
  cancelling,
  selecting,
  onTest,
  onCancelTest,
  onRefresh,
  onTestNode,
  onSelect,
  onRestoreAutomatic,
  onManageGroups,
  onOpenSites,
}: {
  group: GroupView;
  automaticGroup?: GroupView;
  busy: boolean;
  testingNodes: Set<string>;
  results: Map<string, NodeDelayDisplay>;
  cancelling: boolean;
  selecting: string | null;
  onTest: () => void;
  onCancelTest: () => void;
  onRefresh: () => void;
  onTestNode: (node: string) => void;
  onSelect: (node: string) => void;
  onRestoreAutomatic: () => void;
  onManageGroups: () => void;
  onOpenSites: () => void;
}) {
  const t = useT();
  const [query, setQuery] = useState("");
  const [region, setRegion] = useState("all");
  const [onlyAlive, setOnlyAlive] = useState(false);
  const [sortByLatency, setSortByLatency] = useState(false);
  const infoNodes = group.nodes.filter((n) => INFO_NAME.test(n.name));
  const realNodes = useMemo(
    () => group.nodes.filter((n) => !INFO_NAME.test(n.name)),
    [group.nodes],
  );

  // 地区 chips：按当前节点集统计（含数量），仅出现有节点的地区
  const regionChips = useMemo(() => {
    const counts = new Map<string, number>();
    for (const n of realNodes) {
      const key = regionOf(n);
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
    const ordered = REGIONS.filter((r) => counts.has(r.key)).map((r) => ({
      key: r.key,
      count: counts.get(r.key)!,
    }));
    if (counts.has(OTHER_REGION)) {
      ordered.push({ key: OTHER_REGION, count: counts.get(OTHER_REGION)! });
    }
    return ordered;
  }, [realNodes]);

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    let list = realNodes.filter((n) => {
      if (region !== "all" && regionOf(n) !== region) return false;
      if (q && !`${n.name} ${n.kind}`.toLowerCase().includes(q)) return false;
      const result = results.get(nodeTestKey(group.name, n.name));
      if (
        onlyAlive &&
        !(result?.class === "ok" || (n.alive && (nodeDelayValue(n, result) ?? 0) > 0))
      )
        return false;
      return true;
    });
    if (sortByLatency) {
      list = [...list].sort(
        (a, b) =>
          comparableNodeDelay(a, results.get(nodeTestKey(group.name, a.name))) -
          comparableNodeDelay(b, results.get(nodeTestKey(group.name, b.name))),
      );
    }
    return list;
  }, [realNodes, region, query, onlyAlive, sortByLatency, results, group.name]);

  const incompleteCount = useMemo(() => {
    if (busy) return 0;
    let count = 0;
    for (const n of realNodes) {
      const key = nodeTestKey(group.name, n.name);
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
  }, [busy, group.name, realNodes, results, testingNodes]);

  const regionLabel = (key: string) =>
    key === OTHER_REGION ? t("proxies.regionOther") : lookup(`proxies.region.${key}`);

  return (
    <section className="cb-node-group">
      <div className="cb-node-heading">
        <div className="cb-node-heading-copy">
          <h1>
            <NodeName name={group.name} />
            <span>
              {realNodes.length} {t("proxies.nodeCount")}
            </span>
          </h1>
        </div>
        <div className="cb-node-heading-actions">
          {/* #634：管理入口放在页面右上角动作区，不再占用侧栏标题行。 */}
          <Button onClick={onOpenSites}>
            <Icon name="globe" size={14} />
            {t("sites.title")}
          </Button>
          <Button onClick={onManageGroups}>{t("cg.title")}</Button>
          {infoNodes.length > 0 && (
            <PopoverPanel
              label={t("proxies.subscriptionInfo")}
              trigger={<Button size="small">{t("proxies.subscriptionInfo")}</Button>}
            >
              {() => (
                <div className="cb-help-copy">
                  {infoNodes.map((n) => (
                    <p key={n.name}>
                      <NodeName name={n.name} />
                    </p>
                  ))}
                </div>
              )}
            </PopoverPanel>
          )}
          <Button
            iconOnly
            className="cb-node-refresh"
            title={t("proxies.refresh")}
            aria-label={t("proxies.refresh")}
            onClick={onRefresh}
            disabled={busy || selecting !== null}
          >
            <Icon name="refresh" />
          </Button>
          {busy ? (
            <Button className="cb-node-test-all" onClick={onCancelTest} disabled={cancelling}>
              {t(cancelling ? "proxies.cancelling" : "proxies.cancelTest")}
            </Button>
          ) : (
            <Button variant="primary" className="cb-node-test-all" onClick={onTest} disabled={busy}>
              {t("proxies.testAll")}
            </Button>
          )}
        </div>
      </div>
      {automaticGroup && (
        <div className="cb-node-automatic" data-fixed={!!automaticGroup.fixed} role="status">
          <div className="cb-node-automatic-copy">
            <strong>
              {t(automaticGroup.fixed ? "proxies.manuallyFixed" : "proxies.automaticSelection")}
            </strong>
            <span>
              {automaticGroup.fixed ? (
                <>
                  <NodeName name={automaticGroup.fixed} /> · {t("proxies.fixedHint")}
                </>
              ) : (
                t("proxies.automaticHint")
              )}
            </span>
          </div>
          {automaticGroup.fixed && (
            <Button
              size="small"
              onClick={onRestoreAutomatic}
              disabled={selecting !== null}
              loading={selecting === `${automaticGroup.name}:restore`}
            >
              {t("proxies.restoreAutomatic")}
            </Button>
          )}
        </div>
      )}
      {realNodes.length > 0 && (
        <div className="cb-node-filters">
          <SearchField
            className="cb-node-search"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("proxies.search")}
            label={t("proxies.search")}
          />
          <Select
            className="cb-node-filter-select"
            size="compact"
            label={t("proxies.regionFilter")}
            value={region}
            onChange={setRegion}
            options={[
              { value: "all", label: t("proxies.allRegions") },
              ...regionChips.map((chip) => ({
                value: chip.key,
                label: `${regionLabel(chip.key)} · ${chip.count}`,
              })),
            ]}
          />
          <Select
            className="cb-node-filter-select"
            size="compact"
            label={t("proxies.sortOrder")}
            value={sortByLatency ? "latency" : "default"}
            onChange={(value) => setSortByLatency(value === "latency")}
            options={[
              { value: "default", label: t("proxies.defaultOrder") },
              { value: "latency", label: t("proxies.latencyOrder") },
            ]}
          />
          <SegmentedControl
            className="cb-node-availability"
            size="compact"
            label={t("proxies.onlyAlive")}
            value={onlyAlive ? "alive" : "all"}
            onChange={(value) => setOnlyAlive(value === "alive")}
            options={[
              { value: "all", label: t("proxies.all") },
              { value: "alive", label: t("proxies.alive") },
            ]}
          />
          <span className="cb-node-result" aria-live="polite">
            {incompleteCount > 0 && (
              <>
                <span className="cb-node-incomplete">
                  {t("proxies.incompleteCount", { n: incompleteCount })}
                </span>
                {" · "}
              </>
            )}
            {visible.length} {t("proxies.results")}
          </span>
        </div>
      )}
      {visible.length === 0 ? (
        <EmptyState
          variant="compact"
          role="status"
          className="cb-node-filter-empty"
          description={t("proxies.noMatch")}
          action={
            <Button
              size="small"
              onClick={() => {
                setQuery("");
                setRegion("all");
                setOnlyAlive(false);
                setSortByLatency(false);
              }}
            >
              {t("proxies.resetFilters")}
            </Button>
          }
        />
      ) : (
        <div className="cb-node-results">
          <div className="cb-node-grid" role="group" aria-label={nodeNameText(group.name)}>
            {visible.map((n) => {
              const sel = group.now === n.name;
              const key = nodeTestKey(group.name, n.name);
              const result = results.get(key);
              const delay = nodeDelayValue(n, result);
              const cls = delayClass(delay);
              const nodeTesting = testingNodes.has(key);
              const testLabel =
                result?.class === "ok"
                  ? `${delayText(delay, t)}${result.reviewed ? ` · ${t("proxies.reviewed")}` : ""}`
                  : result
                    ? t(`proxies.testState.${result.class}`)
                    : delayText(delay, t);
              const testDetails =
                result?.class === "ok"
                  ? `${testLabel} · ${result.target} · ${new Date(result.testedAtMs).toLocaleString()} · ${t("proxies.testSamples", { n: result.sampleCount })}`
                  : result?.previousMs != null && result.previousMs > 0
                    ? `${testLabel} · ${t("proxies.previousDelay", { ms: result.previousMs })}`
                    : testLabel;
              return (
                <div
                  key={n.name}
                  data-selected={sel || undefined}
                  data-disabled={selecting !== null || undefined}
                  className={`cb-node-card ${selecting === `${group.name}:${n.name}` ? "is-busy" : ""}`}
                >
                  {sel && (
                    <span className="cb-node-selected" aria-hidden="true">
                      <Icon name="check" size={16} strokeWidth={2} />
                    </span>
                  )}
                  <ButtonBase
                    className="cb-node-card-select"
                    disabled={selecting !== null}
                    aria-pressed={sel}
                    onClick={() => {
                      if (selecting === null) onSelect(n.name);
                    }}
                    title={[
                      nodeNameText(n.name),
                      group.kind === "URLTest" ? t("proxies.pinHint") : n.kind,
                      testDetails,
                    ].join("\n")}
                  >
                    <span className="cb-node-title">
                      <NodeName name={n.name} />
                    </span>
                  </ButtonBase>
                  <div className="cb-node-bottom">
                    <span className="cb-node-kind" title={n.kind}>
                      {friendlyKind(n.kind, t)}
                    </span>
                    <span className="cb-node-delay" title={t("proxies.delayHint")}>
                      <i
                        aria-hidden="true"
                        style={{
                          background:
                            delay == null
                              ? "var(--cb-faint)"
                              : cls === "g"
                                ? "var(--cb-ok)"
                                : cls === "y"
                                  ? "var(--cb-warn)"
                                  : "var(--cb-bad)",
                        }}
                      />
                      <span
                        className="cb-mono cb-node-delay-text"
                        style={{
                          color: nodeTesting ? "var(--cb-accent)" : "var(--cb-text-dim)",
                        }}
                      >
                        {nodeTesting ? t("proxies.testing") : testLabel}
                      </span>
                    </span>
                    <Button
                      variant="inline"
                      tone="muted"
                      iconOnly
                      size="small"
                      className="cb-node-test"
                      title={`${t("proxies.testNode")} ${nodeNameText(n.name)}`}
                      aria-label={`${t("proxies.testNode")} ${nodeNameText(n.name)}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        onTestNode(n.name);
                      }}
                      disabled={nodeTesting || busy}
                      loading={nodeTesting}
                    >
                      <Icon name="bolt" size={13} />
                    </Button>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}
    </section>
  );
}

export function nodeTestKey(group: string, node: string): string {
  return `${group}\u0000${node}`;
}

function delayText(ms: number | null, t: ReturnType<typeof useT>): string {
  if (ms == null) return "—";
  if (ms === 0) return t("proxies.timeout");
  return `${ms} ms`;
}

export function delayClass(ms: number | null): "g" | "y" | "r" | "" {
  if (ms == null) return "";
  if (ms === 0) return "r";
  if (ms <= 200) return "g";
  if (ms <= 500) return "y";
  return "r";
}
