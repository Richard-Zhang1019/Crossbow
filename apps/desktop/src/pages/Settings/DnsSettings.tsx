import { useCallback, useEffect, useRef, useState } from "react";
import SegmentedControl from "@/components/SegmentedControl";
import { Button } from "@/components/Button";
import { ControlRow, Input } from "@/components/Controls";
import { notify } from "@/notifications/service";
import { ipc, type DnsMode, type DnsSettings } from "@/services/ipc";
import { lookup, useT } from "@/i18n/i18n";
import { isBootstrapDisabled, validateDnsDraft, type DnsValidationIssue } from "./dnsValidation";

const toList = (value: string) =>
  value
    .split(/[\n,，]/)
    .map((item) => item.trim())
    .filter(Boolean);
const join = (list: string[]) => list.join(", ");
const signature = (dns: DnsSettings) =>
  JSON.stringify([
    dns.mode,
    dns.proxy_nameservers,
    dns.direct_nameservers,
    dns.bootstrap_nameservers,
  ]);
const equal = (a: DnsSettings, b: DnsSettings) => signature(a) === signature(b);

export function DnsSettingsCard({
  engine,
  onSaved,
  onBusyChange,
}: {
  engine: "mihomo" | "singbox" | undefined;
  onSaved?: () => void;
  onBusyChange?: (busy: boolean) => void;
}) {
  const t = useT();
  const [mode, setMode] = useState<DnsMode>("inherit");
  const [proxy, setProxy] = useState("");
  const [direct, setDirect] = useState("");
  const [bootstrap, setBootstrap] = useState("");
  const [saved, setSaved] = useState<DnsSettings | null>(null);
  const [failed, setFailed] = useState(false);
  const [saving, setSaving] = useState(false);
  const [validation, setValidation] = useState<DnsValidationIssue | null>(null);
  const mounted = useRef(false);
  const busy = useRef(false);
  const generation = useRef(0);
  const load = useCallback(async () => {
    const request = ++generation.current;
    setFailed(false);
    try {
      const dns = await ipc.getDnsSettings();
      if (!mounted.current || generation.current !== request) return;
      setMode(dns.mode);
      setProxy(join(dns.proxy_nameservers));
      setDirect(join(dns.direct_nameservers));
      setBootstrap(join(dns.bootstrap_nameservers));
      setSaved(dns);
      setValidation(null);
      void notify.resolve("dns-settings-load");
    } catch (error) {
      if (!mounted.current || generation.current !== request) return;
      setFailed(true);
      notify.error(error, "dns-settings-load");
    }
  }, []);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      generation.current++;
      onBusyChange?.(false);
    };
  }, [onBusyChange]);
  useEffect(() => {
    void load();
  }, [load]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: clear inline validation whenever draft fields or engine change
  useEffect(() => {
    setValidation(null);
  }, [mode, proxy, direct, bootstrap, engine]);

  const draft: DnsSettings = {
    mode,
    proxy_nameservers: toList(proxy),
    direct_nameservers: toList(direct),
    bootstrap_nameservers: toList(bootstrap),
  };
  const dirty = saved !== null && !equal(saved, draft);
  const save = async () => {
    if (busy.current || !dirty) return;
    // #667：表单输入校验就地即时提示，不把非法输入记成通知中心待处理故障。
    const issue = validateDnsDraft(draft, engine);
    if (issue) {
      setValidation(issue);
      return;
    }
    setValidation(null);
    busy.current = true;
    setSaving(true);
    onBusyChange?.(true);
    try {
      // One backend transaction owns validation, runtime apply, persistence and rollback.
      await ipc.setDnsSettings(draft);
      if (mounted.current) {
        setSaved(draft);
        onSaved?.();
      }
      void notify.resolve("dns-settings");
    } catch (error) {
      // The committed settings remain unchanged; keep this draft available to correct/retry.
      notify.error(error, "dns-settings");
    } finally {
      busy.current = false;
      onBusyChange?.(false);
      if (mounted.current) setSaving(false);
    }
  };

  return (
    <div className="cb-dns-card">
      <fieldset
        className="cb-dns-fields"
        disabled={!saved || !engine || saving}
        aria-busy={saving || (!saved && !failed)}
      >
        <ControlRow label={t("dns.mode")} hint={t("dns.modeHint")}>
          <SegmentedControl
            label={t("dns.mode")}
            value={mode}
            onChange={setMode}
            options={[
              { value: "inherit", label: t("dns.modeInherit") },
              { value: "custom", label: t("dns.modeCustom") },
            ]}
          />
        </ControlRow>
        {mode === "custom" && (
          <>
            <ControlRow label={t("dns.proxy")} hint={t("dns.proxyHint")}>
              <Input
                value={proxy}
                onChange={(e) => setProxy(e.target.value)}
                placeholder={t("dns.upstreamPlaceholder")}
                aria-invalid={validation?.field === "proxy" || validation?.field === "form"}
                aria-describedby={
                  validation?.field === "proxy" || validation?.field === "form"
                    ? "dns-validation-error"
                    : undefined
                }
                spellCheck={false}
              />
            </ControlRow>
            <ControlRow
              label={t("dns.direct")}
              hint={t(engine === "singbox" ? "dns.directSingboxHint" : "dns.directHint")}
            >
              <Input
                value={direct}
                onChange={(e) => setDirect(e.target.value)}
                placeholder={t("dns.upstreamPlaceholder")}
                aria-invalid={validation?.field === "direct" || validation?.field === "form"}
                aria-describedby={
                  validation?.field === "direct" || validation?.field === "form"
                    ? "dns-validation-error"
                    : undefined
                }
                spellCheck={false}
              />
            </ControlRow>
            <ControlRow
              label={t("dns.bootstrap")}
              hint={t(engine === "singbox" ? "dns.bootstrapSingboxHint" : "dns.bootstrapHint")}
            >
              <Input
                value={bootstrap}
                onChange={(e) => setBootstrap(e.target.value)}
                placeholder={t("dns.upstreamPlaceholder")}
                disabled={isBootstrapDisabled(engine, bootstrap)}
                aria-invalid={validation?.field === "bootstrap"}
                aria-describedby={
                  validation?.field === "bootstrap" ? "dns-validation-error" : undefined
                }
                spellCheck={false}
              />
            </ControlRow>
            <p className="cb-setting-hint">
              {t(engine === "singbox" ? "dns.noteSingbox" : "dns.noteMihomo")}
            </p>
            <p className="cb-setting-hint">{t("dns.noteIpv6")}</p>
          </>
        )}
        {validation && (
          <p id="dns-validation-error" className="cb-field-error" role="alert">
            {lookup(validation.key)}
          </p>
        )}
        {saved && (
          <div className="cb-dns-actions">
            <Button
              size="small"
              variant="primary"
              loading={saving}
              disabled={!dirty}
              onClick={() => void save()}
            >
              {t("dns.save")}
            </Button>
          </div>
        )}
      </fieldset>
      {failed && (
        <div className="cb-dns-actions" role="status">
          <span className="cb-setting-hint">{t("dns.loadFailed")}</span>
          <Button size="small" onClick={() => void load()}>
            {t("dns.retry")}
          </Button>
        </div>
      )}
    </div>
  );
}
