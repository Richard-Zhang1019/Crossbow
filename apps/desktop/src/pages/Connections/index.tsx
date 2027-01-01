import { IconAction } from "@/components/IconAction";
import { useAsyncGuard, useLatest } from "@/hooks/useAsyncGuard";
import { useClipboardFeedback } from "@/hooks/useClipboardFeedback";
import SegmentedControl from "@/components/SegmentedControl";
import { SearchField } from "@/components/Controls";
import Modal from "@/components/Modal";
import Select from "@/components/Select";
import { unsubscribe } from "@/lib/unlisten";
import {
  aggregateByProcess,
  connectionDetails,
  filterConnections,
  navigateTo,
  sortConnections,
  type ProcessAgg,
} from "@/lib/workflow";
import type { TKey } from "@/i18n/i18n";
import { EmptyState } from "@/components/EmptyState";
import { ButtonBase, Button } from "@/components/Button";
import PopoverPanel from "@/components/PopoverPanel";
import NodeName from "@/components/NodeName";
import { nodeNameText } from "@/components/NodeName/nodeFlags";
import { notify } from "@/notifications/service";
import { reportDiagError } from "@/lib/diagLog";
import { useEffect, useMemo, useRef, useState } from "react";
import VirtualList from "@/components/VirtualList";
import { fmtBytes, fmtDuration } from "@/lib/format";
import { ipc, type ConnRow, type ConnSnapshot } from "@/services/ipc";
import { useT } from "@/i18n/i18n";
import {
  CONN_DEFAULT_LIMIT,
  CONN_LOAD_STEP,
  CONN_MAX_LIMIT,
  summarizeConnectionWindow,
} from "./connectionWindow";
import "./Connections.css";

const ROW_H = 48;
/** 连接详情的字段名：键集合与 connectionDetails 一一对应，缺项在编译期报错。 */
const DETAIL_LABELS = {
  Target: "col.target",
  Network: "workflow.network",
  Type: "workflow.type",
  Rule: "col.rule",
  Chain: "col.chains",
  Process: "col.process",
  ID: "workflow.id",
} as const satisfies Record<keyof ReturnType<typeof connectionDetails>, TKey>;
function detailFields(row: ConnRow) {
  const details = connectionDetails(row);
  return (Object.keys(DETAIL_LABELS) as (keyof typeof DETAIL_LABELS)[]).map(
    (key) => [key, details[key]] as const,
  );
}
// 末列「操作」：单轨放 ⋯ 触发下拉菜单（规则/断开收进菜单，行内不放两个
// 直露按钮）。grid 每子元素占一轨，轨道数必须与行内子元素数一致，
// 否则多出的子元素会落到隐式第二行掉出 48px 行高（#573/#588）。
const CONNECTION_COLUMNS = "minmax(190px,2fr) 100px minmax(160px,1.2fr) 120px 80px 80px 60px 44px";
const PROCESS_COLUMNS = "minmax(200px,1.6fr) 90px 100px 100px 90px";

