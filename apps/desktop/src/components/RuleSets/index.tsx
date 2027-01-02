import { useCallback, useEffect, useId, useRef, useState } from "react";
import { EmptyState } from "@/components/EmptyState";
import { Button, ButtonBase } from "@/components/Button";
import { Input, Switch } from "@/components/Controls";
import { IconAction } from "@/components/IconAction";
import Modal from "@/components/Modal";
import Select from "@/components/Select";
import PopoverPanel from "@/components/PopoverPanel";
import { useScrollFade } from "@/hooks/useScrollFade";
import { subscriptionCleanup } from "@/lib/unlisten";
import { notify } from "@/notifications/service";
import { useT } from "@/i18n/i18n";
import { useDesktopState } from "@/state/DesktopStateProvider";
import { ipc, type RuleSetDraft, type RuleSetsStatus } from "@/services/ipc";
import "./RuleSets.css";
export default function RuleSets() {
  const t = useT();
  const fieldId = useId();
  const nameId = `${fieldId}-name`;
  const urlId = `${fieldId}-url`;
  const behaviorLabelId = `${fieldId}-behavior`;
  const intervalLabelId = `${fieldId}-interval`;
  const targetLabelId = `${fieldId}-target`;
  const { subscribeProfileSwitched, subscribeProfileUpdated } = useDesktopState();
  const [status, setStatus] = useState<RuleSetsStatus | null>(null);
  const [failed, setFailed] = useState(false);
  const [draft, setDraft] = useState<RuleSetDraft | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const alive = useRef(false),
    revision = useRef(0),
    pending = useRef(false);
  const load = useCallback(async () => {
    const request = ++revision.current;
    try {
      const next = await ipc.ruleSets();
      if (alive.current && request === revision.current) {
        setStatus(next);
        setFailed(false);
        void notify.resolve("rulesets-read");
      }
    } catch (e) {
      if (alive.current && request === revision.current) {
        setFailed(true);
        notify.error(e, "rulesets-read");
      }
    }
  }, []);
  useEffect(() => {
    alive.current = true;
    void load();
    const off = [
      subscriptionCleanup(ipc.onRuleSetsUpdated(() => void load())),
      subscribeProfileSwitched(() => void load()),
      subscribeProfileUpdated(() => void load()),
    ];
    return () => {
      alive.current = false;
      ++revision.current;
      for (const cleanup of off) cleanup();
    };
  }, [load, subscribeProfileSwitched, subscribeProfileUpdated]);
  const run = async (key: string, task: () => Promise<void>, close = false) => {
    if (pending.current) return;
    pending.current = true;
    setBusy(key);
    try {
      const result = await notify.run(`ruleset-${key}`, "", task, undefined, {
        feedback: "error-only",
        titleKey: "rs.title",
      });
      if (alive.current) {
        if (result.ok && close) setDraft(null);
        await load();
      }
    } finally {
      pending.current = false;
      if (alive.current) setBusy(null);
    }
  };
  const change = (id: string, action: "enable" | "disable" | "up" | "down" | "remove") =>
    void run(`${action}-${id}`, () => ipc.changeRuleSet(id, action));
  const host = (url: string) => {
    try {
      return new URL(url).hostname;
    } catch {
      return "—";
    }
  };
  const tableScrollRef = useScrollFade<HTMLDivElement>();
  return (
    <section className="cb-rulesets" aria-label={t("rs.title")}>
      <div className="cb-rulesets-toolbar">
        <span>
          {t("rs.title")} <span className="cb-control-note">{status?.sets.length ?? "—"}</span>
        </span>
        <Button
          variant="primary"
          disabled={!status || failed || busy !== null}
          onClick={() =>
            setDraft({
              id: null,
              name: "",
              url: "",
              behavior: "domain",
              target: status?.targets.find((v) => v !== "DIRECT" && v !== "REJECT") ?? "DIRECT",
              interval_secs: 86400,
            })
          }
        >
          {t("rs.add")}
        </Button>
      </div>
      {failed ? (
        <EmptyState
          variant="card"
          description={t("rs.loadFailed")}
          action={<Button onClick={() => void load()}>{t("home.retryState")}</Button>}
        />
      ) : !status ? (
        <p role="status">{t("workflow.loading")}</p>
      ) : status.sets.length === 0 ? (
        <EmptyState
          variant="card"
          headingLevel={3}
          title={t("rs.emptyTitle")}
          description={t("rs.emptyHint")}
        />
      ) : (
        <div className="cb-card cb-rulesets-table cb-scroll-fade" ref={tableScrollRef}>
          <table className="cb-data-table cb-rulesets-data-table" aria-label={t("rs.title")}>
            <colgroup>
              <col className="cb-rulesets-col-name" />
              <col className="cb-rulesets-col-policy" />
              <col className="cb-rulesets-col-cache" />
              <col className="cb-rulesets-col-actions" />
            </colgroup>
            <thead className="cb-table-heading">
              <tr className="cb-th">
                <th scope="col">{t("rs.name")}</th>
                <th scope="col">{t("pr.targetLabel")}</th>
                <th scope="col">{t("rs.cache")}</th>
                <th scope="col">{t("pr.actions")}</th>
              </tr>
            </thead>
            <tbody>
              {status.sets.map((set, index) => (
                <tr className="cb-rulesets-row" key={set.id}>
                  <td>
                    <div className="cb-rulesets-identity">
                      <strong title={set.name}>{set.name}</strong>
                      <span>
                        {host(set.url)} · {set.behavior}
                      </span>
                    </div>
                  </td>
                  <td>
                    <div className="cb-rulesets-policy">
                      <span title={set.target}>
                        {set.target === "DIRECT"
                          ? t("pr.direct")
                          : set.target === "REJECT"
                            ? t("pr.reject")
                            : set.target}
                      </span>
                      {!status.targets.includes(set.target) && (
                        <small className="cb-rule-warning">{t("rs.unavailable")}</small>
                      )}
                    </div>
                  </td>
                  <td>
                    <div className="cb-rulesets-cache">
                      <span>{t("rs.count", { n: set.count })}</span>
                      <small className={set.last_error ? "cb-rule-warning" : undefined}>
                        {set.last_error
                          ? t("rs.cachedFailure")
                          : new Date(set.updated_at * 1000).toLocaleString(undefined, {
                              month: "numeric",
                              day: "numeric",
                              hour: "2-digit",
                              minute: "2-digit",
                            })}
                      </small>
                    </div>
                  </td>
                  <td>
                    <div className="cb-rulesets-actions">
                      <Switch
                        size="compact"
                        aria-label={`${t("rs.enabled")} ${set.name}`}
                        checked={set.enabled}
                        disabled={busy !== null}
                        onChange={(v) => change(set.id, v ? "enable" : "disable")}
                      />
                      <IconAction
                        icon="edit"
                        label={t("pr.edit")}
                        size="small"
                        disabled={busy !== null}
                        onClick={() =>
                          setDraft({
                            id: set.id,
                            name: set.name,
                            url: set.url,
                            behavior: set.behavior,
                            target: set.target,
                            interval_secs: set.interval_secs,
                          })
                        }
                      />
                      <PopoverPanel
                        label={`${t("pr.actions")} ${set.name}`}
                        className="cb-row-menu-panel"
                        trigger={
                          <ButtonBase className="cb-row-actions-trigger" disabled={busy !== null}>
                            ⋯
                          </ButtonBase>
                        }
                      >
                        {(close) => (
                          <div className="cb-row-menu">
                            <ButtonBase
                              className="cb-row-menu-item"
                              disabled={busy !== null}
                              onClick={() => {
                                close();
                                void run(`update-${set.id}`, () => ipc.updateRuleSet(set.id));
                              }}
                            >
                              {t("rs.update")}
                            </ButtonBase>
                            <ButtonBase
                              className="cb-row-menu-item"
                              disabled={busy !== null || index === 0}
                              onClick={() => {
                                close();
                                change(set.id, "up");
                              }}
                            >
                              {t("rs.up")}
                            </ButtonBase>
                            <ButtonBase
                              className="cb-row-menu-item"
                              disabled={busy !== null || index + 1 === status.sets.length}
                              onClick={() => {
                                close();
                                change(set.id, "down");
                              }}
                            >
                              {t("rs.down")}
                            </ButtonBase>
                            <ButtonBase
                              className="cb-row-menu-item cb-row-menu-item-danger"
                              disabled={busy !== null}
                              onClick={() => {
                                close();
                                change(set.id, "remove");
                              }}
                            >
                              {t("pr.remove")}
                            </ButtonBase>
                          </div>
                        )}
                      </PopoverPanel>
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      <p className="cb-control-note">{t("rs.priority")}</p>
      {draft && (
        <Modal
          open
          footer={
            <div className="cb-rulesets-form-actions">
              <Button disabled={busy !== null} onClick={() => setDraft(null)}>
                {t("pr.cancel")}
              </Button>
              <Button
                type="submit"
                form="cb-form-rulesets"
                variant="primary"
                loading={busy === "save"}
                disabled={
                  busy !== null ||
                  !draft.name.trim() ||
                  !draft.url.trim() ||
                  !status?.targets.includes(draft.target)
                }
              >
                {t("pr.save")}
              </Button>
            </div>
          }
          closeDisabled={busy !== null}
          title={t(draft.id ? "rs.edit" : "rs.add")}
          onCancel={() => {
            if (!pending.current) setDraft(null);
          }}
        >
          <form
            id="cb-form-rulesets"
            className="cb-rulesets-form"
            onSubmit={(e) => {
              e.preventDefault();
              const value = draft;
              void run("save", () => ipc.saveRuleSet(value), true);
            }}
          >
            <div className="cb-rulesets-field">
              <label htmlFor={nameId}>{t("rs.name")}</label>
              <Input
                id={nameId}
                autoFocus
                maxLength={80}
                value={draft.name}
                disabled={busy !== null}
                onChange={(e) => setDraft({ ...draft, name: e.target.value })}
              />
            </div>
            <div className="cb-rulesets-field">
              <label htmlFor={urlId}>{t("rs.url")}</label>
              <Input
                id={urlId}
                type="url"
                placeholder="https://…/rules.yaml"
                value={draft.url}
                disabled={busy !== null}
                onChange={(e) => setDraft({ ...draft, url: e.target.value })}
              />
            </div>
            <div className="cb-rulesets-form-pair">
              <div className="cb-rulesets-field">
                <span id={behaviorLabelId} className="cb-field-label">
                  {t("rs.behavior")}
                </span>
                <Select
                  label={t("rs.behavior")}
                  aria-labelledby={behaviorLabelId}
                  value={draft.behavior}
                  disabled={busy !== null}
                  options={["domain", "ipcidr", "classical"].map((value) => ({
                    value,
                    label: value,
                  }))}
                  onChange={(v) =>
                    setDraft({
                      ...draft,
                      behavior: v as RuleSetDraft["behavior"],
                    })
                  }
                />
              </div>
              <div className="cb-rulesets-field">
                <span id={intervalLabelId} className="cb-field-label">
                  {t("rs.interval")}
                </span>
                <Select
                  label={t("rs.interval")}
                  aria-labelledby={intervalLabelId}
                  value={String(draft.interval_secs)}
                  disabled={busy !== null}
                  options={[...new Set([3600, 21600, 86400, 259200, draft.interval_secs])]
                    .sort((a, b) => a - b)
                    .map((value) => ({
                      value: String(value),
                      label: t("rs.hours", { n: value / 3600 }),
                    }))}
                  onChange={(v) => setDraft({ ...draft, interval_secs: Number(v) })}
                />
              </div>
            </div>
            <div className="cb-rulesets-field">
              <span id={targetLabelId} className="cb-field-label">
                {t("pr.targetLabel")}
              </span>
              <Select
                label={t("pr.targetLabel")}
                aria-labelledby={targetLabelId}
                disabled={busy !== null}
                value={draft.target}
                options={(status?.targets ?? []).map((value) => ({
                  value,
                  label:
                    value === "DIRECT"
                      ? t("pr.direct")
                      : value === "REJECT"
                        ? t("pr.reject")
                        : value,
                }))}
                onChange={(target) => setDraft({ ...draft, target })}
              />
            </div>
            <p className="cb-control-note">{t("rs.formHint")}</p>
          </form>
        </Modal>
      )}
    </section>
  );
}
