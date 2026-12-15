import CustomGroups from "@/components/CustomGroups";
import { useInterval } from "@/hooks/useTimers";
import SegmentedControl from "@/components/SegmentedControl";
import { SearchField } from "@/components/Controls";
import PopoverPanel from "@/components/PopoverPanel";
import { friendlyKind } from "@/layouts/layout";
import "./Proxies.css";
import Select from "@/components/Select";
import NodeName from "@/components/NodeName";
import { nodeNameText } from "@/components/NodeName/nodeFlags";
import { notify } from "@/notifications/service";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Button, ButtonBase } from "@/components/Button";
import {
  ipc,
  type NodeDelayOutcome,
  type NodeDelayContext,
  type GroupView,
  type NodeView,
} from "@/services/ipc";
import { lookup, useT } from "@/i18n/i18n";
import { EmptyState } from "@/components/EmptyState";
import { PageHead } from "@/components/PageHead";
import SiteConnectivity from "@/components/SiteConnectivity";
import { Icon } from "@/components/Icon";
import Modal from "@/components/Modal";
import { navigateTo } from "@/lib/workflow";
import { subscriptionCleanup } from "@/lib/unlisten";
import {
  comparableNodeDelay,
  nodeDelayValue,
  runNodeDelayQueue,
  type NodeDelayDisplay,
} from "./nodeDelay";
import {
  NULL_RETRY_MS,
  phaseAfterReadFailure,
  shouldRetryNullSnapshot,
  type ProxiesPhase,
} from "./loadPhase";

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
const INFO_NAME = /剩余流量|套餐到期|到期时间|官网|重置/;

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

type NodeTest = {
  id: string | null;
  cancelled: boolean;
  pending: Set<string>;
  previous: Map<string, number | null>;
};

function testOutcome(kind: NodeDelayOutcome["class"]): NodeDelayDisplay {
  return {
    class: kind,
    delayMs: null,
    reviewed: false,
    target: "",
    testedAtMs: 0,
    sampleCount: 0,
    detail: "",
  };
}