/** 连接页：列表 / 按进程聚合双视图（内核 connections WS → Rust 节流聚合）。 */
export default function ConnectionsPage() {
  const t = useT();
  const [snapshot, setSnapshot] = useState<ConnSnapshot>({
    rows: [],
    upload_total: null,
    download_total: null,
    memory: null,
  });
  const [inspected, setInspected] = useState<ConnRow | null>(null);
  const [sort, setSort] = useState("default");
  const {
    copied,
    copy,
    clear: clearCopyFeedback,
  } = useClipboardFeedback<string>("connection-copy");
  const [filter, setFilter] = useState("");
  const [debouncedFilter, setDebouncedFilter] = useState("");
  const [limit, setLimit] = useState(CONN_DEFAULT_LIMIT);
  // 「只看未知进程」：点击未知进程那一行进入。搜索框显示它的名字，编辑或清空即退出。
  const [unknownOnly, setUnknownOnly] = useState(false);
  const editFilter = (value: string) => {
    const unknownLabel = t("conn.unknownProcess");
    const clearedUnknown =
      unknownOnly && value.length < unknownLabel.length && unknownLabel.startsWith(value);
    const next = clearedUnknown ? "" : value;
    setUnknownOnly(false);
    setFilter(next);
    if (!next) setDebouncedFilter(next);
    setLimit(CONN_DEFAULT_LIMIT);
  };
  const [paused, setPaused] = useState(false);
  const [view, setView] = useState<"list" | "apps">("list");
  const latest = useRef<ConnSnapshot>(snapshot);
  const queryRev = useRef(0);
  const queryErrored = useRef(false);
  const { isAlive } = useAsyncGuard();
  const queryRef = useLatest({ filter, unknownProcessOnly: unknownOnly, sort, limit });
  // 暂停是纯本地 UI 态：订阅回调经 ref 读取，避免把它挂进订阅 effect——
  // 那会让每次暂停/恢复整套拆除重建后端 connections 通道（churn，#565）。
  const pausedRef = useRef(paused);

  useEffect(() => {
    if (filter === debouncedFilter) return;
    const timer = window.setTimeout(() => setDebouncedFilter(filter), 200);
    return () => window.clearTimeout(timer);
  }, [debouncedFilter, filter]);

  useEffect(() => {
    let active = true;
    let streamErrored = false;
    const subscriber = `connections:${crypto.randomUUID()}`;
    // 先注册事件再启动流；迟到的 subscribe 完成后也必须释放本实例身份。
    const un = ipc.onConnections((s) => {
      if (!active) return;
      if (streamErrored) {
        streamErrored = false;
        void notify.resolve("connections-stream");
      }
      latest.current = s;
      if (!pausedRef.current) setSnapshot(s);
    });
    const subscribed = un
      .then(() => {
        if (active) return ipc.subscribeConnections(subscriber, true);
      })
      .then(() => {
        if (active) {
          streamErrored = false;
          void notify.resolve("connections-stream");
        }
      })
      .catch((error) => {
        if (active) {
          streamErrored = true;
          notify.error(error, "connections-stream");
        }
      });
    return () => {
      active = false;
      unsubscribe(un);
      void subscribed.then(() => ipc.unsubscribeConnections(subscriber)).catch(() => {});
    };
  }, []);

  useEffect(() => {
    // The filter edit resets the window and may leave the unknown-process view.
    // Do not install those new options on the backend with the old search text.
    if (filter !== debouncedFilter) return;
    const rev = ++queryRev.current;
    let active = true;
    void ipc
      .queryConnections({ filter, unknownProcessOnly: unknownOnly, sort, limit }, paused)
      .then((result) => {
        if (!active || rev !== queryRev.current) return;
        if (queryErrored.current) {
          queryErrored.current = false;
          void notify.resolve("connections-query");
        }
        if (!result) return;
        if (!paused) latest.current = result;
        setSnapshot(result);
      })
      .catch((error) => {
        if (!active || rev !== queryRev.current) return;
        queryErrored.current = true;
        notify.error(error, "connections-query");
      });
    return () => {
      active = false;
    };
  }, [debouncedFilter, filter, unknownOnly, sort, limit, paused]);

  const closeOne = async (id: string) => {
    try {
      await ipc.closeConnection(id);
      if (!isAlive()) return;
      // 乐观移除，并立即向后端同步最新窗口/总数；暂停期间同步更新
      // latest：恢复时不会把已断开的行闪回来（#565 / #950）。
      const prune = (s: ConnSnapshot): ConnSnapshot => {
        const nextRows = s.rows.filter((r) => r.id !== id);
        const removed = s.rows.length - nextRows.length;
        if (removed === 0) return s;
        const total = s.total !== undefined ? Math.max(0, s.total - removed) : undefined;
        const matched = s.matched !== undefined ? Math.max(0, s.matched - removed) : undefined;
        const truncated =
          matched !== undefined
            ? matched > nextRows.length
              ? (total ?? matched)
              : undefined
            : s.truncated !== undefined
              ? Math.max(0, s.truncated - removed) || undefined
              : undefined;
        return { ...s, rows: nextRows, total, matched, truncated, apps: undefined };
      };
      setSnapshot(prune);
      latest.current = prune(latest.current);
      const rev = ++queryRev.current;
      void ipc
        .queryConnections(queryRef.current, pausedRef.current)
        .then((result) => {
          if (!isAlive() || rev !== queryRev.current || !result) return;
          if (!pausedRef.current) latest.current = result;
          setSnapshot(result);
        })
        .catch((error) => {
          if (isAlive()) reportDiagError("connections-close-refresh", error);
        });
      void notify.resolve("connections-operation");
    } catch (e) {
      if (isAlive()) notify.error(e, "connections-operation");
    }
  };

  const togglePause = () => {
    const next = !pausedRef.current;
    pausedRef.current = next;
    if (!next) setSnapshot(latest.current);
    // Freeze/resume at the click, not at the end of a pending search debounce.
    setDebouncedFilter(filter);
    setPaused(next);
  };

  const rows = useMemo(
    () => sortConnections(filterConnections(snapshot.rows, filter, unknownOnly), sort),
    [snapshot, filter, sort, unknownOnly],
  );

  const apps = useMemo(
    () => snapshot.apps ?? aggregateByProcess(rows, sort),
    [snapshot.apps, rows, sort],
  );
  const isFiltered = unknownOnly || filter.trim().length > 0;
  const totalCount = snapshot.total ?? snapshot.truncated ?? snapshot.rows.length;
  const matchedCount = snapshot.matched ?? (isFiltered ? rows.length : totalCount);
  const win = summarizeConnectionWindow({
    total: totalCount,
    matched: matchedCount,
    shown: rows.length,
    limit,
    filtered: isFiltered,
  });
  const countLabel = win.hasMore
    ? isFiltered
      ? t("conn.rowCountFilteredWindow", {
          matched: win.matched,
          total: win.total,
          shown: win.shown,
        })
      : t("conn.rowCountTruncated", { n: win.total, shown: win.shown })
    : isFiltered
      ? t("conn.rowCountFiltered", { shown: win.shown, total: win.total })
      : t("conn.rowCount", { n: win.shown });
  const selected = snapshot.rows.find((r) => r.id === inspected?.id) ?? inspected;
  const copyDetails = (value: string, key = "all") => copy(key, () => value);

  return (
    <div className="cb-connections-page">
      <header className="cb-connection-toolbar">
        <h1 className="cb-connection-title">{t("conn.title")}</h1>
        <SegmentedControl
          size="compact"
          label={t("conn.title")}
          value={view}
          onChange={setView}
          options={[
            { value: "list", label: t("conn.viewList") },
            { value: "apps", label: t("conn.viewApps") },
          ]}
        />
        <SearchField
          label={t("conn.filter")}
          value={unknownOnly ? t("conn.unknownProcess") : filter}
          onChange={(e) => editFilter(e.target.value)}
          placeholder={t("conn.filter")}
          className="cb-connection-search"
        />
        <span className="cb-connections-meta">
          {`${countLabel} · ↑${fmtBytes(snapshot.upload_total)} ↓${fmtBytes(snapshot.download_total)} · ${t("conn.mem")} ${fmtBytes(snapshot.memory)}`}
        </span>
        <Select
          size="compact"
          label={t("conn.sort")}
          value={sort}
          onChange={setSort}
          options={(["default", "down", "up", "age"] as const).map((value) => ({
            value,
            label: t(`conn.sort.${value}`),
          }))}
        />
        <Button aria-pressed={paused} onClick={togglePause}>
          {paused ? t("conn.paused") : t("conn.pause")}
        </Button>
      </header>

      <div className="cb-card cb-connection-table">
        {view === "list" ? (
          <VirtualList
            items={rows}
            rowHeight={ROW_H}
            minWidth={1010}
            header={
              <div
                className="cb-th cb-table-row"
                style={{ gridTemplateColumns: CONNECTION_COLUMNS }}
              >
                <span>{t("col.target")}</span>
                <span>{t("col.rule")}</span>
                <span>{t("col.chains")}</span>
                <span>{t("col.process")}</span>
                <span className="text-right">{t("col.up")}</span>
                <span className="text-right">{t("col.down")}</span>
                <span className="text-right">{t("col.elapsed")}</span>
                <span>{t("col.actions")}</span>
              </div>
            }
            empty={
              <EmptyState
                variant="compact"
                description={totalCount === 0 ? t("conn.empty") : t("conn.noMatch")}
              />
            }
            render={(row: ConnRow) => (
              <Row
                key={row.id}
                row={row}
                onInspect={() => {
                  clearCopyFeedback();
                  setInspected(row);
                }}
                onClose={() => closeOne(row.id)}
                onRule={(process) =>
                  navigateTo({ page: "profiles", control: "cb-process-rule", source: process })
                }
              />
            )}
          />
        ) : (
          <VirtualList
            items={apps}
            rowHeight={44}
            minWidth={650}
            header={
              <div className="cb-th cb-table-row" style={{ gridTemplateColumns: PROCESS_COLUMNS }}>
                <span>{t("col.process")}</span>
                <span className="text-right">{t("conn.connCount")}</span>
                <span className="text-right">{t("col.up")}</span>
                <span className="text-right">{t("col.down")}</span>
                <span className="text-right">{t("col.elapsed")}</span>
              </div>
            }
            empty={
              <EmptyState
                variant="compact"
                description={totalCount === 0 ? t("conn.empty") : t("conn.noMatch")}
              />
            }
            render={(app: ProcessAgg) => (
              <AppRow
                key={app.process}
                agg={app}
                onInspect={() => {
                  // 未知进程的行没有可匹配的进程名，只能用开关表示「只看这些」。
                  setFilter(app.process);
                  setDebouncedFilter(app.process);
                  setUnknownOnly(!app.process);
                  setLimit(CONN_DEFAULT_LIMIT);
                  setView("list");
                }}
              />
            )}
          />
        )}
      </div>
      {view === "list" && win.showBar && (
        <div className="cb-connections-window-bar">
          <span>
            {win.hasMore
              ? isFiltered
                ? t("conn.windowNoticeFiltered", {
                    matched: win.matched,
                    total: win.total,
                    shown: win.shown,
                  })
                : t("conn.windowNotice", { total: win.total, shown: win.shown })
              : isFiltered
                ? t("conn.windowExpandedFiltered", {
                    matched: win.matched,
                    total: win.total,
                    shown: win.shown,
                  })
                : t("conn.windowExpanded", { total: win.total, shown: win.shown })}
          </span>
          <div className="cb-connections-window-actions">
            {win.canLoadMore && (
              <Button
                size="small"
                onClick={() => setLimit((prev) => Math.min(CONN_MAX_LIMIT, prev + CONN_LOAD_STEP))}
              >
                {t("conn.loadMore", { n: win.nextStep })}
              </Button>
            )}
            {win.isExpanded && (
              <Button size="small" onClick={() => setLimit(CONN_DEFAULT_LIMIT)}>
                {t("conn.collapseWindow", { n: CONN_DEFAULT_LIMIT })}
              </Button>
            )}
          </div>
        </div>
      )}
      {selected && (
        <Modal
          width={520}
          open
          footer={
            <div className="actions">
              <Button
                onClick={() =>
                  navigateTo({ page: "profiles", control: "cb-user-rule", source: selected.host })
                }
              >
                {t("ur.fromConnection")}
              </Button>
              {selected.process && (
                <Button
                  onClick={() =>
                    navigateTo({
                      page: "profiles",
                      control: "cb-process-rule",
                      source: selected.process,
                    })
                  }
                >
                  {t("pr.fromConnection")}
                </Button>
              )}
              <span role="status" style={{ marginInlineStart: "auto" }}>
                {copied ? t("workflow.copied") : ""}
              </span>
              <Button
                variant="primary"
                onClick={() =>
                  void copyDetails(
                    JSON.stringify(
                      {
                        ...connectionDetails(selected),
                        upload: selected.up,
                        download: selected.down,
                        elapsed_ms: selected.elapsed_ms,
                      },
                      null,
                      2,
                    ),
                  )
                }
              >
                {t("workflow.copyAll")}
              </Button>
            </div>
          }
          title={t("conn.details")}
          onCancel={() => {
            clearCopyFeedback();
            setInspected(null);
          }}
        >
          {!snapshot.rows.some((r) => r.id === selected.id) && (
            <p className="cb-control-note">{t("conn.closedDetail")}</p>
          )}
          <dl className="cb-connection-details">
            {selected &&
              detailFields(selected).map(([key, value]) => (
                <div key={key} style={{ gridTemplateColumns: "84px minmax(0,1fr)" }}>
                  <dt>{t(DETAIL_LABELS[key])}</dt>
                  <dd className="cb-selectable">
                    {value || "—"}
                    <IconAction
                      style={{ marginInlineStart: "var(--cb-space-4)" }}
                      icon="copy"
                      success={copied === key}
                      disabled={!value}
                      onClick={() => void copyDetails(value, key)}
                      label={
                        copied === key
                          ? t("workflow.copied")
                          : `${t("workflow.copy")} ${t(DETAIL_LABELS[key])}`
                      }
                    />
                  </dd>
                </div>
              ))}
          </dl>
          <p className="cb-control-note">{t("ur.priority")}</p>
        </Modal>
      )}
    </div>
  );
}

