import { ButtonBase } from "@/components/Button";
import { Icon } from "@/components/Icon";
import { useT } from "@/i18n/i18n";
import { fmtBytes } from "@/lib/format";
import type { CoreState } from "@/services/ipc";

export function RateValue({ bytes }: { bytes: number }) {
  const [value, unit] = fmtBytes(bytes).split(" ");
  return (
    <p>
      <b>{value}</b>
      <small>{unit}/s</small>
    </p>
  );
}

/** 概览侧栏实时速率卡：当前上下行速率、会话累计与快捷跳转。 */
export function HomeRateCard({
  coreState,
  rateStateLabel,
  latest,
  totals,
  connCount,
  onNavigate,
}: {
  coreState: CoreState;
  rateStateLabel: string;
  latest: { up: number; down: number } | undefined;
  totals: { up: number | null; down: number | null };
  connCount: number | null;
  onNavigate: (page: string) => void;
}) {
  const t = useT();
  return (
    <section className="cb-rate-card" aria-label={t("home.rate")}>
      <div className="cb-home-card-title">
        <h3>{t("home.rate")}</h3>
        <span className="cb-rate-state">
          <i
            className={`cb-dot ${coreState === "Crashed" ? "bad" : coreState === "Running" ? "ok" : "idle"}`}
          />
          {rateStateLabel}
        </span>
      </div>
      <div className="cb-rate-pair">
        <div className="cb-rate-tile">
          <span className="cb-rate-label">
            <i className="cb-rate-swatch down" aria-hidden="true" />
            {t("studio.download")}
          </span>
          <RateValue bytes={latest?.down ?? 0} />
        </div>
        <div className="cb-rate-tile">
          <span className="cb-rate-label">
            <i className="cb-rate-swatch up" aria-hidden="true" />
            {t("studio.upload")}
          </span>
          <RateValue bytes={latest?.up ?? 0} />
        </div>
      </div>
      <div className="cb-rate-foot">
        <div className="cb-session-strip" title={t("home.coreTotalsHint")}>
          <div>
            <span>{t("home.coreTotalDown")}</span>
            <b>{totals.down === null ? "—" : fmtBytes(totals.down)}</b>
          </div>
          <div>
            <span>{t("home.coreTotalUp")}</span>
            <b>{totals.up === null ? "—" : fmtBytes(totals.up)}</b>
          </div>
          <div>
            <span>{t("home.connections")}</span>
            <b>{connCount?.toLocaleString() ?? "—"}</b>
          </div>
        </div>
        <div className="cb-rate-links">
          <ButtonBase className="cb-rate-link" onClick={() => onNavigate("stats")}>
            <span>{t("home.quickStats")}</span>
            <Icon name="arrow-right" size={13} />
          </ButtonBase>
          <ButtonBase className="cb-rate-link" onClick={() => onNavigate("diagnostics")}>
            <span>{t("home.quickDiagnostics")}</span>
            <Icon name="arrow-right" size={13} />
          </ButtonBase>
        </div>
      </div>
    </section>
  );
}
