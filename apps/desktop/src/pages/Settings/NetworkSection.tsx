import { useState, type MutableRefObject, type RefObject } from "react";
import { useAsyncGuard } from "@/hooks/useAsyncGuard";
import { Button } from "@/components/Button";
import { ControlRow as Row, Input, Switch } from "@/components/Controls";
import Modal from "@/components/Modal";
import Select from "@/components/Select";
import { useT } from "@/i18n/i18n";
import { notificationText, notify } from "@/notifications/service";
import {
  ipc,
  type CoreBinaryInfo,
  type EngineConfigView,
  type PlatformCapabilities,
} from "@/services/ipc";
import type { SaveSettingFn } from "./useSettingsState";
import { LanSharing } from "./LanSharing";
import { SettingsGroup } from "./SettingsGroup";

export interface NetworkSectionProps {
  capabilities: PlatformCapabilities | null;
  engine: EngineConfigView | null;
  selectedEngine: "mihomo" | "singbox";
  actualEngine: "mihomo" | "singbox";
  engineLabel: string;
  selectedMissing: boolean;
  installBusy: boolean;
  downloadRunning: boolean;
  downloadStage: string;
  engineBinFailed: boolean;
  engineCheck: { state: "idle" | "checking" | "ok" | "error"; message?: string };
  actualBin: CoreBinaryInfo | null;
  version: string;
  engineTouched: MutableRefObject<boolean>;
  engineBinReq: MutableRefObject<number>;
  installInFlight: MutableRefObject<boolean>;
  setSelectedEngine: (v: "mihomo" | "singbox") => void;
  setEngineBinFailed: (v: boolean) => void;
  setEngineBin: (v: { engine: "mihomo" | "singbox"; info: CoreBinaryInfo } | null) => void;
  setInstalling: (v: "downloading" | "activating" | null) => void;
  load: () => Promise<void>;
  saveSetting: SaveSettingFn;
  editingPort: boolean;
  setEditingPort: (v: boolean) => void;
  portDraft: string;
  setPortDraft: (v: string) => void;
  portInvalid: boolean;
  setPortInvalid: (v: boolean) => void;
  portBusy: boolean;
  dirtyPort: MutableRefObject<boolean>;
  portEditButton: RefObject<HTMLButtonElement | null>;
  applyPort: () => Promise<void>;
  closePortEditor: () => void;
  isLinux: boolean;
  tun: { enabled: boolean; ready: boolean; canRevoke?: boolean } | null;
  saving: MutableRefObject<Set<string>>;
  setSavingCount: (fn: (count: number) => number) => void;
  dnsSummary: { mode: "inherit" | "custom"; count: number };
  setBypassDrawerOpen: (v: boolean) => void;
  setDnsDrawerOpen: (v: boolean) => void;
}