/** 代理组页（v3，#141）：地区聚类 + 过滤工具栏 + 悬停单节点测速。 */
export default function ProxiesPage() {
  const [manageGroups, setManageGroups] = useState(false);
  const [sitesOpen, setSitesOpen] = useState(false);
  const t = useT();
  const [groupName, setGroupName] = useState("");
  const [groupQuery, setGroupQuery] = useState("");
  const [groups, setGroups] = useState<GroupView[]>([]);
  const [phase, setPhase] = useState<ProxiesPhase>("loading");
  const phaseRef = useRef<ProxiesPhase>("loading");
  const nullRetries = useRef(0);
  // 只在确实报告过读取失败后才发恢复：后台每 5 秒轮询一次，不必每次都发一条 resolve。
  const loadReported = useRef(false);
  const retryTimer = useRef<number | undefined>(undefined);
  const [starting, setStarting] = useState(false);
  const [testing, setTesting] = useState<string | null>(null);
  const [testingNodes, setTestingNodes] = useState<Set<string>>(new Set());
  const [results, setResults] = useState<Map<string, NodeDelayDisplay>>(new Map());
  const [cancelling, setCancelling] = useState(false);
  const activeTest = useRef<NodeTest | null>(null);
  const testContext = useRef<NodeDelayContext | null>(null);
  const currentGroups = useRef<GroupView[]>([]);
  const [selecting, setSelecting] = useState<string | null>(null);
  const selectionInFlight = useRef(false);
  const snapshotRevision = useRef(0);

  const stopTest = useCallback(() => {
    const task = activeTest.current;
    if (!task || task.cancelled) return;
    task.cancelled = true;
    if (task.id) void ipc.endNodeDelayTest(task.id).catch(() => {});
  }, []);

  const updateSnapshot = useCallback(
    (context: NodeDelayContext | null, snapshot: GroupView[]) => {
      const previous = testContext.current;
      if (context?.revision !== previous?.revision || context?.pid !== previous?.pid) {
        stopTest();
        setResults(new Map());
      } else {
        const members = new Set(
          snapshot.flatMap((g) => g.nodes.map((n) => nodeTestKey(g.name, n.name))),
        );
        setResults((old) => new Map([...old].filter(([key]) => members.has(key))));
      }
      testContext.current = context;
      currentGroups.current = snapshot;
      setGroups(snapshot);
    },
    [stopTest],
  );

  const load = useCallback(
    async (silent = false) => {
      window.clearTimeout(retryTimer.current);
      const revision = ++snapshotRevision.current;
      // 主动读取（进入页面、刷新按钮、事件触发）重新计算空快照的重读额度。
      if (!silent) nullRetries.current = 0;
      // 阶段只经这里落地：异步回调里通过 phaseRef 读到的是当前值，不是闭包里的旧值。
      const to = (next: ProxiesPhase) => {
        phaseRef.current = next;
        setPhase(next);
      };
      if (!silent && currentGroups.current.length === 0) to("loading");
      try {
        const [profile, core] = await Promise.all([ipc.activeProfileId(), ipc.coreStatus()]);
        if (revision !== snapshotRevision.current) return;
        if (!profile || core.state !== "Running") {
          // 安装信息读取失败时仍展示已确认的停止状态，不假定内核已安装。
          // 无配置/启动中无需额外读取；错误只在主动进入页面时提示，轮询重试。
          const engine =
            profile && core.state !== "Starting"
              ? await ipc.getEngineConfig().catch((error) => {
                  if (revision === snapshotRevision.current && !silent)
                    notify.error(error, "proxies-engine-read");
                  return null;
                })
              : null;
          if (engine && revision === snapshotRevision.current)
            void notify.resolve("proxies-engine-read");
          if (revision !== snapshotRevision.current) return;
          const missing =
            profile && core.state !== "Starting" && engine !== null && !engine.core_installed;
          updateSnapshot(null, []);
          to(!profile ? "noConfig" : missing ? "missingCore" : "stopped");
          if (loadReported.current) {
            loadReported.current = false;
            void notify.resolve("proxies-load");
          }
          return;
        }
        const snapshot = await ipc.proxiesTestSnapshot();
        if (revision !== snapshotRevision.current) return;
        if (snapshot) {
          nullRetries.current = 0;
          updateSnapshot(snapshot.context, snapshot.groups);
          to("ready");
          if (loadReported.current) {
            loadReported.current = false;
            void notify.resolve("proxies-load");
          }
        } else if (phaseRef.current === "loading") {
          // 读取期间内核上下文变了（重启竞态）时后端返回 null：首屏还停在加载中就尽快
          // 重读，连续落空则转为错误态，由 5 秒轮询接手，不让加载态无限转下去。
          if (shouldRetryNullSnapshot(nullRetries.current)) {
            nullRetries.current += 1;
            window.clearTimeout(retryTimer.current);
            retryTimer.current = window.setTimeout(() => {
              if (!selectionInFlight.current) void load(true);
            }, NULL_RETRY_MS);
          } else to("error");
        }
      } catch (e) {
        if (revision !== snapshotRevision.current) return;
        if (!silent) {
          loadReported.current = true;
          notify.error(e, "proxies-load");
        }
        // 屏幕上已有节点网格时保留它和用户当前的筛选，下一轮轮询会重读。
        to(phaseAfterReadFailure(phaseRef.current, currentGroups.current.length > 0));
      }
    },
    [updateSnapshot],
  );

  useEffect(() => {
    void load();
    const un = ipc.onCoreStatus((s) => {
      if (s.state !== "Running") updateSnapshot(null, []);
      if (!selectionInFlight.current) void load(s.state !== "Running");
    });
    const switched = () => {
      updateSnapshot(null, []);
      void load();
    };
    window.addEventListener("cb:profile-switched", switched);
    const cleanup = subscriptionCleanup(un);
    return () => {
      window.removeEventListener("cb:profile-switched", switched);
      window.clearTimeout(retryTimer.current);
      ++snapshotRevision.current;
      stopTest();
      cleanup();
    };
  }, [load, stopTest, updateSnapshot]);

  useInterval(() => {
    if (!document.hidden && !selectionInFlight.current) void load(true);
  }, 5000);

  const testNodes = async (name: string, nodeNames: string[]) => {
    const context = testContext.current;
    if (!context || activeTest.current || nodeNames.length === 0) return;
    const previous = new Map(
      currentGroups.current
        .find((group) => group.name === name)
        ?.nodes.map((node) => [node.name, node.delay_ms] as const),
    );
    const task: NodeTest = { id: null, cancelled: false, pending: new Set(nodeNames), previous };
    activeTest.current = task;
    setTesting(name);
    setTestingNodes(new Set(nodeNames.map((node) => nodeTestKey(name, node))));
    const contextMatches = () =>
      testContext.current?.revision === context.revision &&
      testContext.current?.pid === context.pid;
    const current = () => activeTest.current === task && !task.cancelled && contextMatches();
    const isMember = (node: string) =>
      currentGroups.current.some((g) => g.name === name && g.nodes.some((n) => n.name === node));
    let errors = 0;
    const apply = (node: string, result: NodeDelayOutcome) => {
      task.pending.delete(node);
      const key = nodeTestKey(name, node);
      setTestingNodes((old) => {
        const next = new Set(old);
        next.delete(key);
        return next;
      });
      if (!isMember(node)) return;
      if (result.class === "controller" || result.class === "failed" || result.class === "skipped")
        errors++;
      setResults((old) =>
        !task.cancelled && contextMatches() && isMember(node)
          ? new Map(old).set(key, { ...result, previousMs: task.previous.get(node) })
          : old,
      );
    };

    try {
      const ticket = await ipc.beginNodeDelayTest(context, nodeNames.length);
      if (!ticket) {
        if (current()) {
          for (const node of task.pending) apply(node, testOutcome("skipped"));
        }
        return;
      }
      task.id = ticket.id;
      const invalidated = await runNodeDelayQueue(
        nodeNames,
        performance.now() + ticket.budgetMs,
        current,
        async (node) => {
          if (!isMember(node)) return undefined;
          return ipc
            .testNodeDelayStructured(ticket.id, node)
            .catch(() => testOutcome("controller"));
        },
        apply,
      );
      if (invalidated && current()) {
        stopTest();
        void load(true);
      } else if (current()) {
        for (const node of task.pending) apply(node, testOutcome("skipped"));
        // #667：部分节点测速未完成属于测速结果信息，视为已完成且不进入待处理；
        // 按批次生成独立 operationId + 共享 dedupeKey，避免 5 秒过期后后续测速被静音或覆写真实故障详情。
        if (errors) {
          void notify.publish({
            kind: "info",
            titleKey: "proxies.testAll",
            description: t("proxies.testIncomplete", { n: errors }),
            source: "proxies-test",
            operationId: `proxies-test-incomplete:${ticket.id}`,
            dedupeKey: "proxies-test-incomplete",
          });
        } else {
          void notify.resolve("proxies-test");
        }
      }
    } catch (error) {
      if (current()) notify.error(error, "proxies-test");
    } finally {
      if (task.id) await ipc.endNodeDelayTest(task.id).catch(() => {});
      if (activeTest.current === task) {
        activeTest.current = null;
        setTesting(null);
        setCancelling(false);
        setTestingNodes(new Set());
      }
    }
  };

  const cancelTest = (group: string) => {
    const task = activeTest.current;
    if (!task || task.cancelled) return;
    stopTest();
    setCancelling(true);
    setTestingNodes(new Set());
    const context = testContext.current;
    setResults((old) => {
      if (
        context?.revision !== testContext.current?.revision ||
        context?.pid !== testContext.current?.pid
      )
        return old;
      const next = new Map(old);
      for (const node of task.pending) {
        next.set(nodeTestKey(group, node), {
          ...testOutcome("cancelled"),
          previousMs: task.previous.get(node),
        });
      }
      return next;
    });
  };

  const select = async (group: string, node: string) => {
    if (selectionInFlight.current) return;
    window.clearTimeout(retryTimer.current);
    selectionInFlight.current = true;
    ++snapshotRevision.current;
    setSelecting(`${group}:${node}`);
    try {
      await notify.run(
        `proxy-select-${group}`,
        t("proxies.selectNode"),
        () => ipc.selectProxy(group, node),
        undefined,
        { feedback: "error-only", titleKey: "proxies.selectNode" },
      );
    } finally {
      await load();
      selectionInFlight.current = false;
      setSelecting(null);
    }
  };

  const restoreAutomatic = async (group: string) => {
    if (selectionInFlight.current) return;
    window.clearTimeout(retryTimer.current);
    selectionInFlight.current = true;
    ++snapshotRevision.current;
    setSelecting(`${group}:restore`);
    try {
      await notify.run(
        `proxy-restore-${group}`,
        t("proxies.restoreAutomatic"),
        () => ipc.resetProxySelection(group),
        undefined,
        { feedback: "error-only", titleKey: "proxies.restoreAutomatic" },
      );
    } finally {
      await load();
      selectionInFlight.current = false;
      setSelecting(null);
    }
  };

  const selectedGroup = groups.find((group) => group.name === groupName) ?? groups[0];
  const automaticGroup =
    selectedGroup?.kind === "URLTest"
      ? selectedGroup
      : groups.find((group) => group.name === selectedGroup?.now && group.kind === "URLTest");
  return (
    <div className="cb-proxies-page cb-node-toolbar-page">
      {(phase !== "ready" || groups.length === 0) && (
        <PageHead title={t("studio.nodes")} meta={t("studio.nodesHint")}>
          <Button disabled={phase === "loading"} onClick={() => void load()}>
            <Icon name="refresh" />
            {t("proxies.refresh")}
          </Button>
          <Button onClick={() => setManageGroups(true)}>{t("cg.title")}</Button>
        </PageHead>
      )}
      {manageGroups && (
        <CustomGroups onClose={() => setManageGroups(false)} onChanged={() => void load()} />
      )}
      {phase !== "ready" || groups.length === 0 ? (
        <EmptyState
          role="status"
          busy={phase === "loading"}
          icon="bolt"
          title={t(`proxies.state.${phase === "ready" ? "noGroups" : phase}`)}
          description={t(`proxies.hint.${phase === "ready" ? "noGroups" : phase}`)}
          action={
            phase === "noConfig" ? (
              <Button
                onClick={() => navigateTo({ page: "profiles", control: "cb-import-profile" })}
              >
                {t("studio.importSource")}
              </Button>
            ) : phase === "missingCore" ? (
              <Button onClick={() => navigateTo({ page: "home", control: "cb-first-connection" })}>
                {t("setup.downloadAction")}
              </Button>
            ) : phase === "stopped" ? (
              <Button
                loading={starting}
                disabled={starting}
                onClick={async () => {
                  setStarting(true);
                  try {
                    await notify.run(
                      "nodes-start-core",
                      t("home.core"),
                      () => ipc.coreStart(),
                      undefined,
                      { feedback: "error-only", titleKey: "home.core" },
                    );
                  } finally {
                    setStarting(false);
                    await load();
                  }
                }}
              >
                {t("proxies.startCore")}
              </Button>
            ) : phase === "error" ? (
              <Button onClick={() => void load()}>{t("home.retryState")}</Button>
            ) : undefined
          }
        />
      ) : (
        <div className="cb-context-layout">
          <nav className="cb-context-nav" aria-label={t("studio.groups")}>
            <p className="cb-node-nav-caption">
              {t("studio.groups")}
              <span className="cb-node-nav-count">{groups.length}</span>
            </p>
            {groups.length > 6 && (
              <SearchField
                className="cb-group-search"
                label={t("layout.searchGroups")}
                placeholder={t("layout.searchGroups")}
                value={groupQuery}
                onChange={(e) => setGroupQuery(e.target.value)}
              />
            )}
            <div className="cb-context-scroll">
              {(() => {
                const activeGroupQuery = groups.length > 6 ? groupQuery.trim().toLowerCase() : "";
                const filteredGroups = activeGroupQuery
                  ? groups.filter((group) => group.name.toLowerCase().includes(activeGroupQuery))
                  : groups;
                return (
                  <>
                    {filteredGroups.map((group) => {
                      const nowNode = group.now
                        ? group.nodes.find((n) => n.name === group.now)
                        : undefined;
                      const nowResult = group.now
                        ? results.get(nodeTestKey(group.name, group.now))
                        : undefined;
                      const nowDelay = nowNode ? nodeDelayValue(nowNode, nowResult) : null;
                      const nowCls = delayClass(nowDelay);
                      const dotColor =
                        nowDelay == null
                          ? "var(--cb-faint)"
                          : nowCls === "g"
                            ? "var(--cb-ok)"
                            : nowCls === "y"
                              ? "var(--cb-warn)"
                              : "var(--cb-bad)";
                      return (
                        <ButtonBase
                          key={group.name}
                          title={`${nodeNameText(group.name)} · ${friendlyKind(group.kind, t)}`}
                          className={`cb-group-item ${selectedGroup?.name === group.name ? "active" : ""}`}
                          aria-current={selectedGroup?.name === group.name ? "page" : undefined}
                          onClick={() => setGroupName(group.name)}
                        >
                          <span className="cb-group-item-head">
                            <span className="cb-group-item-name">
                              <NodeName name={group.name} />
                            </span>
                            <small className="cb-group-item-kind">
                              {group.kind === "URLTest" && group.fixed
                                ? t("proxies.manuallyFixed")
                                : friendlyKind(group.kind, t)}
                            </small>
                          </span>
                          <span className="cb-group-item-now">
                            <i aria-hidden="true" style={{ background: dotColor }} />
                            <span className="cb-group-item-target">
                              <NodeName name={group.now ?? "—"} />
                            </span>
                            {nowDelay != null && nowDelay > 0 && (
                              <small className="cb-group-item-ms">{nowDelay} ms</small>
                            )}
                          </span>
                        </ButtonBase>
                      );
                    })}
                    {activeGroupQuery && filteredGroups.length === 0 && (
                      <EmptyState
                        variant="inline"
                        className="cb-group-empty"
                        description={t("proxies.noMatch")}
                      />
                    )}
                  </>
                );
              })()}
            </div>
          </nav>
          <div className="cb-nodes-workspace">
            {selectedGroup && (
              <GroupCard
                key={`${selectedGroup.name}:${testContext.current?.revision}:${testContext.current?.pid}`}
                group={selectedGroup}
                automaticGroup={automaticGroup}
                busy={testing !== null}
                testingNodes={testingNodes}
                results={results}
                cancelling={cancelling}
                selecting={selecting}
                onRefresh={() => void load()}
                onRestoreAutomatic={() => automaticGroup && restoreAutomatic(automaticGroup.name)}
                onTest={() =>
                  testNodes(
                    selectedGroup.name,
                    selectedGroup.nodes.filter((n) => !INFO_NAME.test(n.name)).map((n) => n.name),
                  )
                }
                onCancelTest={() => {
                  if (testing) cancelTest(testing);
                }}
                onManageGroups={() => setManageGroups(true)}
                onOpenSites={() => setSitesOpen(true)}
                onTestNode={(node) => testNodes(selectedGroup.name, [node])}
                onSelect={(node) => select(selectedGroup.name, node)}
              />
            )}
          </div>
          <Modal
            width={560}
            open={sitesOpen}
            title={t("sites.title")}
            footer={null}
            onCancel={() => setSitesOpen(false)}
          >
            <SiteConnectivity
              contextKey={groups.map((group) => `${group.name}:${group.now ?? ""}`).join(";")}
            />
          </Modal>
        </div>
      )}
    </div>
  );
}

