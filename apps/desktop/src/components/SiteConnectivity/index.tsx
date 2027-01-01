import { Button, ButtonBase } from "@/components/Button";
import "./SiteConnectivity.css";
import { useCallback, useEffect, useRef, useState } from "react";
import { useAsyncGuard } from "@/hooks/useAsyncGuard";
import { ipc, type SiteResult } from "@/services/ipc";
import { translate, useT } from "@/i18n/i18n";
import { notify } from "@/notifications/service";
import { useDesktopState } from "@/state/DesktopStateProvider";
import { ProgressRing } from "@/components/ProgressRing";

const SITES = [
  { id: "youtube", name: "YouTube", host: "youtube.com" },
  { id: "x", name: "X / Twitter", host: "x.com" },
  { id: "google", name: "Google", host: "google.com" },
  { id: "github", name: "GitHub", host: "github.com" },
];

export default function SiteConnectivity({ contextKey }: { contextKey: string }) {
  const t = useT();
  const { coreStatus, refreshCoreStatus, subscribeCoreStatus } = useDesktopState();
  const [running, setRunning] = useState(coreStatus?.state === "Running");
  const [busy, setBusy] = useState<Set<string>>(new Set());
  const [results, setResults] = useState<
    Record<
      string,
      SiteResult & { testedAt: number; outbound: string; stamp: number; pathChanged?: boolean }
    >
  >({});
  const inFlight = useRef(false);
  const { isAlive } = useAsyncGuard();
  const generation = useRef(0);
  const coreState = useRef<string | null>(null);
  const prevContext = useRef(contextKey);
  const invalidate = useCallback(() => {
    generation.current++;
    inFlight.current = false;
    setBusy(new Set());
    // Keep previous observations with their context; never present them as a fresh test.
  }, []);
  useEffect(() => {
    if (prevContext.current !== contextKey) {
      prevContext.current = contextKey;
      invalidate();
    }
  }, [contextKey, invalidate]);
  const coreStatusRef = useRef(coreStatus);
  coreStatusRef.current = coreStatus;
  useEffect(() => {
    if (!coreStatus) return;
    if (coreState.current !== coreStatus.state) {
      coreState.current = coreStatus.state;
      invalidate();
    }
    setRunning(coreStatus.state === "Running");
    void notify.resolve("sites-core-state");
  }, [coreStatus, invalidate]);
  useEffect(() => {
    let receivedEvent = false;
    let alive = true;
    const receive = (status: { state: string }) => {
      if (!alive) return;
      if (coreState.current !== status.state) {
        coreState.current = status.state;
        invalidate();
      }
      setRunning(status.state === "Running");
    };
    const offCore = subscribeCoreStatus((status) => {
      receivedEvent = true;
      receive(status);
    });
    if (!coreStatusRef.current) {
      void refreshCoreStatus({ joinInFlight: true, throwOnError: true })
        .then((status) => {
          if (!alive || !status) return;
          if (!receivedEvent) receive(status);
          void notify.resolve("sites-core-state");
        })
        .catch((error) => {
          if (alive) notify.error(error, "sites-core-state");
        });
    }
    return () => {
      alive = false;
      // 卸载后到达的测试结果不再属于任何上下文：递增代数，让它们被丢弃。
      generation.current++;
      offCore();
    };
  }, [invalidate, refreshCoreStatus, subscribeCoreStatus]);

  const test = async (ids: string[]) => {
    if (inFlight.current || !running) return;
    inFlight.current = true;
    setBusy(new Set(ids));
    setResults((current) =>
      Object.fromEntries(Object.entries(current).filter(([id]) => !ids.includes(id))),
    );
    const currentGeneration = generation.current;
    const failures: unknown[] = [];
    try {
      const outbound = await ipc.currentOutbound().catch(() => null);
      if (!isAlive() || generation.current !== currentGeneration) return;
      const outboundLabel = outbound?.chain.join(" → ") || outbound?.node || "—";
      await Promise.all(
        ids.map(async (id) => {
          let result: SiteResult;
          try {
            result = await ipc.testSite(id);
          } catch (error) {
            failures.push(error);
            result = {
              id,
              status: "error",
              http_status: null,
              latency_ms: null,
              error: "network",
            };
          }
          if (isAlive() && generation.current === currentGeneration) {
            setResults((current) => ({
              ...current,
              [id]: {
                ...result,
                testedAt: Date.now(),
                outbound: outboundLabel,
                stamp: currentGeneration,
              },
            }));
            setBusy((current) => {
              const next = new Set(current);
              next.delete(id);
              return next;
            });
          }
          return result;
        }),
      );
      if (!isAlive() || generation.current !== currentGeneration) return;
      const after = await ipc.currentOutbound().catch(() => null);
      if (!isAlive() || generation.current !== currentGeneration) return;
      if (outbound && after && JSON.stringify(outbound.chain) !== JSON.stringify(after.chain))
        setResults((current) =>
          Object.fromEntries(
            Object.entries(current).map(([id, row]) => [
              id,
              ids.includes(id) ? { ...row, pathChanged: true } : row,
            ]),
          ),
        );
      // 结果原位刷新即反馈（#140）；仅命令级失败按约定保留 error
      if (failures.length) {
        notify.error(failures.map(String).join("; "), "site-connectivity-test", "sites.done");
      } else {
        void notify.resolve("site-connectivity-test");
      }
    } finally {
      if (generation.current === currentGeneration) {
        inFlight.current = false;
        if (isAlive()) setBusy(new Set());
      }
    }
  };

  return (
    <section className="cb-site-section" aria-label={t("sites.title")}>
      <div className="cb-site-head">
        <div>
          <h2 className="cb-site-title">{t("sites.title")}</h2>
          <p className="cb-site-hint">{t("sites.hint")}</p>
        </div>
        <div className="cb-site-actions">
          <Button
            loading={busy.size > 0}
            disabled={!running || busy.size > 0}
            onClick={() => void test(SITES.map((site) => site.id))}
          >
            {busy.size ? t("sites.testing") : t("sites.testAll")}
          </Button>
        </div>
      </div>
      <div id="cb-site-results">
        {Object.values(results).some((r) => r.stamp !== generation.current || r.pathChanged) && (
          <p className="cb-control-note" role="status">
            {t("workflow.contextChanged")}
          </p>
        )}
        <div className="cb-site-grid">
          {SITES.map((site) => {
            const result = results[site.id];
            const pending = busy.has(site.id);
            const text = pending
              ? t("sites.testing")
              : !result
                ? t("sites.untested")
                : result.status === "ok"
                  ? t("sites.available")
                  : result.status === "restricted" || result.status === "http_error"
                    ? `HTTP ${result.http_status}`
                    : (translate(`sites.error.${result.error ?? "network"}`) ??
                      t("sites.error.network"));
            const color = pending
              ? "var(--cb-accent)"
              : result?.status === "ok"
                ? "var(--cb-ok)"
                : result?.status === "restricted" || result?.status === "http_error"
                  ? "var(--cb-warn)"
                  : result
                    ? "var(--cb-bad)"
                    : "var(--cb-faint)";
            return (
              <ButtonBase
                key={site.id}
                className="cb-site-card"
                disabled={!running || busy.size > 0}
                aria-label={`${t("sites.test")} ${site.name}`}
                onClick={() => void test([site.id])}
                title={
                  result?.status === "restricted"
                    ? t("workflow.httpRestricted")
                    : result?.status === "http_error"
                      ? t("workflow.httpError")
                      : undefined
                }
              >
                <span className="cb-legacy-text-xs font-[var(--cb-weight-medium)]">
                  {site.name}
                </span>
                <span
                  className="text-[var(--cb-type-compat-10)]"
                  style={{ color: "var(--cb-faint)" }}
                >
                  {site.host}
                </span>
                {!pending && result && (
                  <span className="cb-site-context">
                    <span>
                      {t("workflow.measuredAt", {
                        time: new Date(result.testedAt).toLocaleTimeString(),
                      })}
                    </span>
                    <span title={result.outbound}>
                      {t("workflow.outbound")}: {result.outbound}
                    </span>
                  </span>
                )}
                <span className="cb-site-status" style={{ color }}>
                  {pending ? (
                    <ProgressRing value={null} label={t("sites.testing")} size={12} />
                  ) : (
                    <span className="cb-site-dot" style={{ backgroundColor: color }} />
                  )}
                  <span
                    title={
                      result?.status === "restricted"
                        ? t("workflow.httpRestricted")
                        : result?.status === "http_error"
                          ? t("workflow.httpError")
                          : undefined
                    }
                  >
                    {text}
                  </span>
                  <span className="cb-site-latency tabular-nums">
                    {!pending && result?.latency_ms !== null && result?.latency_ms !== undefined
                      ? `${result.latency_ms} ms`
                      : ""}
                  </span>
                </span>
              </ButtonBase>
            );
          })}
        </div>
        {Object.values(results).some((r) => r.status === "restricted") && (
          <p className="cb-control-note">{t("workflow.httpRestricted")}</p>
        )}
        <p className="cb-site-scope">{running ? t("sites.scope") : t("sites.stopped")}</p>
      </div>
    </section>
  );
}