export function NetworkSection({
  capabilities,
  engine,
  selectedEngine,
  actualEngine,
  engineLabel,
  selectedMissing,
  installBusy,
  downloadRunning,
  downloadStage,
  engineBinFailed,
  engineCheck,
  actualBin,
  version,
  engineTouched,
  engineBinReq,
  installInFlight,
  setSelectedEngine,
  setEngineBinFailed,
  setEngineBin,
  setInstalling,
  load,
  saveSetting,
  editingPort,
  setEditingPort,
  portDraft,
  setPortDraft,
  portInvalid,
  setPortInvalid,
  portBusy,
  dirtyPort,
  portEditButton,
  applyPort,
  closePortEditor,
  isLinux,
  tun,
  saving,
  setSavingCount,
  dnsSummary,
  setBypassDrawerOpen,
  setDnsDrawerOpen,
}: NetworkSectionProps) {
  const t = useT();
  const { isAlive } = useAsyncGuard();
  const [revokeModalOpen, setRevokeModalOpen] = useState(false);
  const isMacos = !isLinux && /Mac|Macintosh/i.test(navigator.userAgent);
  return (
    <>
      <SettingsGroup title={t("settings.coreSection")}>
        <Row id="cb-engine-setting" label={t("settings.engine")} hint={t("settings.engineHint")}>
          <Select
            label={t("settings.engine")}
            value={selectedEngine}
            disabled={installBusy}
            onChange={(v) => {
              // 仅更新本地选择：安装状态随所选引擎显示；
              // 已安装的引擎在下载行位置出现「启用」按钮
              const val = v as "mihomo" | "singbox";
              engineTouched.current = true;
              setSelectedEngine(val);
              setEngineBinFailed(false);
              const req = ++engineBinReq.current;
              void ipc
                .coreBinaryInfoFor(val)
                .then((info) => {
                  if (engineBinReq.current !== req) return;
                  setEngineBin({ engine: val, info });
                  void notify.resolve("engine-info");
                })
                .catch((e) => {
                  if (engineBinReq.current !== req) return;
                  setEngineBinFailed(true);
                  notify.error(e, "engine-info");
                });
            }}
            options={[
              { value: "mihomo", label: "mihomo (Clash Meta)" },
              { value: "singbox", label: "sing-box" },
            ]}
          />
        </Row>
        {selectedMissing || installBusy ? (
          <Row
            id="cb-core-download"
            label={
              installBusy
                ? notificationText("core.install")
                : t("settings.coreMissingEngine", {
                    engine: selectedEngine === "singbox" ? "sing-box" : "mihomo",
                  })
            }
          >
            <Button
              variant="primary"
              loading={installBusy}
              onClick={async () => {
                if (installInFlight.current || downloadRunning) return;
                installInFlight.current = true;
                setInstalling("downloading");
                try {
                  const info = await ipc.coreInstall(selectedEngine);
                  setEngineBin({ engine: selectedEngine, info });
                  setEngineBinFailed(false);
                  setInstalling("activating");
                  // Activation has its own lifecycle after the download completes.
                  await saveSetting(
                    "engine",
                    t("settings.engine"),
                    () =>
                      ipc.setEngine(selectedEngine).catch((error) => {
                        engineTouched.current = false;
                        throw error;
                      }),
                    async () => {
                      engineTouched.current = false;
                      await load();
                    },
                  );
                } catch {
                  // The download command owns progress and failures.
                } finally {
                  await load();
                  installInFlight.current = false;
                  setInstalling(null);
                }
              }}
            >
              <span role="status">{installBusy ? downloadStage : t("settings.downloadCore")}</span>
            </Button>
          </Row>
        ) : selectedEngine !== actualEngine ? (
          engineBinFailed ? null : engineCheck.state === "error" ? (
            <Row
              label={t("settings.engineIncompatible", { engine: engineLabel })}
              hint={engineCheck.message}
            >
              <span className="cb-legacy-text-xs" style={{ color: "var(--cb-text-dim)" }}>
                {t("settings.engineUnavailable")}
              </span>
            </Row>
          ) : engineCheck.state === "ok" ? (
            <Row
              label={t("settings.engineApply", { engine: engineLabel })}
              hint={t("layout.engineImpact")}
            >
              <Button
                variant="primary"
                onClick={async () => {
                  await saveSetting(
                    "engine",
                    t("settings.engine"),
                    () =>
                      ipc.setEngine(selectedEngine).catch((error) => {
                        // #664：被拒后回到实际运行的引擎，版本行也随实际内核。
                        engineTouched.current = false;
                        throw error;
                      }),
                    async () => {
                      engineTouched.current = false;
                      await load();
                    },
                  );
                }}
              >
                {t("settings.activateEngine")}
              </Button>
            </Row>
          ) : (
            <Row label={t("settings.engineChecking")} hint={t("settings.engineHint")}>
              <span
                role="status"
                className="cb-legacy-text-xs"
                style={{ color: "var(--cb-text-dim)" }}
              >
                …
              </span>
            </Row>
          )
        ) : null}
        <Row
          label={t("settings.version")}
          hint={actualEngine === "singbox" ? "sing-box" : "mihomo"}
        >
          <span className="cb-selectable cb-legacy-text-xs" style={{ color: "var(--cb-text-dim)" }}>
            {actualBin?.source === "missing" ? t("settings.notInstalled") : version}
          </span>
        </Row>
      </SettingsGroup>
      <SettingsGroup title={t("layout.connectionSettings")}>
        <Row id="cb-port-setting" label={t("settings.port")} hint={t("settings.portHint")}>
          <div className="cb-port-editor">
            {editingPort ? (
              <div className="cb-port-editor-actions">
                <Input
                  id="mixed-port"
                  autoFocus
                  aria-label={t("settings.port")}
                  inputMode="numeric"
                  value={portDraft}
                  onChange={(e) => {
                    dirtyPort.current = true;
                    setPortDraft(e.target.value);
                    setPortInvalid(false);
                  }}
                  aria-invalid={portInvalid}
                  aria-describedby="mixed-port-help"
                  disabled={portBusy || !engine}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      void applyPort();
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      closePortEditor();
                    }
                  }}
                />
                <Button
                  size="small"
                  loading={portBusy}
                  disabled={portBusy || !engine || portDraft === String(engine.mixed_port)}
                  onClick={() => void applyPort()}
                >
                  {t("settings.applyPort")}
                </Button>
                <Button size="small" disabled={portBusy} onClick={closePortEditor}>
                  {t("settings.cancelPort")}
                </Button>
              </div>
            ) : (
              <div className="cb-port-readout">
                <span className="cb-port-value">{engine?.mixed_port ?? "—"}</span>
                <Button
                  ref={portEditButton}
                  size="small"
                  disabled={!engine}
                  aria-label={`${t("settings.editPort")} ${t("settings.port")}`}
                  onClick={() => setEditingPort(true)}
                >
                  {t("settings.editPort")}
                </Button>
              </div>
            )}
            {editingPort && (
              <p id="mixed-port-help" className="cb-control-note" role="status">
                {t(
                  portInvalid
                    ? "settings.invalidPort"
                    : portBusy
                      ? "settings.portApplying"
                      : "settings.portApplyHint",
                )}
              </p>
            )}
          </div>
        </Row>
        {isMacos && capabilities?.tun && tun?.canRevoke && (
          <Row label={t("settings.tunState")} hint={t("settings.macosTunHint")}>
            <Button size="small" tone="danger" onClick={() => setRevokeModalOpen(true)}>
              {t("settings.macosTunRevoke")}
            </Button>
          </Row>
        )}
        {isLinux && (
          <Row label={t("settings.tunState")} hint={t("linux.tunHint")}>
            <span
              className="cb-legacy-text-xs"
              style={{ color: tun?.ready ? "var(--cb-ok)" : "var(--cb-warn)" }}
            >
              {t(tun?.ready ? "linux.serviceReady" : "linux.serviceMissing")}
            </span>
          </Row>
        )}
        {isLinux && capabilities?.tun && (
          <Row
            label={t("linux.wireguardCoexist")}
            hint={t(
              tun?.enabled ? "linux.wireguardCoexistTurnOffTun" : "linux.wireguardCoexistHint",
            )}
          >
            <Switch
              checked={engine?.linux_wireguard_coexist ?? false}
              disabled={!tun || tun.enabled}
              onChange={async (enabled) => {
                const key = "linux-wireguard-coexist";
                if (saving.current.has(key)) return;
                saving.current.add(key);
                setSavingCount((count) => count + 1);
                try {
                  await ipc.setLinuxWireguardCoexist(enabled);
                } catch {
                  // The backend reports the error. Read the stored value below.
                } finally {
                  try {
                    if (isAlive()) await load();
                  } finally {
                    saving.current.delete(key);
                    if (isAlive()) setSavingCount((count) => Math.max(0, count - 1));
                  }
                }
              }}
            />
          </Row>
        )}
        <LanSharing
          enabled={engine?.allow_lan ?? false}
          engine={engine?.engine ?? "mihomo"}
          port={
            engine?.mixed_port === undefined
              ? undefined
              : engine.engine === "singbox" && (engine.lan_auth_enabled ?? true)
                ? engine.mixed_port < 65535
                  ? engine.mixed_port + 1
                  : engine.mixed_port - 1
                : engine.mixed_port
          }
          mixedPort={engine?.mixed_port}
          authEnabled={engine?.lan_auth_enabled ?? true}
          username={engine?.lan_auth_username ?? "crossbow"}
          password={engine?.lan_auth_password ?? ""}
          allowedIps={engine?.lan_allowed_ips ?? []}
          onChange={(enabled) =>
            saveSetting(
              "lan",
              t("settings.lan"),
              () => ipc.setAllowLan(enabled),
              load,
              enabled ? t("settings.lanOn") : t("settings.lanOff"),
            )
          }
          onUpdateSecurity={(patch, successMessage) =>
            saveSetting(
              "lan-security",
              t("settings.lanAuth"),
              () => ipc.setLanSecurity(patch),
              load,
              successMessage,
            )
          }
        />
        {capabilities?.system_proxy && (
          <Row
            id="cb-proxy-bypass"
            label={t("settings.bypass.title")}
            hint={
              (engine?.proxy_bypass?.length ?? 0) > 0
                ? t("settings.bypass.summary", { n: engine?.proxy_bypass?.length ?? 0 })
                : t("settings.bypass.hint")
            }
          >
            <Button size="small" onClick={() => setBypassDrawerOpen(true)}>
              {t("settings.configure")}
            </Button>
          </Row>
        )}
        <Row
          id="cb-dns-setting"
          label={t("dns.mode")}
          hint={
            dnsSummary.mode === "custom"
              ? t("dns.summaryCustom", { n: dnsSummary.count })
              : t("dns.summaryInherit")
          }
        >
          <Button size="small" onClick={() => setDnsDrawerOpen(true)}>
            {t("settings.configure")}
          </Button>
        </Row>
      </SettingsGroup>
      <Modal
        open={revokeModalOpen}
        title={t("settings.macosTunRevokeTitle")}
        okText={t("settings.macosTunRevokeConfirm")}
        okButtonProps={{ variant: "primary", tone: "danger" }}
        onCancel={() => setRevokeModalOpen(false)}
        onOk={() => {
          setRevokeModalOpen(false);
          void saveSetting(
            "tun-revoke",
            t("settings.macosTunRevoke"),
            () => ipc.revokeTunAuthorization(),
            load,
            t("settings.macosTunRevoked"),
          );
        }}
      >
        <p>{t("settings.macosTunRevokeBody")}</p>
      </Modal>
    </>
  );
}