/* Empty state moved to shared EmptyState component. */

function Row({
  row,
  onClose,
  onInspect,
  onRule,
}: {
  row: ConnRow;
  onClose: () => void;
  onInspect: () => void;
  onRule: (process: string) => void;
}) {
  const t = useT();
  return (
    <div
      className="cb-table-row cb-selectable cb-mono cb-connection-row"
      onClick={(e) => {
        if (!(e.target as Element).closest("button") && !window.getSelection()?.toString())
          onInspect();
      }}
      style={{
        height: ROW_H,
        gridTemplateColumns: CONNECTION_COLUMNS,
        fontSize: "var(--cb-type-body)",
        color: "var(--cb-text-dim)",
      }}
    >
      <ButtonBase
        className="cb-connection-row-trigger truncate"
        title={row.host}
        aria-label={`${t("conn.details")} ${row.host}`}
        onClick={() => {
          if (!window.getSelection()?.toString()) onInspect();
        }}
      >
        {row.network && <span className="cb-connection-net">{row.network.toUpperCase()}</span>}
        {row.host}
      </ButtonBase>
      <span className="truncate" title={row.rule}>
        {row.rule}
      </span>
      <span className="truncate" title={nodeNameText(row.chains)}>
        <span className="cb-conn-chain-pill" data-direct={row.chains === "DIRECT" || undefined}>
          <NodeName name={row.chains} />
        </span>
      </span>
      <span className="cb-conn-process truncate">
        <ProcessAvatar name={row.process} size={14} />
        {row.process}
      </span>
      <span className="text-right">{fmtBytes(row.up)}</span>
      <span className="text-right">{fmtBytes(row.down)}</span>
      <span className="text-right">{fmtDuration(row.elapsed_ms)}</span>
      <PopoverPanel
        label={t("col.actions")}
        className="cb-row-menu-panel"
        trigger={
          <ButtonBase className="cb-row-actions-trigger" aria-label={t("col.actions")}>
            ⋯
          </ButtonBase>
        }
      >
        {(close) => (
          <div className="cb-row-menu">
            {/* 没有进程名的连接建不了进程规则，不提供这个入口。 */}
            {row.process && (
              <ButtonBase
                className="cb-row-menu-item"
                onClick={() => {
                  close();
                  onRule(row.process);
                }}
              >
                {t("conn.rule")}
              </ButtonBase>
            )}
            <ButtonBase
              className="cb-row-menu-item cb-row-menu-item-danger"
              onClick={() => {
                close();
                onClose();
              }}
            >
              {t("conn.close")}
            </ButtonBase>
          </div>
        )}
      </PopoverPanel>
    </div>
  );
}

