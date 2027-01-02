import { useCallback, useEffect, useRef, useState } from "react";
import { useAsyncGuard } from "@/hooks/useAsyncGuard";
import { Button } from "@/components/Button";
import ConfigRecovery from "@/components/ConfigRecovery";
import { ControlRow as Row, Switch } from "@/components/Controls";
import Select from "@/components/Select";
import { useT } from "@/i18n/i18n";
import { notify } from "@/notifications/service";
import { ipc, type ConfigSnapshot } from "@/services/ipc";
import { useSettingsContext } from "./SettingsContext";
import { SettingsGroup } from "./SettingsGroup";

export function AppSection() {
  const {
    capabilities,
    logsSave,
    setLogsSave,
    logsRetention,
    setLogsRetention,
    appVersion,
    autoCheck,
    setAutoCheck,
    autoDownload,
    setAutoDownload,
    updateState,
    updateChecked,
    updateChecking,
    runUpdateCheck,
    saveSetting,
  } = useSettingsContext();
  const t = useT();
  const { isAlive } = useAsyncGuard();
  const downloadInFlight = useRef(false);
  const [downloadStarting, setDownloadStarting] = useState(false);
  const [snapshots, setSnapshots] = useState<ConfigSnapshot[] | null>(null);
  const [recovering, setRecovering] = useState(false);
  const loadSnapshots = useCallback(async () => {
    try {
      const rows = await ipc.configSnapshots();
      if (isAlive()) {
        setSnapshots(rows);
        void notify.resolve("snapshot-list");
      }
    } catch (e) {
      if (isAlive()) {
        setSnapshots(null);
        notify.error(e, "snapshot-list");
      }
    }
  }, [isAlive]);
  useEffect(() => {
    void loadSnapshots();
  }, [loadSnapshots]);
  const latestSnapshot = snapshots?.[0] ?? null;
  const startDownload = async () => {
    if (downloadInFlight.current) return;
    downloadInFlight.current = true;
    setDownloadStarting(true);
    try {
      await ipc.updateStartDownload();
    } catch (e) {
      if (isAlive()) notify.error(e, "update-download");
    } finally {
      downloadInFlight.current = false;
      if (isAlive()) setDownloadStarting(false);
    }
  };
  return (
    <>
      <SettingsGroup title={t("settings.logsSection")}>
        <Row label={t("settings.logsSave")} hint={t("settings.logsSaveHint")}>
          <Switch
            checked={logsSave}
            onChange={async (v) => {
              await saveSetting(
                "logs",
                t("settings.logsSave"),
                () => ipc.setLogsSave(v),
                () => setLogsSave(v),
              );
            }}
          />
        </Row>
        <Row label={t("settings.logsRetention")} hint={t("settings.logsRetentionHint")}>
          <Select
            label={t("settings.logsRetention")}
            value={String(logsRetention)}
            options={[1, 3, 5, 7, 15, 30].map((d) => ({
              value: String(d),
              label: `${d} ${t("settings.logsDays")}`,
            }))}
            onChange={async (v) => {
              const d = Number(v);
              await saveSetting(
                "retention",
                t("settings.logsRetention"),
                () => ipc.setLogsRetention(d),
                () => setLogsRetention(d),
              );
            }}
          />
        </Row>
        <Row label={t("settings.logsOpen")} hint={t("settings.logsOpenHint")}>
          <Button
            onClick={() =>
              ipc.openLogsDir().then(
                () => void notify.resolve("open-logs"),
                (e) => notify.error(e, "open-logs"),
              )
            }
          >
            {t("settings.logsOpenBtn")}
          </Button>
        </Row>
      </SettingsGroup>
      <SettingsGroup title={t("layout.maintenance")}>
        <Row label={t("settings.snapshot")} hint={t("settings.snapshotHint")}>
          <div className="cb-snapshot-row-actions">
            <span className="cb-snapshot-meta">
              {latestSnapshot
                ? t("settings.snapshotLatest", {
                    time: new Date(latestSnapshot.at * 1000).toLocaleString(),
                  })
                : snapshots
                  ? t("settings.snapshotNone")
                  : "—"}
            </span>
            <Button onClick={() => setRecovering(true)}>{t("backup.title")}</Button>
          </div>
        </Row>
        {recovering && (
          <ConfigRecovery
            onClose={() => setRecovering(false)}
            onRestored={() => void loadSnapshots()}
          />
        )}
        <Row label={t("feedback.entry")} hint={t("feedback.entryHint")}>
          <Button
            onClick={() =>
              ipc.openFeedbackPage().then(
                () => void notify.resolve("open-feedback"),
                (e) => notify.error(e, "open-feedback"),
              )
            }
          >
            {t("feedback.entryBtn")}
          </Button>
        </Row>
        <Row label={t("settings.appVersion")} hint="Crossbow">
          <span
            className="cb-legacy-text-xs tabular-nums"
            style={{ fontFamily: "var(--cb-mono)", color: "var(--cb-text)" }}
          >
            {appVersion === "…" || appVersion === "—" ? appVersion : `v${appVersion}`}
          </span>
        </Row>
        <Row
          label={t("settings.autoCheck")}
          hint={t(capabilities?.app_update ? "settings.autoCheckHint" : "linux.updateUnavailable")}
        >
          <Switch
            checked={Boolean(capabilities?.app_update && autoCheck)}
            disabled={!capabilities?.app_update}
            onChange={async (v) => {
              await saveSetting(
                "auto-check",
                t("settings.autoCheck"),
                () => ipc.setUpdateAutoCheck(v),
                () => setAutoCheck(v),
              );
            }}
          />
        </Row>
        <Row
          label={t("settings.autoDownload")}
          hint={t(
            capabilities?.app_update ? "settings.autoDownloadHint" : "linux.updateUnavailable",
          )}
        >
          <Switch
            checked={Boolean(capabilities?.app_update && autoDownload)}
            disabled={!capabilities?.app_update}
            onChange={async (v) => {
              await saveSetting(
                "auto-download",
                t("settings.autoDownload"),
                () => ipc.setUpdateAutoDownload(v),
                () => setAutoDownload(v),
              );
            }}
          />
        </Row>
        <Row
          id="cb-update-status"
          label={t("settings.updateNow")}
          hint={
            !capabilities?.app_update
              ? t("linux.updateUnavailable")
              : updateState
                ? updateState.downloaded
                  ? t("settings.updateReady")
                  : updateState.progress
                    ? updateState.progress[1] > 0
                      ? `${t("settings.updateProgress")} ${Math.min(
                          100,
                          Math.floor((updateState.progress[0] / updateState.progress[1]) * 100),
                        )}%`
                      : t("settings.updateProgress")
                    : t("settings.newVersion", { v: updateState.version })
                : updateChecked
                  ? t("settings.upToDate")
                  : undefined
          }
        >
          <div className="cb-update-settings-actions">
            <div className="cb-update-settings-buttons">
              {(updateState === null || updateChecking) && (
                <Button
                  onClick={runUpdateCheck}
                  disabled={updateChecking || !capabilities?.app_update}
                  loading={updateChecking}
                >
                  {t(updateChecking ? "settings.updateChecking" : "settings.checkUpdateBtn")}
                </Button>
              )}
              {updateState && !updateState.downloaded && !updateChecking && (
                <Button
                  disabled={downloadStarting || updateState.progress !== null}
                  loading={downloadStarting}
                  onClick={() => void startDownload()}
                >
                  {t("settings.updateDownload")}
                </Button>
              )}
              {updateState?.downloaded && !updateChecking && (
                <Button
                  onClick={() =>
                    notify.run("update-install", "", () => ipc.updateInstall(), undefined, {
                      titleKey: "settings.updateRestart",
                    })
                  }
                >
                  {t("settings.updateRestart")}
                </Button>
              )}
            </div>
          </div>
        </Row>
      </SettingsGroup>
    </>
  );
}
