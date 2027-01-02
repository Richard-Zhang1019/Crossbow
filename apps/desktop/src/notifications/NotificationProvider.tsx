import { ButtonBase, Button } from "@/components/Button";
import { EmptyState } from "@/components/EmptyState";
import PopoverPanel from "@/components/PopoverPanel";
import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { reportDiagError } from "@/lib/diagLog";
import { asLang, currentLang, initLang, setLang, translate, useT } from "@/i18n/i18n";
import { subscriptionCleanup } from "@/lib/unlisten";
import { ProgressRing } from "@/components/ProgressRing";
import { Icon } from "@/components/Icon";
import { ipc } from "@/services/ipc";
import {
  notificationHint,
  notificationText as text,
  notify,
  type Notification,
  type NotificationSnapshot,
} from "./service";
import { noticeDescription, noticeTitle } from "./presentation";
import "./notifications.css";

export const isNotificationWindow = new URLSearchParams(location.search).has("notifications");
const initial: NotificationSnapshot = {
  revision: -1,
  active: [],
  history: [],
  navigateTo: null,
};
const Context = createContext({
  ...initial,
  historyOpen: false,
  setHistoryOpen: (_open: boolean) => {},
});

export function NotificationProvider({ children }: { children?: ReactNode }) {
  const [snapshot, setSnapshot] = useState(initial);
  const [historyOpen, setHistoryOpen] = useState(false);
  useEffect(() => {
    let disposed = false;
    let off: (() => void) | undefined;
    const receive = (next: NotificationSnapshot) => {
      if (disposed) return;
      setSnapshot((previous) => (next.revision > previous.revision ? next : previous));
    };
    // Listen before requesting the snapshot to avoid dropping a background
    // result while the main webview is being recreated.
    void ipc
      .onNotifications((next) => receive(next))
      .then(async (unlisten) => {
        if (disposed) {
          unlisten();
          return;
        }
        off = unlisten;
        receive(await ipc.notificationSnapshot());
      })
      .catch((error) => reportDiagError("notification-init", error));
    return () => {
      disposed = true;
      off?.();
    };
  }, []);
  return (
    <Context.Provider value={{ ...snapshot, historyOpen, setHistoryOpen }}>
      {children}
      <div className="cb-notification-host">
        {/* Keep the notification host outside @base-ui modal aria-hidden isolation
            before any toast mounts, without wrapping cards in a nested live region. */}
        <span className="sr-only" aria-live="polite" aria-atomic="false" />
        <NotificationViewport />
      </div>
    </Context.Provider>
  );
}

function NotificationViewport() {
  const snapshot = useContext(Context);
  const stack = useRef<HTMLDivElement>(null);
  const [leaving, setLeaving] = useState<Notification[]>([]);
  const previous = useRef<Notification[]>([]);
  const leaveTimers = useRef(new Map<string, number>());
  useT(); // Refresh the labels when the application's language changes.
  useEffect(() => {
    if (snapshot.historyOpen) {
      // Only dismiss presentation; opening history never cancels a task or
      // resolves a problem. No backend "center open" flag can outlive the view.
      snapshot.active.forEach(
        (notice) =>
          void ipc
            .notificationDismiss(notice.id)
            .catch((error) => reportDiagError("notification-dismiss", error)),
      );
      previous.current = [];
      setLeaving([]);
      return;
    }
    const removed = previous.current.filter((n) => !snapshot.active.some((a) => a.id === n.id));
    previous.current = snapshot.active;
    for (const notice of snapshot.active) {
      window.clearTimeout(leaveTimers.current.get(notice.id));
      leaveTimers.current.delete(notice.id);
    }
    setLeaving((prev) => [
      ...prev.filter(
        (n) => !snapshot.active.some((a) => a.id === n.id) && !removed.some((r) => r.id === n.id),
      ),
      ...removed,
    ]);
    for (const notice of removed) {
      window.clearTimeout(leaveTimers.current.get(notice.id));
      leaveTimers.current.set(
        notice.id,
        window.setTimeout(() => {
          setLeaving((prev) => prev.filter((n) => n.id !== notice.id));
          leaveTimers.current.delete(notice.id);
        }, 180),
      );
    }
  }, [snapshot.active, snapshot.historyOpen]);
  useEffect(
    () => () => {
      leaveTimers.current.forEach(window.clearTimeout);
    },
    [],
  );
  const hasVisible = !snapshot.historyOpen && (snapshot.active.length > 0 || leaving.length > 0);
  useEffect(() => {
    if (!isNotificationWindow || !hasVisible || !stack.current) return;
    const observer = new ResizeObserver(() => {
      void ipc
        .notificationResize(stack.current!.scrollHeight + 32)
        .catch((error) => reportDiagError("notification-resize", error));
    });
    observer.observe(stack.current);
    return () => observer.disconnect();
  }, [hasVisible]);
  if (snapshot.historyOpen || (!snapshot.active.length && !leaving.length)) return null;
  return (
    <section
      className={`cb-notification-viewport ${isNotificationWindow ? "standalone" : ""}`}
      ref={stack}
      aria-label={text("history")}
    >
      {[...snapshot.active, ...leaving].map((notice) => {
        const isLeaving = leaving.some((l) => l.id === notice.id);
        return (
          <NotificationCard key={notice.id} notice={notice} inert={isLeaving} leaving={isLeaving} />
        );
      })}
    </section>
  );
}

