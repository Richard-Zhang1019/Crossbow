import { useCallback, useEffect, useId, useRef, useState } from "react";
import { useAsyncGuard } from "@/hooks/useAsyncGuard";
import { Button } from "@/components/Button";
import { ControlRow, Switch } from "@/components/Controls";
import { IconAction } from "@/components/IconAction";
import Modal from "@/components/Modal";
import { useClipboardFeedback } from "@/hooks/useClipboardFeedback";
import { useT } from "@/i18n/i18n";
import { notify } from "@/notifications/service";
import { ipc, type LanAddress, type LanSecurityPatch } from "@/services/ipc";
import "./LanSharing.css";

export function LanSharing({
  enabled,
  engine = "mihomo",
  port,
  mixedPort,
  authEnabled = true,
  username = "crossbow",
  password = "",
  allowedIps = [],
  onChange,
  onUpdateSecurity,
}: {
  enabled: boolean;
  engine?: "mihomo" | "singbox";
  port?: number;
  mixedPort?: number;
  authEnabled?: boolean;
  username?: string;
  password?: string;
  allowedIps?: string[];
  onChange: (enabled: boolean) => void;
  onUpdateSecurity: (patch: LanSecurityPatch, successMessage: string) => void;
}) {
  const t = useT();
  const accessId = useId();
  const showAccess = enabled && port !== undefined;

  return (
    <div className="cb-lan-sharing">
      <ControlRow label={t("settings.lan")} hint={t("settings.lanHint")}>
        <Switch
          checked={enabled}
          onChange={onChange}
          aria-controls={showAccess ? accessId : undefined}
        />
      </ControlRow>
      {showAccess && (
        <LanAccess
          id={accessId}
          engine={engine}
          port={port}
          mixedPort={mixedPort}
          authEnabled={authEnabled}
          username={username}
          password={password}
          allowedIps={allowedIps}
          onUpdateSecurity={onUpdateSecurity}
        />
      )}
    </div>
  );
}

