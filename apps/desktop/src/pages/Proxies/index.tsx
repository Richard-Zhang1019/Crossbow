import CustomGroups from "@/components/CustomGroups";
import { useAsyncGuard } from "@/hooks/useAsyncGuard";
import { useInterval } from "@/hooks/useTimers";
import { SearchField } from "@/components/Controls";
import { friendlyKind } from "@/layouts/layout";
import "./Proxies.css";
import NodeName from "@/components/NodeName";
import { nodeNameText } from "@/components/NodeName/nodeFlags";
import { notify } from "@/notifications/service";
import { reportDiagError } from "@/lib/diagLog";
import { useCallback, useEffect, useRef, useState } from "react";
import { Button, ButtonBase } from "@/components/Button";
import { ipc, type NodeDelayOutcome, type NodeDelayContext, type GroupView } from "@/services/ipc";
import { useT } from "@/i18n/i18n";
import { EmptyState } from "@/components/EmptyState";
import { PageHead } from "@/components/PageHead";
import SiteConnectivity from "@/components/SiteConnectivity";
import { Icon } from "@/components/Icon";
import Modal from "@/components/Modal";
import { navigateTo } from "@/lib/workflow";
import { useDesktopState } from "@/state/DesktopStateProvider";
import { nodeDelayValue, runNodeDelayQueue, type NodeDelayDisplay } from "./nodeDelay";
import {
  NULL_RETRY_MS,
  phaseAfterReadFailure,
  shouldRetryNullSnapshot,
  type ProxiesPhase,
} from "./loadPhase";

import { delayClass, GroupCard, INFO_NAME, nodeTestKey } from "./GroupCard";
type NodeTest = {
  id: string | null;
  cancelled: boolean;
  ended: boolean;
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
  const selectionPhase = useRef<"writing" | "refreshing" | null>(null);
  const snapshotRevision = useRef(0);
  const { isAlive } = useAsyncGuard();
  const { subscribeCoreStatus, subscribeProfileSwitched } = useDesktopState();

  const stopTest = useCallback(() => {
    const task = activeTest.current;
    if (!task || task.cancelled) return;
    task.cancelled = true;
    if (task.id && !task.ended) {
      task.ended = true;
      void ipc.endNodeDelayTest(task.id).catch(() => {});
    }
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
              if (!selectionPhase.current) void load(true);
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
    const offCore = subscribeCoreStatus((s) => {
      // Suppress transient states during the mutation only. An event during
      // readback must invalidate that snapshot even while selection stays locked.
      if (selectionPhase.current === "writing") return;
      if (s.state !== "Running") updateSnapshot(null, []);
      void load(s.state !== "Running");
    });
    const offProfile = subscribeProfileSwitched(() => {
      updateSnapshot(null, []);
      void load();
    });
    return () => {
      offCore();
      offProfile();
      window.clearTimeout(retryTimer.current);
      ++snapshotRevision.current;
      stopTest();
    };
  }, [load, stopTest, updateSnapshot, subscribeCoreStatus, subscribeProfileSwitched]);

  useInterval(() => {
    if (!document.hidden && !selectionPhase.current) void load(true);
  }, 5000);

  const testNodes = async (name: string, nodeNames: string[]) => {
    const context = testContext.current;
    if (!context || activeTest.current || nodeNames.length === 0) return;
    const previous = new Map(
      currentGroups.current
        .find((group) => group.name === name)
        ?.nodes.map((node) => [node.name, node.delay_ms] as const),
    );
    const task: NodeTest = {
      id: null,
      cancelled: false,
      ended: false,
      pending: new Set(nodeNames),
      previous,
    };
    activeTest.current = task;
    setTesting(name);
    setTestingNodes(new Set(nodeNames.map((node) => nodeTestKey(name, node))));
    const contextMatches = () =>
      testContext.current?.revision === context.revision &&
      testContext.current?.pid === context.pid;
    const current = () =>
      isAlive() && activeTest.current === task && !task.cancelled && contextMatches();
    const isMember = (node: string) =>
      currentGroups.current.some((g) => g.name === name && g.nodes.some((n) => n.name === node));
    let errors = 0;
    const apply = (node: string, result: NodeDelayOutcome) => {
      task.pending.delete(node);
      const key = nodeTestKey(name, node);
      if (isAlive()) {
        setTestingNodes((old) => {
          const next = new Set(old);
          next.delete(key);
          return next;
        });
      }
      if (!isAlive() || !isMember(node)) return;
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
      if (task.id && !task.ended) {
        task.ended = true;
        await ipc
          .endNodeDelayTest(task.id)
          .catch((error) => reportDiagError("proxies-end-delay-test", error));
      }
      if (activeTest.current === task) {
        activeTest.current = null;
        if (isAlive()) {
          setTesting(null);
          setCancelling(false);
          setTestingNodes(new Set());
        }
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
    if (selectionPhase.current) return;
    window.clearTimeout(retryTimer.current);
    selectionPhase.current = "writing";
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
      selectionPhase.current = "refreshing";
      if (isAlive()) await load();
      selectionPhase.current = null;
      if (isAlive()) setSelecting(null);
    }
  };

  const restoreAutomatic = async (group: string) => {
    if (selectionPhase.current) return;
    window.clearTimeout(retryTimer.current);
    selectionPhase.current = "writing";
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
      selectionPhase.current = "refreshing";
      if (isAlive()) await load();
      selectionPhase.current = null;
      if (isAlive()) setSelecting(null);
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