function StatusIcon({ kind }: { kind: Notification["kind"] }) {
  return (
    <svg
      viewBox="0 0 24 24"
      className="cb-notification-icon"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <circle cx="12" cy="12" r="9" />
      {kind === "success" ? (
        <path d="m8 12 3 3 5-6" />
      ) : kind === "error" ? (
        <path d="m9 9 6 6m0-6-6 6" />
      ) : (
        <path d="M12 8v5m0 3h.01" />
      )}
    </svg>
  );
}
function NotificationCard({
  notice,
  inert = false,
  leaving = false,
}: {
  notice: Notification;
  inert?: boolean;
  leaving?: boolean;
}) {
  const [expanded, setExpanded] = useState(false);
  const [copyState, setCopyState] = useState("");
  const hover = useRef(false);
  const focused = useRef(false);
  const pause = () => {
    if (!inert)
      void ipc
        .notificationPause(notice.id, hover.current || focused.current || expanded)
        .catch((error) => reportDiagError("notification-pause", error));
  };
  useEffect(() => {
    if (!inert)
      void ipc
        .notificationPause(notice.id, hover.current || focused.current || expanded)
        .catch((error) => reportDiagError("notification-pause", error));
  }, [expanded, inert, notice.id]);
  useEffect(
    () => () => {
      if (!inert)
        void ipc
          .notificationPause(notice.id, false)
          .catch((error) => reportDiagError("notification-pause", error));
    },
    [notice.id, inert],
  );
  // 标题与正文的推导统一在 presentation.ts，浮层卡片与历史行共用一套规则。
  const title = noticeTitle(notice, text, translate);
  const description = noticeDescription(notice, text, translate, notificationHint);
  const detailsId = `notice-details-${notice.id}`;
  const progressing = notice.kind === "progress";
  const percent =
    notice.progress !== null && Number.isFinite(notice.progress)
      ? Math.round(Math.min(100, Math.max(0, notice.progress)))
      : null;
  const progressDescription =
    description ||
    (notice.code === "update.download"
      ? text("update.connecting")
      : notice.code === "update.verifying"
        ? text("update.verifying.hint")
        : "");
  return (
    <article
      className={`cb-notification ${notice.kind} ${leaving ? "cb-notification-leaving" : ""}`}
      aria-hidden={inert || undefined}
      onMouseEnter={() => {
        hover.current = true;
        pause();
      }}
      onMouseLeave={() => {
        hover.current = false;
        pause();
      }}
      onFocus={() => {
        focused.current = true;
        pause();
      }}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) {
          focused.current = false;
          pause();
        }
      }}
    >
      {progressing ? (
        <ProgressRing value={notice.progress} label={title} />
      ) : (
        <StatusIcon kind={notice.kind} />
      )}
      <div className="cb-notification-body">
        <div
          role={inert ? undefined : notice.kind === "error" ? "alert" : "status"}
          aria-live={inert ? undefined : notice.kind === "error" ? "assertive" : "polite"}
          aria-atomic="true"
        >
          <div className="cb-notification-heading">
            <div className="cb-notification-title">
              {title}
              {notice.count > 1 && <span className="cb-notification-count">×{notice.count}</span>}
            </div>
          </div>
          {!progressing && description && <p className="cb-selectable">{description}</p>}
        </div>
        {progressing && progressDescription && (
          <p className="cb-selectable cb-notification-transfer">{progressDescription}</p>
        )}
        <div className="cb-notification-actions">
          {notice.details && (
            <ButtonBase
              aria-expanded={expanded}
              aria-controls={detailsId}
              onClick={() => setExpanded(!expanded)}
              tabIndex={inert ? -1 : undefined}
            >
              {text("details")}
            </ButtonBase>
          )}
          {notice.actions.map((action) => (
            <ButtonBase
              key={action}
              tabIndex={inert ? -1 : undefined}
              onClick={() =>
                void ipc
                  .notificationAction(action, notice.id)
                  .catch((error) => reportDiagError("notification-action", error))
              }
            >
              {text(action)}
            </ButtonBase>
          ))}
        </div>
        {expanded && (
          <div id={detailsId} className="cb-notification-details">
            <pre className="cb-selectable">{notice.details}</pre>
            <ButtonBase
              onClick={async () => {
                try {
                  await navigator.clipboard.writeText(notice.details);
                  setCopyState(text("copied"));
                } catch {
                  setCopyState(text("copyFailed"));
                }
              }}
            >
              {text("copy")}
            </ButtonBase>
            <span role="status">{copyState}</span>
          </div>
        )}
      </div>
      {progressing && percent !== null && (
        <span className="cb-notification-percent" aria-hidden="true">
          {percent}
          <span>%</span>
        </span>
      )}
      <ButtonBase
        className="cb-notification-close"
        aria-label={text("close")}
        tabIndex={inert ? -1 : undefined}
        onClick={() =>
          void ipc
            .notificationDismiss(notice.id)
            .catch((error) => reportDiagError("notification-dismiss", error))
        }
      >
        ×
      </ButtonBase>
    </article>
  );
}