// ---------- 按进程聚合（aggregateByProcess 在 lib/workflow.ts）----------

function AppRow({ agg, onInspect }: { agg: ProcessAgg; onInspect: () => void }) {
  const t = useT();
  return (
    <ButtonBase
      onClick={onInspect}
      title={t("conn.inspectHint")}
      className="cb-table-row cb-app-row w-full text-left"
      style={{
        height: 44,
        gridTemplateColumns: PROCESS_COLUMNS,
      }}
    >
      <span className="cb-app-process truncate">
        <ProcessAvatar name={agg.process} size={22} />
        <span
          className="cb-selectable truncate text-[var(--cb-type-secondary)]"
          style={{ color: "var(--cb-text)" }}
        >
          {agg.process.trim() ? agg.process : t("conn.unknownProcess")}
        </span>
      </span>
      <span
        className="cb-mono text-right text-[var(--cb-type-compat-11_5)]"
        style={{ color: "var(--cb-text-dim)" }}
      >
        {agg.count}
      </span>
      <span className="cb-mono text-right text-[var(--cb-type-compat-11_5)]">
        {fmtBytes(agg.up)}
      </span>
      <span className="cb-mono text-right text-[var(--cb-type-compat-11_5)]">
        {fmtBytes(agg.down)}
      </span>
      <span
        className="cb-mono text-right text-[var(--cb-type-compat-11_5)]"
        style={{ color: "var(--cb-faint)" }}
      >
        {fmtDuration(agg.maxElapsed)}
      </span>
    </ButtonBase>
  );
}

