import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import type { PlatformCapabilities, UiSettings, UpdateState } from "@/types";
import { listenParsed } from "./events";

export const appIpc = {
  platformCapabilities: () => invoke<PlatformCapabilities>("platform_capabilities"),
  onUpdateState: (cb: (s: UpdateState | null) => void) =>
    listenParsed<UpdateState | null>("update://state", cb),
  updateStateGet: () => invoke<UpdateState | null>("update_state_get"),
  updateSettingsGet: () =>
    invoke<{ auto_check: boolean; auto_download: boolean }>("update_settings_get"),
  setUpdateAutoCheck: (enabled: boolean) => invoke<void>("set_update_auto_check", { enabled }),
  setUpdateAutoDownload: (enabled: boolean) =>
    invoke<void>("set_update_auto_download", { enabled }),
  updateCheckNow: () => invoke<string | null>("update_check_now"),
  updateStartDownload: () => invoke<void>("update_start_download"),
  updateInstall: () => invoke<void>("update_install"),
  onGoto: (cb: (page: string) => void) => listenParsed<string>("ui://goto", cb, "string"),
  openFeedbackPage: () => invoke<void>("open_feedback_page"),
  appVersion: () => getVersion(),
  getUiSettings: () => invoke<UiSettings>("get_ui_settings"),
  setTheme: (theme: UiSettings["theme"]) => invoke<void>("set_theme", { theme }),
  setAutoStartCore: (enabled: boolean) => invoke<void>("set_auto_start_core", { enabled }),
  setAutoEnableSysproxy: (enabled: boolean) =>
    invoke<void>("set_auto_enable_sysproxy", { enabled }),
  setSilentStart: (enabled: boolean) => invoke<void>("set_silent_start", { enabled }),
  setLang: (lang: string) => invoke<void>("set_lang", { lang }),
  setDeepLinkImportConfirm: (enabled: boolean) =>
    invoke<void>("set_deep_link_import_confirm", { enabled }),
  setLightweightClose: (enabled: boolean) => invoke<void>("set_lightweight_close", { enabled }),
  getActivityReporting: () => invoke<boolean>("get_activity_reporting"),
  setActivityReporting: (enabled: boolean) => invoke<void>("set_activity_reporting", { enabled }),
  autostartStatus: () => invoke<boolean>("autostart_status"),
  autostartSet: (enable: boolean) => invoke<void>("autostart_set", { enable }),
  onTheme: (cb: (t: UiSettings["theme"]) => void) =>
    listenParsed<UiSettings["theme"]>("ui://theme", cb, "string"),
  onLang: (cb: (l: string) => void) => listenParsed<string>("ui://lang", cb, "string"),
};