function GroupCard({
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
                  role="button"
                  tabIndex={0}
                  onClick={() => {
                    if (selecting === null) onSelect(n.name);
                  }}
                  onKeyDown={(e) => {
                    if (e.target === e.currentTarget && (e.key === "Enter" || e.key === " ")) {
                      e.preventDefault();
                      if (selecting === null) onSelect(n.name);
                    }
                  }}
                  aria-disabled={selecting !== null}
                  aria-pressed={sel}
                  data-selected={sel || undefined}
                  className={`cb-node-card ${selecting === `${group.name}:${n.name}` ? "is-busy" : ""}`}
                  title={[
                    group.kind === "URLTest" ? t("proxies.pinHint") : n.kind,
                    testDetails,
                  ].join("\n")}
                >
                  {sel && (
                    <span className="cb-node-selected" aria-hidden="true">
                      <Icon name="check" size={16} strokeWidth={2} />
                    </span>
                  )}
                  <div className="cb-node-title" title={nodeNameText(n.name)}>
                    <NodeName name={n.name} />
                  </div>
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

function nodeTestKey(group: string, node: string): string {
  return `${group}\u0000${node}`;
}

function delayText(ms: number | null, t: ReturnType<typeof useT>): string {
  if (ms == null) return "—";
  if (ms === 0) return t("proxies.timeout");
  return `${ms} ms`;
}

function delayClass(ms: number | null): "g" | "y" | "r" | "" {
  if (ms == null) return "";
  if (ms === 0) return "r";
  if (ms <= 200) return "g";
  if (ms <= 500) return "y";
  return "r";
}
