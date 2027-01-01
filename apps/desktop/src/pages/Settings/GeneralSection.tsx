import { ControlRow as Row, Switch } from "@/components/Controls";
import Select from "@/components/Select";
import { setLang, useT } from "@/i18n/i18n";
import { ipc, type UiSettings } from "@/services/ipc";
import { useSettingsContext } from "./SettingsContext";
import { SettingsGroup } from "./SettingsGroup";

export function GeneralSection() {
  const {
    capabilities,
    theme,
    setTheme,
    lang,
    setLangState,
    autostart,
    setAutostart,
    silentStart,
    setSilentStart,
    autoStartCore,
    setAutoStartCore,
    autoEnableSysproxy,
    setAutoEnableSysproxy,
    lightweight,
    setLightweight,
    deeplinkConfirm,
    setDeeplinkConfirm,
    activityReporting,
    setActivityReporting,
    saveSetting,
  } = useSettingsContext();
  const t = useT();
  return (
    <>
      <SettingsGroup title={t("settings.appearance")}>
        <Row label={t("settings.theme")}>
          <Select
            label={t("settings.theme")}
            value={theme}
            options={[
              { value: "system", label: t("theme.system") },
              { value: "light", label: t("theme.light") },
              { value: "dark", label: t("theme.dark") },
            ]}
            onChange={async (v) => {
              const next = v as UiSettings["theme"];
              await saveSetting(
                "theme",
                t("settings.theme"),
                () => ipc.setTheme(next),
                () => setTheme(next),
              );
            }}
          />
        </Row>
        <Row label={t("settings.lang")}>
          <Select
            label={t("settings.lang")}
            value={lang}
            options={[
              { value: "zh", label: "简体中文" },
              { value: "en", label: "English" },
            ]}
            onChange={async (v) => {
              const l = v as "zh" | "en";
              await saveSetting(
                "lang",
                t("settings.lang"),
                () => ipc.setLang(l),
                () => {
                  setLang(l);
                  setLangState(l);
                },
              );
            }}
          />
        </Row>
      </SettingsGroup>
      <SettingsGroup title={t("settings.systemSection")}>
        <Row label={t("settings.autostart")} hint={t("settings.autostartHint")}>
          <Switch
            checked={autostart}
            onChange={async (v) => {
              await saveSetting(
                "autostart",
                t("settings.autostart"),
                () => ipc.autostartSet(v),
                () => setAutostart(v),
                v ? t("settings.autostartOn") : t("settings.autostartOff"),
              );
            }}
          />
        </Row>
        <Row label={t("settings.silentStart")} hint={t("settings.silentStartHint")}>
          <Switch
            checked={silentStart}
            onChange={async (v) => {
              await saveSetting(
                "silentStart",
                t("settings.silentStart"),
                () => ipc.setSilentStart(v),
                () => setSilentStart(v),
              );
            }}
          />
        </Row>
        <Row label={t("settings.autoStartCore")} hint={t("settings.autoStartCoreHint")}>
          <Switch
            checked={autoStartCore}
            onChange={async (v) => {
              await saveSetting(
                "autoStartCore",
                t("settings.autoStartCore"),
                () => ipc.setAutoStartCore(v),
                () => setAutoStartCore(v),
              );
            }}
          />
        </Row>
        {capabilities?.system_proxy && (
          <Row label={t("settings.autoEnableSysproxy")} hint={t("settings.autoEnableSysproxyHint")}>
            <Switch
              checked={autoEnableSysproxy}
              onChange={async (v) => {
                await saveSetting(
                  "autoEnableSysproxy",
                  t("settings.autoEnableSysproxy"),
                  () => ipc.setAutoEnableSysproxy(v),
                  () => setAutoEnableSysproxy(v),
                );
              }}
            />
          </Row>
        )}
        <Row label={t("settings.lightweight")} hint={t("settings.lightweightHint")}>
          <Switch
            checked={lightweight}
            onChange={async (v) => {
              await saveSetting(
                "lightweight",
                t("settings.lightweight"),
                () => ipc.setLightweightClose(v),
                () => setLightweight(v),
              );
            }}
          />
        </Row>
        <Row label={t("settings.deepLinkConfirm")} hint={t("settings.deepLinkConfirmHint")}>
          <Switch
            checked={deeplinkConfirm}
            onChange={async (v) => {
              await saveSetting(
                "deepLinkConfirm",
                t("settings.deepLinkConfirm"),
                () => ipc.setDeepLinkImportConfirm(v),
                () => setDeeplinkConfirm(v),
              );
            }}
          />
        </Row>
        <Row label={t("settings.activityReporting")} hint={t("settings.activityReportingHint")}>
          <Switch
            checked={activityReporting}
            onChange={(enabled) =>
              saveSetting(
                "activityReporting",
                t("settings.activityReporting"),
                () => ipc.setActivityReporting(enabled),
                () => setActivityReporting(enabled),
              )
            }
          />
        </Row>
      </SettingsGroup>
    </>
  );
}