export function isPending(notice: Notification) {
  return (notice.kind === "error" || notice.kind === "warning") && !notice.resolvedAt;
}
function HistoryRow({ notice, onAction }: { notice: Notification; onAction: () => void }) {
  const [expanded, setExpanded] = useState(false);
  const [copied, setCopied] = useState("");
  const resolved = !!notice.resolvedAt;
  const kind = resolved ? "success" : notice.kind;
  const title = noticeTitle(notice, text, translate);
  const recoveredTitle =
    resolved && !/recovered|resolved/.test(notice.code) ? `${title} · ${text("resolved")}` : title;
  const description = resolved
    ? text("resolvedHint")
    : noticeDescription(notice, text, translate, notificationHint);
  const read = () =>
    void ipc
      .notificationMarkRead(notice.id)
      .catch((error) => reportDiagError("notification-mark-read", error));
  const act = (action: string) => {
    read();
    onAction();
    void ipc
      .notificationAction(action, notice.id)
      .catch((error) => reportDiagError("notification-action", error));
  };
  const actions = resolved ? [] : notice.actions;
  const detailsId = `history-details-${notice.id}`;
  return (
    <article
      className={`cb-history-row ${kind} ${!notice.readAt && kind !== "progress" ? "unread" : ""}`}
    >
      <div className="cb-history-status">
        {kind === "progress" ? (
          <ProgressRing value={notice.progress} label={title} size={18} />
        ) : (
          <StatusIcon kind={kind} />
        )}
      </div>
      <div className="cb-history-content">
        <div className="cb-history-heading">
          <h3>
            {recoveredTitle}
            {notice.count > 1 && <span className="cb-history-count">×{notice.count}</span>}
          </h3>
          <time dateTime={new Date(notice.updatedAt || notice.createdAt).toISOString()}>
            {new Date(notice.updatedAt || notice.createdAt).toLocaleTimeString(
              currentLang() === "en" ? "en-GB" : "zh-CN",
              { hour: "2-digit", minute: "2-digit" },
            )}
          </time>
        </div>
        {description && <p>{description}</p>}
        {kind === "progress" && notice.progress !== null && (
          <p className="cb-history-progress">{Math.round(notice.progress)}%</p>
        )}
        {(actions.length > 0 || notice.details) && (
          <div className="cb-history-actions">
            {actions[0] && (
              <ButtonBase onClick={() => act(actions[0])}>
                {text(actions[0])}
                <span aria-hidden="true"> →</span>
              </ButtonBase>
            )}
            {(notice.details || actions.length > 1) && (
              <ButtonBase
                aria-expanded={expanded}
                aria-controls={detailsId}
                onClick={() => {
                  read();
                  setExpanded(!expanded);
                }}
              >
                {text("details")}
                <span aria-hidden="true"> {expanded ? "−" : "+"}</span>
              </ButtonBase>
            )}
          </div>
        )}
        {expanded && (
          <div className="cb-history-details" id={detailsId}>
            {notice.details && (
              <>
                <pre className="cb-selectable">{notice.details}</pre>
                <ButtonBase
                  onClick={async () => {
                    try {
                      await navigator.clipboard.writeText(notice.details);
                      setCopied(text("copied"));
                    } catch {
                      setCopied(text("copyFailed"));
                    }
                  }}
                >
                  {text("copy")}
                </ButtonBase>
                <span role="status">{copied}</span>
              </>
            )}
            {actions.slice(1).map((action) => (
              <ButtonBase key={action} onClick={() => act(action)}>
                {text(action)}
              </ButtonBase>
            ))}
          </div>
        )}
      </div>
    </article>
  );
}
export function NotificationHistory() {
  const { history, historyOpen: open, setHistoryOpen: setOpen } = useContext(Context);
  const [filter, setFilter] = useState<"all" | "pending">("all");
  const [cleared, setCleared] = useState(0);
  const [clearing, setClearing] = useState(false);
  const undoTimer = useRef<number | undefined>(undefined);
  useT();
  useEffect(() => () => window.clearTimeout(undoTimer.current), []);
  const pending = history.filter(isPending).length;
  const unread = history.filter((n) => !n.readAt && n.kind !== "progress").length;
  const completed = history.filter((n) => !isPending(n) && n.kind !== "progress").length;
  const rows = [...history]
    .filter((n) => filter === "all" || isPending(n))
    .sort(
      (a, b) =>
        Number(isPending(b)) - Number(isPending(a)) ||
        (b.updatedAt || b.createdAt) - (a.updatedAt || a.createdAt),
    );
  const triggerAriaLabel = `${text("history")}${unread ? ` · ${unread} ${text("unread")}` : ""}`;
  return (
    <div className="cb-notification-history">
      <PopoverPanel
        open={open}
        onOpenChange={setOpen}
        label={text("history")}
        triggerAriaLabel={triggerAriaLabel}
        panelId="notification-history-panel"
        className="cb-notification-history-panel"
        trigger={
          <Button
            context="toolbar"
            iconOnly
            className="cb-notification-trigger"
            aria-label={triggerAriaLabel}
            title={text("history")}
          >
            <Icon name="bell" size={18} />
            {unread > 0 && <span className="cb-notification-unread-dot" aria-hidden="true" />}
          </Button>
        }
      >
        {(close) => (
          <>
            <header className="cb-history-header">
              <div>
                <h2>{text("history")}</h2>
                <p>
                  {pending ? `${pending} ${text("pending")}` : text("noPending")}
                  {unread > 0 && ` · ${unread} ${text("unread")}`}
                </p>
              </div>
              <ButtonBase className="cb-history-close" aria-label={text("close")} onClick={close}>
                ×
              </ButtonBase>
            </header>
            <div className="cb-history-toolbar">
              <fieldset className="cb-history-filters" aria-label={text("history")}>
                <ButtonBase aria-pressed={filter === "all"} onClick={() => setFilter("all")}>
                  {text("all")}
                </ButtonBase>
                <ButtonBase
                  aria-pressed={filter === "pending"}
                  onClick={() => setFilter("pending")}
                >
                  {text("pending")}
                  {pending > 0 && <span>{pending}</span>}
                </ButtonBase>
              </fieldset>
              <ButtonBase
                disabled={!unread}
                onClick={() =>
                  void ipc
                    .notificationMarkRead(null)
                    .catch((error) => reportDiagError("notification-mark-read", error))
                }
              >
                {text("markRead")}
              </ButtonBase>
            </div>
            <div className="cb-history-list">
              {!rows.length ? (
                <EmptyState
                  variant="compact"
                  headingLevel={3}
                  icon="bell"
                  iconSize={26}
                  className="cb-history-empty"
                  title={text(filter === "pending" ? "noPending" : "empty")}
                  description={text("emptyHint")}
                />
              ) : (
                rows.map((notice) => (
                  <HistoryRow key={notice.id} notice={notice} onAction={close} />
                ))
              )}
            </div>
            <footer className="cb-history-footer">
              {cleared ? (
                <>
                  <span role="status">{text("cleared", { n: cleared })}</span>
                  <ButtonBase
                    disabled={clearing}
                    onClick={async () => {
                      setClearing(true);
                      try {
                        await ipc.notificationRestoreCompleted();
                        setCleared(0);
                        window.clearTimeout(undoTimer.current);
                      } catch (error) {
                        // 用户动作失败必须可见（#562-3）
                        notify.error(error, "notification-history");
                      } finally {
                        setClearing(false);
                      }
                    }}
                  >
                    {text("undo")}
                  </ButtonBase>
                </>
              ) : (
                <>
                  <span>{text("session")}</span>
                  <ButtonBase
                    disabled={clearing || !completed || filter === "pending"}
                    onClick={async () => {
                      setClearing(true);
                      try {
                        const count = await ipc.notificationClearCompleted();
                        setCleared(count);
                        window.clearTimeout(undoTimer.current);
                        undoTimer.current = window.setTimeout(() => setCleared(0), 10000);
                      } catch (error) {
                        // 用户动作失败必须可见（#562-4）
                        notify.error(error, "notification-history");
                      } finally {
                        setClearing(false);
                      }
                    }}
                  >
                    {text("clear")}
                  </ButtonBase>
                </>
              )}
            </footer>
          </>
        )}
      </PopoverPanel>
    </div>
  );
}

