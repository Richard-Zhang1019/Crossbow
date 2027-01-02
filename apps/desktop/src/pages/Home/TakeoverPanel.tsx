import { Switch } from "@/components/Controls";
import { HelpPopover } from "@/components/PopoverPanel";
import SegmentedControl from "@/components/SegmentedControl";
import { useT } from "@/i18n/i18n";
import { notify } from "@/notifications/service";
import {
  CORE_MODES,
  ipc,
  type CoreMode,
  type CoreStatus,
  type PlatformCapabilities,
} from "@/services/ipc";
import type { HomeStatusView } from "./homeStatus";

/** 概览侧栏流量接管控制区：系统代理/显式代理、TUN 与路由模式。 */
export function TakeoverPanel({
  capabilities,
  core,
  status,
  tunEnabled,
  mode,
  modeKnown,
  modeError,
  canControl,
  busy,
  hasActive,
  onToggleCore,
  onToggleProxy,
  onToggleTun,
}: {
  capabilities: PlatformCapabilities | null;
  core: CoreStatus;
  status: HomeStatusView;
  tunEnabled: boolean;
  mode: CoreMode;
  modeKnown: boolean;
  modeError: boolean;
  canControl: boolean;
  busy: boolean;
  hasActive: boolean;
  onToggleCore: () => void;
  onToggleProxy: () => void;
  onToggleTun: () => void;
}) {
  const t = useT();
  const tunHint = t(
    capabilities?.tun
      ? status.explicitProxy
        ? "linux.tunHint"
        : "studio.tunHint"
      : "linux.takeoverUnavailable",
  );
  return (
    <section className="cb-takeover-panel">
      <div className="cb-home-card-title">
        <h3>{t("studio.takeover")}</h3>
        <HelpPopover label={t("studio.takeoverHelp")}>
          <p>{t("studio.proxyHint")}</p>
          <p>{t("studio.tunHint")}</p>
          <p>{t("studio.independent")}</p>
        </HelpPopover>
      </div>
      <div className="cb-takeover-row" title={status.proxyHint}>
        <div>
          <b>{status.proxyLabel}</b>
          <p>{status.proxyHint}</p>
        </div>
        <Switch
          id="cb-setup-system-proxy"
          checked={status.proxyOn}
          aria-label={status.proxyLabel}
          onChange={() => {
            if (status.explicitProxy) onToggleCore();
            else onToggleProxy();
          }}
          disabled={
            !canControl ||
            busy ||
            core.state === "Starting" ||
            !hasActive ||
            (status.explicitProxy ? tunEnabled : !capabilities?.system_proxy)
          }
        />
      </div>
      <div className="cb-takeover-row" title={tunHint}>
        <div>
          <b>{t("settings.tun")}</b>
          <p>{tunHint}</p>
        </div>
        <Switch
          id="cb-setup-tun"
          checked={tunEnabled}
          aria-label={t("settings.tun")}
          onChange={onToggleTun}
          disabled={
            !canControl || busy || core.state === "Starting" || !hasActive || !capabilities?.tun
          }
        />
      </div>
      <div className="cb-mode-control">
        <p>{t("studio.mode")}</p>
        <SegmentedControl
          label={t("studio.mode")}
          value={modeKnown ? mode : ""}
          disabled={busy || !modeKnown || modeError}
          options={CORE_MODES.map((m) => ({ value: m, label: t(`mode.${m}`) }))}
          onChange={(value) => {
            if (!value) return;
            void notify.run("core-mode", "", () => ipc.setCoreMode(value as CoreMode), undefined, {
              feedback: "error-only",
              code: "core.mode",
            });
          }}
        />
      </div>
    </section>
  );
}
