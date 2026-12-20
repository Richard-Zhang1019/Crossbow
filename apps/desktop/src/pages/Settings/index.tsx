import { Button } from "@/components/Button";
import Modal from "@/components/Modal";
import type { NavigationTarget } from "@/lib/workflow";
import type { PlatformCapabilities } from "@/services/ipc";
import { AppSection } from "./AppSection";
import { DnsSettingsCard } from "./DnsSettings";
import { GeneralSection } from "./GeneralSection";
import { NetworkSection } from "./NetworkSection";
import { ProxyBypass } from "./ProxyBypass";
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
        {section === "network" && (
          <NetworkSection
            capabilities={capabilities}
            engine={s.engine}
            selectedEngine={s.selectedEngine}
            actualEngine={s.actualEngine}
            engineLabel={s.engineLabel}
            selectedMissing={s.selectedMissing}
            installBusy={s.installBusy}
            downloadRunning={s.downloadRunning}
            downloadStage={s.downloadStage}
            engineBinFailed={s.engineBinFailed}
            engineCheck={s.engineCheck}
            actualBin={s.actualBin}
            version={s.version}
            engineTouched={s.engineTouched}
            engineBinReq={s.engineBinReq}
            installInFlight={s.installInFlight}
            setSelectedEngine={s.setSelectedEngine}
            setEngineBinFailed={s.setEngineBinFailed}
            setEngineBin={s.setEngineBin}
            setInstalling={s.setInstalling}
            load={s.load}
            saveSetting={s.saveSetting}
            editingPort={s.editingPort}
            setEditingPort={s.setEditingPort}
            portDraft={s.portDraft}
            setPortDraft={s.setPortDraft}
            portInvalid={s.portInvalid}
            setPortInvalid={s.setPortInvalid}
            portBusy={s.portBusy}
            dirtyPort={s.dirtyPort}
            portEditButton={s.portEditButton}
            applyPort={s.applyPort}
            closePortEditor={s.closePortEditor}
            isLinux={s.isLinux}
            tun={s.tun}
            saving={s.saving}
            setSavingCount={s.setSavingCount}
            dnsSummary={s.dnsSummary}
            setBypassDrawerOpen={s.setBypassDrawerOpen}
            setDnsDrawerOpen={s.setDnsDrawerOpen}
          />
        )}
        {section === "general" && (
          <GeneralSection
            capabilities={capabilities}
            theme={s.theme}
            setTheme={s.setTheme}
            lang={s.lang}
            setLangState={s.setLangState}
            autostart={s.autostart}
            setAutostart={s.setAutostart}
            silentStart={s.silentStart}
            setSilentStart={s.setSilentStart}
            autoStartCore={s.autoStartCore}
            setAutoStartCore={s.setAutoStartCore}
            autoEnableSysproxy={s.autoEnableSysproxy}
            setAutoEnableSysproxy={s.setAutoEnableSysproxy}
            lightweight={s.lightweight}
            setLightweight={s.setLightweight}
            deeplinkConfirm={s.deeplinkConfirm}
            setDeeplinkConfirm={s.setDeeplinkConfirm}
            activityReporting={s.activityReporting}
            setActivityReporting={s.setActivityReporting}
            saveSetting={s.saveSetting}
          />
        )}
        {section === "app" && (
          <AppSection
            capabilities={capabilities}
            logsSave={s.logsSave}
            setLogsSave={s.setLogsSave}
            logsRetention={s.logsRetention}
            setLogsRetention={s.setLogsRetention}
            appVersion={s.appVersion}
            autoCheck={s.autoCheck}
            setAutoCheck={s.setAutoCheck}
            autoDownload={s.autoDownload}
            setAutoDownload={s.setAutoDownload}
            updateState={s.updateState}
            updateChecked={s.updateChecked}
            updateChecking={s.updateChecking}
            runUpdateCheck={s.runUpdateCheck}
            saveSetting={s.saveSetting}
          />
        )}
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