// ---------- 进程图标（首字母圆形 badge，色板哈希） ----------

const AVATAR_COLORS: [string, string][] = [
  ["var(--cb-avatar-0-bg)", "var(--cb-avatar-0-fg)"],
  ["var(--cb-avatar-1-bg)", "var(--cb-avatar-1-fg)"],
  ["var(--cb-avatar-2-bg)", "var(--cb-avatar-2-fg)"],
  ["var(--cb-avatar-3-bg)", "var(--cb-avatar-3-fg)"],
  ["var(--cb-avatar-4-bg)", "var(--cb-avatar-4-fg)"],
  ["var(--cb-avatar-5-bg)", "var(--cb-avatar-5-fg)"],
];

export function ProcessAvatar({ name, size = 14 }: { name: string; size?: number }) {
  const trimmed = name.trim();
  const letter = (trimmed[0] ?? "?").toUpperCase();
  let hash = 0;
  for (let i = 0; i < trimmed.length; i++) {
    hash = (hash * 31 + trimmed.charCodeAt(i)) >>> 0;
  }
  const [bg, fg] = AVATAR_COLORS[hash % AVATAR_COLORS.length];
  return (
    <span
      className="cb-process-avatar"
      style={{
        width: size,
        height: size,
        background: bg,
        color: fg,
        fontSize: `calc(${size}px * var(--cb-avatar-label-scale))`,
        lineHeight: "var(--cb-leading-1)",
      }}
    >
      {letter}
    </span>
  );
}