export function NotificationWindow() {
  useEffect(() => {
    initLang({ skipRead: true });
    const apply = (theme: string) =>
      document.documentElement.classList.toggle(
        "dark",
        theme === "dark" ||
          (theme === "system" && matchMedia("(prefers-color-scheme: dark)").matches),
      );
    let alive = true;
    // 独立通知窗：主题读取失败保持系统默认即可，但写入诊断日志（#562-5 / #987）
    void ipc
      .getUiSettings()
      .then((settings) => {
        if (!alive) return;
        setLang(asLang(settings.lang));
        apply(settings.theme);
      })
      .catch((error) => {
        if (alive) reportDiagError("notification-window-theme", error);
      });
    const cleanup = subscriptionCleanup(ipc.onTheme(apply));
    const media = matchMedia("(prefers-color-scheme: dark)");
    const changed = () =>
      void ipc
        .getUiSettings()
        .then((settings) => apply(settings.theme))
        .catch((error) => {
          if (alive) reportDiagError("notification-window-theme", error);
        });
    media.addEventListener("change", changed);
    return () => {
      alive = false;
      cleanup();
      media.removeEventListener("change", changed);
    };
  }, []);
  return <NotificationProvider />;
}

export function useNotificationNavigation(navigate: (page: string) => void) {
  const { navigateTo } = useContext(Context);
  const navigateRef = useRef(navigate);
  navigateRef.current = navigate;
  useEffect(() => {
    if (!navigateTo) return;
    navigateRef.current(navigateTo);
    void ipc
      .notificationAckNavigation()
      .catch((error) => reportDiagError("notification-ack-navigation", error));
  }, [navigateTo]);
}

// History includes running tasks whose cards are queued or dismissed.
export function useOperationNotice(operationId: string) {
  return useContext(Context).history.find((notice) => notice.operationId === operationId);
}
