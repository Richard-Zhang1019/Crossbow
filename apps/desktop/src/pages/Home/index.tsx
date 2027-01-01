import type { MutableRefObject } from "react";
import { Button } from "@/components/Button";
import { CoexistMonitor } from "@/components/CoexistMonitor";
import {
  FirstConnectionNotices,
  FirstConnectionVerifyAction,
  useFirstConnectionGuide,
} from "@/components/FirstConnectionGuide";
import { HomeRateCard } from "@/components/HomeRateCard";
import { Icon } from "@/components/Icon";
import { TerminalProxyCopy } from "@/components/TerminalProxyCopy";
import type { NavigationTarget } from "@/lib/workflow";
import type { PlatformCapabilities } from "@/services/ipc";
import { ConnectionPath } from "./ConnectionPath";
import { TakeoverPanel } from "./TakeoverPanel";
import { Sparkline } from "./TrafficSparkline";
import { useHomeState } from "./useHomeState";

/** 概览：连接状态、路径与趋势，配合独立的接管控制区。 */
export default function HomePage({
  capabilities,
  connectionRevision,
  listeners,
  setupRequest,
}: {
  capabilities: PlatformCapabilities | null;
  connectionRevision: MutableRefObject<number>;
  listeners: Promise<void> | null;
  setupRequest: NavigationTarget | null;
}) {
  const s = useHomeState(capabilities);
  const guide = useFirstConnectionGuide({
    capabilities,
    connectionRevision,
    listeners,
    setupRequest,
    activeId: s.activeId,
    engine: s.engine,
    coreState: s.core.state,
    routingEnabled: s.status.routingEnabled,
    canControl: s.canControl,
    needsProfile: s.needsProfile,
    engineReadFailed: s.readErrors.has("engine"),
    busy: s.busy,
    setBusy: s.setBusy,
    refresh: s.refresh,
    isAlive: s.isAlive,
  });
  const go = (page: string) => window.dispatchEvent(new CustomEvent("cb:goto", { detail: page }));

  return (
    <div className="cb-home-page">
      <CoexistMonitor />
      <div className="cb-home-layout">
        <section className="cb-home-main">
          <div className="cb-home-lead">
            <div className="cb-home-lead-row">
              <h1>{s.status.statusTitle}</h1>
              <FirstConnectionVerifyAction guide={guide} />
            </div>
            {/* 导入步骤有自己的说明；下载 / 启动步骤的下一步是连接路径里内核卡上的按钮。 */}
            {(s.readErrors.size > 0 ||
              (guide.setupStep !== "import" &&
                guide.setupStep !== "download" &&
                guide.setupStep !== "start" &&
                (!s.canControl ||
                  !s.active ||
                  !s.status.running ||
                  !s.status.routingEnabled ||
                  s.status.explicitOnly))) && (
              <p role={s.readErrors.size ? "status" : undefined}>{s.status.statusHint}</p>
            )}
            {s.readErrors.size > 0 && (
              <Button size="small" onClick={() => void s.refresh(true)}>
                {s.t("home.retryState")}
              </Button>
            )}
            <FirstConnectionNotices guide={guide} />
          </div>
          <ConnectionPath
            core={s.core}
            mode={s.mode}
            outbound={s.outbound}
            status={s.status}
            lastTrafficAt={s.lastTrafficAt}
            guide={guide}
            busy={s.busy}
            hasActive={!!s.active}
            onToggleProxy={() => void s.toggleProxy()}
          />
          <div className="cb-home-bottom">
            <div className="cb-home-actions">
              <Button
                variant={guide.setupStep === "import" ? "secondary" : "primary"}
                onClick={() => go("proxies")}
              >
                <Icon name="bolt" />
                {s.t("studio.chooseNode")}
              </Button>
              <Button onClick={() => go("connections")}>
                <Icon name="cube" />
                {s.t("studio.viewConnections")}
              </Button>
              <TerminalProxyCopy mixedPort={s.engine?.mixed_port} />
            </div>
            <section className="cb-chart-only" aria-label={s.t("studio.trend")}>
              <div className="cb-chart-head">
                <div>
                  <h3>{s.t("studio.trend")}</h3>
                  <span>{s.t("studio.lastMinute")} · KB/s</span>
                </div>
                <div className="cb-chart-legend">
                  <span>
                    <i className="down" />
                    {s.t("studio.download")}
                  </span>
                  <span>
                    <i className="up" />
                    {s.t("studio.upload")}
                  </span>
                </div>
              </div>
              <Sparkline rates={s.rates} />
              <div className="cb-chart-foot">
                <span>{s.t("studio.secondsAgo", { seconds: 120 })}</span>
                <span>{s.t("studio.secondsAgo", { seconds: 60 })}</span>
                <span>{s.t("studio.now")}</span>
              </div>
            </section>
          </div>
        </section>
        <div className="cb-home-side-slot">
          <aside className="cb-home-side">
            <TakeoverPanel
              capabilities={capabilities}
              core={s.core}
              status={s.status}
              tunEnabled={s.tun.enabled}
              mode={s.mode}
              modeKnown={s.known.has("mode")}
              modeError={s.readErrors.has("mode")}
              canControl={s.canControl}
              busy={s.busy}
              hasActive={!!s.active}
              onToggleCore={() => void s.toggleCore()}
              onToggleProxy={() => void s.toggleProxy()}
              onToggleTun={() => void s.toggleTun()}
            />
            <HomeRateCard
              coreState={s.core.state}
              rateStateLabel={s.status.rateStateLabel}
              latest={s.rates[s.rates.length - 1]}
              totals={s.totals}
              connCount={s.connCount}
              onNavigate={go}
            />
          </aside>
        </div>
      </div>
    </div>
  );
}

export { coreText, coreTextShort } from "./homeStatus";
