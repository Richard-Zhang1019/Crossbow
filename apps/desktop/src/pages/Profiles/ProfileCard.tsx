import { IconAction } from "@/components/IconAction";
import { Input, Switch } from "@/components/Controls";
import { Button } from "@/components/Button";
import { useId, useRef, useState } from "react";
import type { Profile, ProfileStatus } from "@/services/ipc";
import Select from "@/components/Select";
import { useT } from "@/i18n/i18n";
import { useClipboardFeedback } from "@/hooks/useClipboardFeedback";
import { fmtBytes } from "@/lib/format";
import { buildAutoUpdateOptions } from "./profileSnapshot";

export function fmtTime(
  ts: number | null | undefined,
  t: (
    k: "profiles.justNow" | "profiles.minAgo" | "profiles.hourAgo",
    p?: Record<string, number>,
  ) => string,
): string {
  if (!ts) return "—";
  const diff = Date.now() / 1000 - ts;
  if (diff < 60) return t("profiles.justNow");
  if (diff < 3600) return t("profiles.minAgo", { n: Math.floor(diff / 60) });
  if (diff < 86400) return t("profiles.hourAgo", { n: Math.floor(diff / 3600) });
  return new Date(ts * 1000).toLocaleDateString();
}

export function ProfileCard({
  profile,
  status,
  active,
  busy,
  onUpdate,
  onActivate,
  onRemove,
  onSetInterval,
  onSetTrustInbounds,
  onRename,
}: {
  profile: Profile;
  status?: ProfileStatus;
  active: boolean;
  busy: boolean;
  onUpdate: () => void;
  onActivate: () => void;
  onRemove: () => void;
  onSetInterval: (min: number) => void;
  onSetTrustInbounds: (trust: boolean) => void;
  onRename: (name: string) => void;
}) {
  const t = useT();
  const trustLabelId = useId();
  const trustHintId = useId();
  const [editing, setEditing] = useState(false);
  const cancelRename = useRef(false);
  const [nameDraft, setNameDraft] = useState(profile.name);
  const { copied, copy } = useClipboardFeedback<string>("profile-url-copy");
  const traffic = profile.traffic;
  const used = traffic ? traffic.upload + traffic.download : 0;
  const pct = traffic && traffic.total > 0 ? Math.min(100, (used / traffic.total) * 100) : 0;

  return (
    <section className="cb-profile-card">
      <div className="cb-profile-card-head">
        <div className="cb-profile-title-wrap">
          <div className="cb-profile-title-row">
            {editing ? (
              <Input
                autoFocus
                aria-label={t("profiles.rename")}
                value={nameDraft}
                onChange={(e) => setNameDraft(e.target.value)}
                onBlur={() => {
                  setEditing(false);
                  if (cancelRename.current) {
                    cancelRename.current = false;
                    return;
                  }
                  if (nameDraft.trim() && nameDraft !== profile.name) onRename(nameDraft.trim());
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") e.currentTarget.blur();
                  if (e.key === "Escape") {
                    cancelRename.current = true;
                    setNameDraft(profile.name);
                    setEditing(false);
                  }
                }}
              />
            ) : (
              <h2 className="cb-selectable">{profile.name}</h2>
            )}
            <IconAction
              icon="edit"
              label={t("profiles.rename")}
              disabled={busy}
              onClick={() => {
                cancelRename.current = false;
                setNameDraft(profile.name);
                setEditing(true);
              }}
            />
            {active && <span className="cb-badge">{t("profiles.inUse")}</span>}
          </div>
          <p className="cb-profile-subtitle">
            {profile.kind === "remote" ? t("profiles.remote") : t("profiles.local")}
            {" · "}
            {t("profiles.updatedAt", { time: fmtTime(profile.last_updated, t) })}
            {profile.override_ids.length > 0
              ? ` · ${t(
                  profile.override_ids.length === 1
                    ? "profiles.overrideCountOne"
                    : "profiles.overrideCount",
                  { n: profile.override_ids.length },
                )}`
              : ""}
          </p>
        </div>
        <div className="cb-profile-head-actions">
          {profile.kind === "remote" && (
            <Button disabled={busy} onClick={onUpdate}>
              {t("profiles.update")}
            </Button>
          )}
          {!active && (
            <Button variant="primary" disabled={busy} onClick={onActivate}>
              {t("profiles.setActive")}
            </Button>
          )}
        </div>
      </div>

      {(profile.url || (traffic && traffic.total > 0)) && (
        <div className="cb-profile-section">
          <h3>{t("profiles.basicInfo")}</h3>
          <div className="cb-profile-section-card">
            {profile.url && (
              <div className="cb-profile-kv-row">
                <div className="cb-profile-kv-copy">
                  <b>{t("profiles.sourceUrl")}</b>
                  <p className="cb-mono cb-selectable" title={profile.url}>
                    {profile.url}
                  </p>
                </div>
                <Button
                  size="small"
                  onClick={() => {
                    if (profile.url) void copy("url", () => profile.url!);
                  }}
                >
                  {copied === "url" ? t("workflow.copied") : t("profiles.copyUrl")}
                </Button>
              </div>
            )}
            {traffic && traffic.total > 0 && (
              <div className="cb-profile-kv-row cb-profile-quota-row">
                <div className="cb-profile-kv-copy">
                  <div className="cb-profile-quota-top">
                    <b>{t("profiles.quota")}</b>
                    <span>{Math.round(pct)}%</span>
                  </div>
                  <p>
                    {t("profiles.quotaUsage", {
                      used: fmtBytes(used),
                      total: fmtBytes(traffic.total),
                    })}
                  </p>
                  <span
                    className="cb-profile-quota-track cb-profile-quota-track-lg"
                    aria-hidden="true"
                  >
                    <span style={{ width: `${pct}%` }} />
                  </span>
                </div>
              </div>
            )}
          </div>
        </div>
      )}

      {profile.kind === "remote" && (
        <div className="cb-profile-section">
          <h3>{t("profiles.syncPolicy")}</h3>
          <div className="cb-profile-section-card">
            <div className="cb-profile-kv-row">
              <div className="cb-profile-kv-copy">
                <b>{t("profiles.autoUpdate")}</b>
                <p>{t("profiles.autoUpdateHint")}</p>
              </div>
              <Select
                label={t("profiles.autoUpdate")}
                value={profile.update_interval_min}
                options={buildAutoUpdateOptions(profile.update_interval_min, {
                  off: t("profiles.autoOff"),
                  hours: (n) => t("profiles.autoH", { n }),
                  minutes: (n) => t("profiles.autoMin", { n }),
                })}
                onChange={(value) => onSetInterval(Number(value))}
              />
            </div>
            <div className="cb-profile-kv-row">
              <div className="cb-profile-kv-copy">
                <b>{t("profiles.lastSuccess")}</b>
                <p>
                  {status?.last_success
                    ? new Date(status.last_success * 1000).toLocaleString()
                    : "—"}
                  {" · "}
                  {status?.changes
                    ? t("profiles.changeCounts", status.changes)
                    : t("profiles.changesUnknown")}
                </p>
                <p>
                  {t(status?.retry ? "profiles.retryAt" : "profiles.nextUpdate")}
                  {": "}
                  {!profile.update_interval_min
                    ? t("profiles.autoDisabled")
                    : !status?.next_update
                      ? t("profiles.due")
                      : status.next_update * 1000 <= Date.now()
                        ? t("profiles.due")
                        : new Date(status.next_update * 1000).toLocaleString()}
                </p>
              </div>
            </div>
          </div>
          {status?.failure && (
            <div className="cb-workflow-callout">
              <h3>{t("profiles.previousConfig")}</h3>
              <p className="cb-selectable">{status.failure}</p>
              {status.failure_at && (
                <small>{new Date(status.failure_at * 1000).toLocaleString()}</small>
              )}
            </div>
          )}
        </div>
      )}

      {profile.kind === "remote" && (
        <div className="cb-profile-section">
          <h3>{t("profiles.security")}</h3>
          <div className="cb-profile-section-card">
            <div className="cb-profile-kv-row">
              <div className="cb-profile-kv-copy">
                <b id={trustLabelId}>{t("profiles.trustInbounds")}</b>
                <p id={trustHintId}>{t("profiles.trustInboundsHint")}</p>
              </div>
              <Switch
                checked={Boolean(profile.trust_inbounds)}
                disabled={busy}
                aria-labelledby={trustLabelId}
                aria-describedby={trustHintId}
                onChange={onSetTrustInbounds}
              />
            </div>
          </div>
        </div>
      )}

      <div className="cb-profile-section">
        <h3>{t("profiles.dangerZone")}</h3>
        <div className="cb-profile-section-card">
          <div className="cb-profile-kv-row">
            <div className="cb-profile-kv-copy">
              <b>{t("profiles.remove")}</b>
              <p>{t("profiles.removeHint")}</p>
            </div>
            <Button tone="danger" disabled={busy} onClick={onRemove}>
              {t("profiles.remove")}
            </Button>
          </div>
        </div>
      </div>
    </section>
  );
}
