import { Button } from "@/components/Button";
import { ConnectionFlow, ConnectionTrack } from "@/components/ConnectionFlow";
import {
  FirstConnectionCoreAction,
  type FirstConnectionGuideState,
} from "@/components/FirstConnectionGuide";
import { Icon } from "@/components/Icon";
import NodeName from "@/components/NodeName";
import { nodeNameText } from "@/components/NodeName/nodeFlags";
import { useT } from "@/i18n/i18n";
import type { CoreMode, CoreStatus, OutboundInfo } from "@/services/ipc";
import { coreTextShort, type HomeStatusView } from "./homeStatus";

/** 概览页三段式连接路径：本机 → 路由/内核 → 出口节点。 */
export function ConnectionPath({
  core,
  mode,
  outbound,
  status,
  lastTrafficAt,
  guide,
  busy,
  hasActive,
  onToggleProxy,
}: {
  core: CoreStatus;
  mode: CoreMode;
  outbound: OutboundInfo | null;
  status: HomeStatusView;
  lastTrafficAt: number;
  guide: FirstConnectionGuideState;
  busy: boolean;
  hasActive: boolean;
  onToggleProxy: () => void;
}) {
  const t = useT();
  return (
    <section className="cb-home-path" aria-label={t("studio.path")}>
      <ConnectionFlow
        enabled={
          core.state === "Running" &&
          (status.routingEnabled || status.explicitOnly) &&
          !!outbound?.node
        }
        lastTrafficAt={lastTrafficAt}
      >
        <div>
          <span className="cb-route-mark">
            <Icon name="device" size={32} />
          </span>
          <b>{t("studio.thisDevice")}</b>
          <small>
            {navigator.userAgent.includes("Windows")
              ? "Windows"
              : navigator.userAgent.includes("Macintosh")
                ? "macOS"
                : "Linux"}
          </small>
          {(status.edgeState === "warn" || status.edgeState === "bad") && (
            <small className="cb-route-takeover" data-state={status.edgeState}>
              {status.edgeLabel}
            </small>
          )}
          {status.standby && (
            <Button
              size="small"
              disabled={busy || core.state === "Starting" || !hasActive}
              onClick={onToggleProxy}
            >
              {t("home.linkEnable")}
            </Button>
          )}
        </div>
        <ConnectionTrack segment="a" state={status.edgeState} />
        <div>
          <span className="cb-route-mark">
            <Icon name="sliders" size={32} />
          </span>
          <b>
            <i
              aria-hidden="true"
              className={`cb-dot ${core.state === "Crashed" ? "bad" : status.running ? "ok" : "idle"}`}
            />
            <span className="cb-route-title">
              {t(
                mode === "direct"
                  ? "studio.directRouting"
                  : mode === "global"
                    ? "studio.globalRouting"
                    : "studio.routing",
              )}
            </span>
          </b>
          <small>{status.coreSub}</small>
          {/* 首次连接的内核步骤：下载 / 启动入口放在内核卡内，与第一张卡的待机一键开启同一做法。 */}
          <FirstConnectionCoreAction guide={guide} coreState={core.state} busy={busy} />
        </div>
        <ConnectionTrack segment="b" />
        <div>
          <span className="cb-route-mark">
            <Icon name="globe" size={32} />
          </span>
          <b title={outbound?.node ? nodeNameText(outbound.node) : undefined}>
            <NodeName name={outbound?.node ?? "—"} />
          </b>
          <small>
            {outbound?.delay_ms != null
              ? outbound.delay_ms > 0
                ? `${outbound.delay_ms} ms`
                : t("sites.error.timeout")
              : coreTextShort(t, core)}
          </small>
        </div>
      </ConnectionFlow>
    </section>
  );
}
