import { useAsyncGuard, useLatest } from "@/hooks/useAsyncGuard";
import { useClipboardFeedback } from "@/hooks/useClipboardFeedback";
import { useTimeout } from "@/hooks/useTimers";
import { Icon } from "@/components/Icon";
import Modal from "@/components/Modal";
import Select from "@/components/Select";
import { SearchField } from "@/components/Controls";
import { EmptyState } from "@/components/EmptyState";
import { ButtonBase, Button } from "@/components/Button";
import NodeName from "@/components/NodeName";
import { notify } from "@/notifications/service";
import { useDesktopState } from "@/state/DesktopStateProvider";
import { unsubscribe } from "@/lib/unlisten";
import {
  Fragment,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { ipc, type LogEntry } from "@/services/ipc";
import { useT } from "@/i18n/i18n";
import "./Logs.css";
import { LogHistory } from "./logHistory";
import { parseLog, splitRule, normalizeLogLevel, type LogLevel } from "./logParse";
import { LogReadingWindow } from "./logReading";
import {
  consumeSingBox,
  flushExpiredSingBox,
  MAX_SINGBOX_PENDING,
  nextSingBoxFlushDelay,
  type SbPending,
} from "./singBoxLog";

const MAX_LINES = 2000;
const RENDER_TAIL = 500;

const LEVELS: readonly LogLevel[] = ["debug", "info", "warning", "error"];

const LEVEL_LABEL: Record<LogLevel, string> = {
  debug: "DBG",
  info: "INFO",
  warning: "WARN",
  error: "ERR",
};

/** 读窗跟随判定：距底不足该像素视为在底部（#291 系列）。 */
const AT_BOTTOM_THRESHOLD_PX = 40;

const isDirect = (outbound: string) => /^direct$/i.test(outbound.trim());

/** 日志页：结构化表格（表头 + 类型/进程/目标/规则/出口），级别过滤 + 关键字过滤。 */
export default function LogsPage() {
  const t = useT();
  const [lines, setLines] = useState<LogEntry[]>([]);
  const [enabled, setEnabled] = useState<Record<LogLevel, boolean>>({
    debug: false,
    info: true,
    warning: true,
    error: true,
  });
  const [keyword, setKeyword] = useState("");
  const [connected, setConnected] = useState(false);
  const { coreStatus } = useDesktopState();
  const coreRunning = coreStatus?.state === "Running";
  const [loading, setLoading] = useState(true);
  const [clearing, setClearing] = useState(false);
  const historyRef = useRef(new LogHistory());
  const pageActive = useRef(false);
  const statusGeneration = useRef(0);
  const pinned = useRef(true);
  const [following, setFollowing] = useState(true);
  const [exporting, setExporting] = useState(false);
  const exportFlight = useRef(false);
  const [exportPreview, setExportPreview] = useState<{ lines: string[]; text: string } | null>(
    null,
  );
  const { copied: copiedLine, copy } = useClipboardFeedback<LogEntry>("logs-copy");
  const { isAlive } = useAsyncGuard();
  const { schedule: scheduleFlush, cancel: cancelFlush } = useTimeout();
  // Keep the reading target still while new logs continue to arrive in the buffer.
  const [readingLines, setReadingLines] = useState<LogEntry[] | null>(null);
  const readingLinesRef = useLatest(readingLines);
  const reading = useRef(new LogReadingWindow<LogEntry>());
  const latestLines = useRef(lines);
  latestLines.current = lines;
  // 读窗锚点：冻结开始时视口顶部的行元素与其在盒内的偏移。释放时把同一
  // DOM 节点调回原屏幕位置——冻结期间新到的行就不会把可见内容整体顶走
  // （hover 抖动）。贴底进入的（atBottom）释放时直接追新底部，保持原
  // 跟随体验；锚点行已被裁出渲染尾窗时同样退回跟随。
  const readingAnchor = useRef<{ el: Element; offset: number; atBottom: boolean } | null>(null);
  const readingHadWindow = useRef(false);
  const holdReading = (kind: "pointer" | "focus", hold: boolean) => {
    const box = boxRef.current;
    if (hold && box) {
      const boxRect = box.getBoundingClientRect();
      const rows = box.querySelectorAll(".cb-log-row, .cb-log-raw");
      let top: Element | null = null;
      for (const row of rows) {
        const r = row.getBoundingClientRect();
        if (r.bottom <= boxRect.top + 1) continue;
        top = row;
        break;
      }
      readingAnchor.current =
        top !== null
          ? {
              el: top,
              offset: top.getBoundingClientRect().top - boxRect.top,
              atBottom: box.scrollHeight - box.scrollTop - box.clientHeight < 2,
            }
          : null;
    }
    const next = reading.current.hold(kind, hold, latestLines.current);
    // 没有可释放的窗口（其他 hold 仍在或本就无窗）时丢弃锚点；
    // 真正进入冻结时保留，由释放路径消费。
    if (next === null && readingLinesRef.current === null) readingAnchor.current = null;
    setReadingLines(next);
  };
  const boxRef = useRef<HTMLDivElement>(null);
  const subscriptionGeneration = useRef(0);
  // sing-box 同连接多行聚合的中间态（跨批次保留，#57）
  const pendingRef = useRef(new Map<string, SbPending>());

  const appendLines = useCallback((incoming: LogEntry[]) => {
    if (incoming.length === 0) return;
    setLines((prev) => {
      const next = [...prev, ...incoming];
      return next.length > MAX_LINES ? next.slice(next.length - MAX_LINES) : next;
    });
  }, []);

  const flushPendingRef = useRef<() => void>(() => {});
  const flushPending = useCallback(() => {
    if (!isAlive()) return;
    const now = Date.now();
    appendLines(flushExpiredSingBox(pendingRef.current, now));
    const delay = nextSingBoxFlushDelay(pendingRef.current, now);
    if (delay !== null) {
      scheduleFlush(() => flushPendingRef.current(), delay);
    }
  }, [appendLines, isAlive, scheduleFlush]);
  flushPendingRef.current = flushPending;

  const consumeEntries = useCallback(
    (entries: LogEntry[]) => {
      const now = Date.now();
      const out: LogEntry[] = [];
      for (const e of entries) {
        // sing-box（clash_api）日志：同连接多行聚合后再进表（#57）
        if (!consumeSingBox(e.payload, pendingRef.current, out, now)) out.push(e);
      }
      out.push(...flushExpiredSingBox(pendingRef.current, now));
      // 防御：未凑齐 outbound 的连接积压过多时丢弃最旧的中间态
      if (pendingRef.current.size > MAX_SINGBOX_PENDING) {
        const drop = pendingRef.current.size - MAX_SINGBOX_PENDING;
        for (const k of [...pendingRef.current.keys()].slice(0, drop)) {
          pendingRef.current.delete(k);
        }
      }
      appendLines(out);
      const delay = nextSingBoxFlushDelay(pendingRef.current, now);
      if (delay === null) cancelFlush();
      else scheduleFlush(() => flushPendingRef.current(), delay);
    },
    [appendLines, cancelFlush, scheduleFlush],
  );

  useEffect(() => {
    if (coreStatus && coreStatus.state !== "Running") setConnected(false);
  }, [coreStatus]);

  useEffect(() => {
    const generation = ++subscriptionGeneration.current;
    let active = true;
    pageActive.current = true;
    const subscriber = crypto.randomUUID();
    const history = new LogHistory();
    historyRef.current = history;
    setLoading(true);
    const unstatus = ipc.onLogsStatus((status) => {
      if (active && status.generation >= statusGeneration.current) {
        statusGeneration.current = status.generation;
        setConnected(status.connected);
      }
    });
    // Listen first, then join the cache snapshot and in-flight events by sequence.
    const unlisten = ipc.onLogs((entries) => {
      if (active) consumeEntries(history.accept(entries));
    });

    // StrictMode runs setup → cleanup → setup in development. Waiting for the
    // listener avoids losing the first batch; the generation guard prevents a
    // stale setup from subscribing after the page has already been replaced.
    const subscribe = Promise.all([unlisten, unstatus])
      .then(() => {
        if (!active || subscriptionGeneration.current !== generation) return;
        return ipc.subscribeLogs(subscriber).then((snapshot) => {
          if (!active) return;
          pendingRef.current.clear();
          cancelFlush();
          setLines([]);
          consumeEntries(history.hydrate(snapshot));
          if (snapshot.generation >= statusGeneration.current) {
            statusGeneration.current = snapshot.generation;
            setConnected(snapshot.connected);
          }
          setLoading(false);
          void notify.resolve("logs-stream");
        });
      })
      .catch((error) => {
        if (!active) return;
        consumeEntries(history.resume());
        setLoading(false);
        notify.error(error, "logs-stream");
      });

    return () => {
      active = false;
      pageActive.current = false;
      setConnected(false);
      for (const pending of [unlisten, unstatus]) unsubscribe(pending);
      // Delay unsubscription until any in-flight subscribe has settled. A
      // StrictMode remount advances the generation synchronously and keeps the
      // replacement subscription alive.
      void subscribe
        .catch(() => {})
        .finally(() => {
          queueMicrotask(() => {
            if (subscriptionGeneration.current === generation) {
              ipc.unsubscribeLogs(subscriber).catch(() => {});
            }
          });
        });
    };
  }, [consumeEntries, cancelFlush]);

  const clear = async () => {
    if (clearing || loading) return;
    const history = historyRef.current;
    history.pause();
    setClearing(true);
    const result = await notify.run(
      "logs-clear",
      t("logs.clear"),
      () => ipc.clearLogs(),
      undefined,
      { feedback: "error-only", titleKey: "logs.clear" },
    );
    if (!pageActive.current || historyRef.current !== history) return;
    if (result.ok) {
      pendingRef.current.clear();
      cancelFlush();
      setLines([]);
      setReadingLines(reading.current.clear());
      consumeEntries(history.hydrate(result.value));
    } else {
      consumeEntries(history.resume());
    }
    setClearing(false);
  };

  // Follow before paint; a post-paint scroll flashes the previous position on each batch.
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-scroll to bottom when a new lines array arrives (length stays capped at MAX_LINES)
  useLayoutEffect(() => {
    const box = boxRef.current;
    if (!box) return;
    const hadReading = readingHadWindow.current;
    readingHadWindow.current = readingLines !== null;
    if (readingLines === null && hadReading) {
      // 释放读窗：DOM 已换回活数据（绘制前）。中列阅读者把锚点行调回
      // 冻结时所在的屏幕位置，视口内容像素级静止；贴底进入的（atBottom）
      // 或锚点行已被裁掉的直接追新底部，保持原跟随体验。
      const anchor = readingAnchor.current;
      readingAnchor.current = null;
      if (anchor && !anchor.atBottom && anchor.el.isConnected) {
        const boxRect = box.getBoundingClientRect();
        const shift = anchor.el.getBoundingClientRect().top - boxRect.top - anchor.offset;
        if (Math.abs(shift) > 0.5) box.scrollTop += shift;
        return;
      }
    }
    if (pinned.current && readingLines === null) {
      box.scrollTop = box.scrollHeight;
    }
  }, [lines, readingLines]);

  const filtered = useMemo(() => {
    const kw = keyword.trim().toLowerCase();
    return (readingLines ?? lines)
      .filter((l) => enabled[normalizeLogLevel(l.type)])
      .filter((l) => !kw || l.payload.toLowerCase().includes(kw));
  }, [lines, readingLines, enabled, keyword]);

  // #431：解析随 filtered 记忆化——hover/复制态等无关重渲染不再逐行重跑正则
  const shown = useMemo(
    () =>
      filtered.slice(-RENDER_TAIL).map((entry) => ({
        entry,
        parsed: parseLog(entry.payload),
      })),
    [filtered],
  );
  const copyLine = (line: LogEntry) =>
    copy(line, () => ipc.redactLogLines([`[${line.type}] ${line.payload}`]));
  const withLogExport = async (action: () => Promise<void>) => {
    if (exportFlight.current) return;
    exportFlight.current = true;
    setExporting(true);
    try {
      await action();
    } catch (error) {
      if (isAlive()) notify.error(error, "logs-export");
    } finally {
      exportFlight.current = false;
      if (isAlive()) setExporting(false);
    }
  };
  const previewLogs = () =>
    withLogExport(async () => {
      const lines = filtered.map((line) => `[${line.type}] ${line.payload}`);
      const text = await ipc.redactLogLines(lines);
      if (isAlive()) setExportPreview({ lines, text });
    });
  const exportLogs = () =>
    withLogExport(async () => {
      if (exportPreview && (await ipc.exportLogLines(exportPreview.lines))) {
        if (isAlive()) setExportPreview(null);
        void notify.resolve("logs-export");
      }
    });
  const resume = () => {
    pinned.current = true;
    setFollowing(true);
    if (boxRef.current) boxRef.current.scrollTop = boxRef.current.scrollHeight;
  };
  const copyButton = (line: LogEntry) => {
    const isCopied = copiedLine === line;
    return (
      <ButtonBase
        className="cb-log-copy"
        data-copied={isCopied ? "true" : undefined}
        onClick={() => void copyLine(line)}
        aria-label={t(isCopied ? "workflow.copied" : "logs.copyLine")}
        title={t(isCopied ? "workflow.copied" : "logs.copyLine")}
      >
        <Icon name={isCopied ? "check" : "copy"} size={15} />
      </ButtonBase>
    );
  };

  return (
    <div className="cb-logs-page">
      <header className="cb-log-toolbar cb-log-single-toolbar">
        <h1 className="cb-log-title">{t("logs.title")}</h1>
        <Select
          multiple
          size="compact"
          className="cb-log-level-select"
          label={t("logs.levels")}
          selectionLabel={t("logs.selectedLevels", {
            n: LEVELS.filter((level) => enabled[level]).length,
          })}
          value={LEVELS.filter((level) => enabled[level])}
          options={LEVELS.map((level) => ({ value: level, label: t(`logs.level.${level}`) }))}
          onChange={(selected) =>
            setEnabled({
              debug: selected.includes("debug"),
              info: selected.includes("info"),
              warning: selected.includes("warning"),
              error: selected.includes("error"),
            })
          }
        />
        <SearchField
          className="cb-log-search"
          id="cb-log-search"
          label={t("logs.keyword")}
          value={keyword}
          onChange={(e) => setKeyword(e.target.value)}
          placeholder={t("logs.keyword")}
        />
        <div className="cb-data-actions">
          <Button
            title={!following ? t("logs.followPaused") : undefined}
            onClick={() => {
              if (following) {
                pinned.current = false;
                setFollowing(false);
              } else resume();
            }}
          >
            {t(following ? "logs.pauseFollow" : "logs.follow")}
          </Button>
          {!following && (
            <Button
              className="cb-log-bottom"
              iconOnly
              title={t("logs.bottom")}
              aria-label={t("logs.bottom")}
              onClick={resume}
            >
              <Icon name="download" />
            </Button>
          )}
          <Button
            className="cb-log-export cb-log-secondary-action"
            aria-label={t("logs.export")}
            disabled={!filtered.length || exporting}
            loading={exporting}
            title={t("logs.exportHint", { n: filtered.length })}
            onClick={() => void previewLogs()}
          >
            <Icon name="download" />
            <span className="cb-log-action-label">{t("logs.export")}</span>
          </Button>
          <Button
            className="cb-log-clear cb-log-secondary-action"
            aria-label={t("logs.clear")}
            title={t("logs.clear")}
            onClick={clear}
            disabled={lines.length === 0 || loading}
            loading={clearing}
          >
            <Icon name="trash" />
            <span className="cb-log-action-label">{t("logs.clear")}</span>
          </Button>
        </div>
        <span className="sr-only" role="status">
          {!following ? t("logs.followPaused") : ""}
        </span>
      </header>
      <div
        ref={boxRef}
        onPointerEnter={(event) => {
          if (event.pointerType === "mouse") holdReading("pointer", true);
        }}
        onPointerLeave={() => holdReading("pointer", false)}
        onFocusCapture={() => holdReading("focus", true)}
        onBlurCapture={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget)) holdReading("focus", false);
        }}
        onScroll={(e) => {
          const el = e.currentTarget;
          const atBottom =
            el.scrollHeight - el.scrollTop - el.clientHeight < AT_BOTTOM_THRESHOLD_PX;
          if (!atBottom) {
            pinned.current = false;
            setFollowing(false);
          }
        }}
        className="cb-card cb-log-scroll cb-selectable cb-mono"
      >
        {shown.length === 0 ? (
          <EmptyState
            variant="compact"
            description={
              loading
                ? t("logs.loading")
                : lines.length > 0
                  ? t("logs.filteredEmpty")
                  : !coreRunning
                    ? t("logs.stopped")
                    : connected
                      ? t("logs.empty")
                      : t("logs.connecting")
            }
            action={
              !loading && lines.length === 0 && (!coreRunning || !connected) ? (
                <Button
                  onClick={() =>
                    window.dispatchEvent(new CustomEvent("cb:goto", { detail: "diagnostics" }))
                  }
                >
                  {t("nav.diagnostics")}
                </Button>
              ) : undefined
            }
          />
        ) : (
          <table className="cb-log-table" aria-label={t("logs.title")}>
            <colgroup>
              <col className="cb-log-col-type" />
              <col className="cb-log-col-process" />
              <col className="cb-log-col-target" />
              <col className="cb-log-col-rule" />
              <col className="cb-log-col-outbound" />
            </colgroup>
            <thead>
              <tr className="cb-log-head">
                <th scope="col">{t("logs.col.type")}</th>
                <th scope="col">{t("logs.col.process")}</th>
                <th scope="col">{t("logs.col.target")}</th>
                <th scope="col">{t("logs.col.rule")}</th>
                <th scope="col">{t("logs.col.outbound")}</th>
              </tr>
            </thead>
            <tbody>
              {shown.map(({ entry: l, parsed }) => {
                const level = normalizeLogLevel(l.type);
                const rowKey = reading.current.key(l);
                if (!parsed) {
                  return (
                    <tr key={rowKey} className="cb-log-raw" data-level={level}>
                      <td className="cb-log-raw-badge-cell">
                        <span className="cb-log-raw-badge">
                          <span className="cb-log-tag" data-kind={level} title={l.type}>
                            {LEVEL_LABEL[level]}
                          </span>
                        </span>
                      </td>
                      <td colSpan={4} className="cb-log-raw-cell">
                        <span className="cb-log-raw-msg">{l.payload}</span>
                        {copyButton(l)}
                      </td>
                    </tr>
                  );
                }
                const rule = splitRule(parsed.rule);
                const direct = isDirect(parsed.outbound);
                const rowLevel: LogLevel =
                  level === "error" ? "error" : parsed.error ? "warning" : level;
                const tagKind =
                  rowLevel === "error"
                    ? "error"
                    : rowLevel === "warning"
                      ? "warning"
                      : parsed.network === "UDP"
                        ? "udp"
                        : "tcp";
                return (
                  <Fragment key={rowKey}>
                    <tr
                      className={`cb-log-row${parsed.error ? " has-detail" : ""}`}
                      data-level={rowLevel}
                    >
                      <td>
                        <span className="cb-log-tag" data-kind={tagKind}>
                          {parsed.network}
                        </span>
                      </td>
                      <td>
                        <span className="cb-log-process">
                          <span className="truncate">{parsed.process || "—"}</span>
                          <span className="cb-log-source">{parsed.source || "—"}</span>
                        </span>
                      </td>
                      <td className="cb-log-target truncate">{parsed.target}</td>
                      <td className="cb-log-rule truncate">
                        {rule.type || "—"}
                        {rule.detail && (
                          <span className="cb-log-rule-detail"> · {rule.detail}</span>
                        )}
                      </td>
                      <td className="cb-log-outbound-cell">
                        <span className="cb-log-outbound" data-direct={direct ? "true" : undefined}>
                          <NodeName name={parsed.outbound} />
                        </span>
                        {copyButton(l)}
                      </td>
                    </tr>
                    {parsed.error && (
                      <tr className="cb-log-detail-row" data-level={rowLevel}>
                        <td aria-hidden="true" />
                        <td colSpan={4}>
                          <div className="cb-log-detail">
                            <span
                              className="cb-log-detail-badge"
                              data-level={rowLevel === "error" ? "error" : "warning"}
                            >
                              {rowLevel === "error" ? "ERR" : "WARN"}
                            </span>
                            <span className="cb-log-detail-text">{parsed.error}</span>
                          </div>
                        </td>
                      </tr>
                    )}
                  </Fragment>
                );
              })}
            </tbody>
          </table>
        )}
      </div>
      {exportPreview && (
        <Modal
          open
          footer={
            <div className="actions">
              <Button variant="primary" loading={exporting} onClick={() => void exportLogs()}>
                {t("logs.export")}
              </Button>
            </div>
          }
          closeDisabled={exporting}
          title={t("logs.export")}
          onCancel={() => setExportPreview(null)}
        >
          <p>{t("logs.shareScope")}</p>
          <pre className="cb-share-preview cb-selectable cb-mono">{exportPreview.text}</pre>
        </Modal>
      )}
    </div>
  );
}
