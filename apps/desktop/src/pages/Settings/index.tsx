import { Button } from "@/components/Button";
import Modal from "@/components/Modal";
import type { NavigationTarget } from "@/lib/workflow";
import type { PlatformCapabilities } from "@/services/ipc";
import { AppSection } from "./AppSection";
import { DnsSettingsCard } from "./DnsSettings";
import { GeneralSection } from "./GeneralSection";
import { NetworkSection } from "./NetworkSection";
import { ProxyBypass } from "./ProxyBypass";
import { SettingsProvider } from "./SettingsContext";
import { useSettingsState } from "./useSettingsState";
import "./Settings.css";

/** 设置页（M0-S4）：内核端口/局域网、外观主题、开机自启、内核版本。 */
export default function SettingsPage({
  section = "general",
  capabilities,
  focusTarget,
}: {
  section?: "general" | "network" | "app";
  capabilities: PlatformCapabilities | null;
  focusTarget: NavigationTarget | null;
}) {
  const s = useSettingsState(section, focusTarget);

  return (
    <div className={`cb-settings-page cb-settings-${section}`}>
      {!s.settingsReady && (
        <div className="cb-settings-status-bar" role="status">
          <span>{s.t(s.settingsReadFailed ? "settings.readFailed" : "home.statePendingHint")}</span>
          {s.settingsReadFailed && (
            <Button size="small" onClick={() => void s.load()}>
              {s.t("home.retryState")}
            </Button>
          )}
        </div>
      )}
      <fieldset
        className="cb-settings-fields"
        disabled={!s.settingsReady || s.savingCount > 0}
        aria-busy={s.savingCount > 0 || (!s.settingsReady && !s.settingsReadFailed)}
      >
        <SettingsProvider value={{ ...s, capabilities }}>
          {section === "network" && <NetworkSection />}
          {section === "general" && <GeneralSection />}
          {section === "app" && <AppSection />}
        </SettingsProvider>
      </fieldset>
      <Modal
        width={520}
        open={s.bypassDrawerOpen}
        title={s.t("settings.bypass.title")}
        footer={null}
        closeDisabled={s.bypassBusy}
        onCancel={() => {
          if (!s.bypassBusy) s.setBypassDrawerOpen(false);
        }}
      >
        <ProxyBypass
          entries={s.engine?.proxy_bypass ?? []}
          onSaved={s.load}
          onBusyChange={s.setBypassBusy}
        />
      </Modal>
      <Modal
        width={560}
        open={s.dnsDrawerOpen}
        title={s.t("dns.mode")}
        footer={null}
        closeDisabled={s.dnsBusy}
        onCancel={() => {
          if (!s.dnsBusy) s.setDnsDrawerOpen(false);
        }}
      >
        <DnsSettingsCard
          engine={s.engine?.engine}
          onBusyChange={s.setDnsBusy}
          onSaved={() => {
            s.setPreflightNonce((n) => n + 1);
            void s.load();
          }}
        />
      </Modal>
    </div>
  );
}