function LanAccess({
  id,
  engine,
  port,
  mixedPort,
  authEnabled,
  username,
  password,
  allowedIps,
  onUpdateSecurity,
}: {
  id: string;
  engine: "mihomo" | "singbox";
  port: number;
  mixedPort?: number;
  authEnabled: boolean;
  username: string;
  password: string;
  allowedIps: string[];
  onUpdateSecurity: (patch: LanSecurityPatch, successMessage: string) => void;
}) {
  const t = useT();
  const allowedIpsInputId = useId();
  const [addresses, setAddresses] = useState<LanAddress[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [showPassword, setShowPassword] = useState(false);
  const [disableModalOpen, setDisableModalOpen] = useState(false);
  const [editingCidrs, setEditingCidrs] = useState(false);
  const [cidrDraft, setCidrDraft] = useState(allowedIps.join("\n"));
  const { isAlive } = useAsyncGuard();
  const requestSeq = useRef(0);
  const { copied, copy } = useClipboardFeedback<string>("lan-address-copy");

  useEffect(() => {
    if (!editingCidrs) {
      setCidrDraft(allowedIps.join("\n"));
    }
  }, [allowedIps, editingCidrs]);

  const loadAddresses = useCallback(
    (silent = false) => {
      const seq = ++requestSeq.current;
      if (!silent) {
        setAddresses(null);
        setFailed(false);
      }
      void ipc.lanAddresses().then(
        (result) => {
          if (!isAlive() || requestSeq.current !== seq) return;
          setAddresses(result);
          setFailed(false);
          void notify.resolve("lan-addresses");
        },
        (error: unknown) => {
          if (!isAlive() || requestSeq.current !== seq) return;
          setFailed(true);
          void notify.error(error, "lan-addresses", "settings.lanReadFailed");
        },
      );
    },
    [isAlive],
  );

  const refresh = () => loadAddresses(false);

  useEffect(() => {
    loadAddresses(false);
    const onFocus = () => loadAddresses(true);
    window.addEventListener("focus", onFocus);
    return () => {
      requestSeq.current++;
      window.removeEventListener("focus", onFocus);
    };
  }, [loadAddresses]);

  const loading = addresses === null && !failed;
  const hasAddresses = Boolean(addresses?.length);
  const accessNote = hasAddresses
    ? "settings.lanBlocked"
    : failed
      ? "settings.lanReadFailed"
      : loading
        ? "settings.lanLoading"
        : "settings.lanEmpty";
  const showSingboxPortNote =
    engine === "singbox" && authEnabled && mixedPort !== undefined && port !== mixedPort;
  const maskedPassword = password ? "•".repeat(Math.min(password.length, 16)) : "";

  const handleSaveCidrs = () => {
    const entries = cidrDraft
      .split(/[\r\n,]+/)
      .map((line) => line.trim())
      .filter(Boolean);
    onUpdateSecurity({ allowed_ips: entries }, t("settings.lanAllowedIpsSaved"));
    setEditingCidrs(false);
  };

  return (
    <section id={id} className="cb-lan-access" aria-label={t("settings.lanAccess")}>
      <p>{t("settings.lanSetup")}</p>
      {showSingboxPortNote && (
        <p className="cb-lan-access-note">
          {t("settings.lanSingboxPortNote", { lanPort: port, mixedPort })}
        </p>
      )}

      <div className="cb-lan-security-row">
        <div className="cb-lan-security-meta">
          <span className="cb-lan-security-label">{t("settings.lanAuth")}</span>
          <span className="cb-lan-access-note">{t("settings.lanAuthHint")}</span>
        </div>
        <Switch
          checked={authEnabled}
          aria-label={t("settings.lanAuth")}
          onChange={(next) => {
            if (next) {
              onUpdateSecurity({ auth_enabled: true }, t("settings.lanAuthOn"));
            } else {
              setDisableModalOpen(true);
            }
          }}
        />
      </div>

      {authEnabled ? (
        <div className="cb-lan-credentials" role="group" aria-label={t("settings.lanCredentials")}>
          <div className="cb-lan-credential-row">
            <span className="cb-lan-credential-key">{t("settings.lanUsername")}</span>
            <span className="cb-lan-endpoint cb-selectable">{username}</span>
            <IconAction
              icon="copy"
              success={copied === "username"}
              label={copied === "username" ? t("workflow.copied") : t("settings.lanCopyUsername")}
              onClick={() => void copy("username", () => username)}
            />
          </div>
          <div className="cb-lan-credential-row">
            <span className="cb-lan-credential-key">{t("settings.lanPassword")}</span>
            <span className="cb-lan-endpoint cb-selectable">
              {showPassword ? password : maskedPassword}
            </span>
            <Button
              variant="inline"
              size="small"
              onClick={() => setShowPassword((value) => !value)}
            >
              {showPassword ? t("settings.lanHidePassword") : t("settings.lanShowPassword")}
            </Button>
            <IconAction
              icon="copy"
              success={copied === "password"}
              label={copied === "password" ? t("workflow.copied") : t("settings.lanCopyPassword")}
              onClick={() => void copy("password", () => password)}
            />
            <Button
              size="small"
              className="cb-lan-regen"
              onClick={() =>
                onUpdateSecurity(
                  { auth_enabled: true, regenerate_password: true },
                  t("settings.lanPasswordRegenerated"),
                )
              }
            >
              {t("settings.lanRegeneratePassword")}
            </Button>
          </div>
        </div>
      ) : (
        <p className="cb-lan-access-warn" role="status">
          {t("settings.lanAuthDisabledWarning")}
        </p>
      )}

      <div className="cb-lan-address-heading" role="group" aria-label={t("settings.lanAddresses")}>
        <span>{t("settings.lanAddresses")}</span>
        <IconAction
          icon="refresh"
          label={t("settings.lanRefresh")}
          loading={loading}
          onClick={refresh}
        />
      </div>
      {hasAddresses && (
        <ul className="cb-lan-addresses">
          {addresses?.map(({ interface: name, address }) => {
            const endpoint = `${address}:${port}`;
            const addrKey = `addr:${name}/${endpoint}`;
            const urlKey = `url:${name}/${endpoint}`;
            const justCopied = copied === addrKey;
            const justCopiedUrl = copied === urlKey;
            const proxyUrl = `http://${encodeURIComponent(username)}:${encodeURIComponent(password)}@${endpoint}`;
            return (
              <li key={addrKey}>
                <div className="cb-lan-address">
                  <span className="cb-lan-endpoint cb-selectable">{endpoint}</span>
                  <IconAction
                    icon="copy"
                    success={justCopied}
                    label={
                      justCopied
                        ? t("workflow.copied")
                        : t("settings.lanCopyAddress", { address: endpoint })
                    }
                    onClick={() => void copy(addrKey, () => endpoint)}
                  />
                  {authEnabled && password && (
                    <Button
                      variant="inline"
                      size="small"
                      onClick={() => void copy(urlKey, () => proxyUrl)}
                    >
                      {justCopiedUrl ? t("workflow.copied") : t("settings.lanCopyProxyUrl")}
                    </Button>
                  )}
                  <span>{name}</span>
                </div>
              </li>
            );
          })}
        </ul>
      )}

      <div className="cb-lan-cidrs">
        <div className="cb-lan-security-row">
          <div className="cb-lan-security-meta">
            <span className="cb-lan-security-label">{t("settings.lanAllowedIps")}</span>
            <span className="cb-lan-access-note">
              {allowedIps.length === 0
                ? t("settings.lanAllowedIpsDefault")
                : t("settings.lanAllowedIpsCustom", { n: allowedIps.length })}
            </span>
          </div>
          <Button
            size="small"
            onClick={() => {
              if (!editingCidrs) setCidrDraft(allowedIps.join("\n"));
              setEditingCidrs((value) => !value);
            }}
          >
            {editingCidrs ? t("settings.lanAllowedIpsCancel") : t("settings.lanAllowedIpsEdit")}
          </Button>
        </div>
        {editingCidrs && (
          <div className="cb-lan-cidr-editor">
            <label className="cb-lan-access-note" htmlFor={allowedIpsInputId}>
              {t("settings.lanAllowedIpsHint")}
            </label>
            <textarea
              id={allowedIpsInputId}
              className="cb-lan-cidr-input"
              rows={3}
              value={cidrDraft}
              placeholder={"192.168.1.0/24\n10.0.0.0/8"}
              onChange={(event) => setCidrDraft(event.target.value)}
            />
            <div className="cb-lan-cidr-actions">
              <Button size="small" variant="primary" onClick={handleSaveCidrs}>
                {t("settings.lanAllowedIpsSave")}
              </Button>
              <Button
                size="small"
                onClick={() => {
                  setCidrDraft("");
                  onUpdateSecurity({ allowed_ips: [] }, t("settings.lanAllowedIpsSaved"));
                  setEditingCidrs(false);
                }}
              >
                {t("settings.lanAllowedIpsReset")}
              </Button>
            </div>
          </div>
        )}
      </div>

      <div className="cb-lan-access-footer">
        <p className="cb-lan-access-note" role={hasAddresses ? undefined : "status"}>
          {t(accessNote)}
        </p>
      </div>

      <Modal
        open={disableModalOpen}
        title={t("settings.lanAuthDisableTitle")}
        okText={t("settings.lanAuthDisableConfirm")}
        okButtonProps={{ variant: "primary", tone: "danger" }}
        onCancel={() => setDisableModalOpen(false)}
        onOk={() => {
          setDisableModalOpen(false);
          onUpdateSecurity({ auth_enabled: false }, t("settings.lanAuthOff"));
        }}
      >
        <p>{t("settings.lanAuthDisableBody")}</p>
      </Modal>
    </section>
  );
}
