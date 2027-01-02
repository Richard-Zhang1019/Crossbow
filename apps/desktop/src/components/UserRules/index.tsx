import { IconAction } from "@/components/IconAction";
import { useCallback, useEffect, useId, useRef, useState } from "react";
import { ipc, type UserRule, type UserRuleStatus } from "@/services/ipc";
import { useT } from "@/i18n/i18n";
import { ruleCandidate } from "@/lib/ruleCandidate";
import { useDesktopState } from "@/state/DesktopStateProvider";
import {
  closeDraftBaseline,
  createDraftBaselineState,
  dismissStaleWarning,
  openDraftBaseline,
  reconcileBackgroundSnapshot,
  reconcileFailedSave,
  type DraftBaselineState,
} from "@/lib/draftBaseline";
import { notify } from "@/notifications/service";
import { EmptyState } from "@/components/EmptyState";
import { Button, ButtonBase } from "@/components/Button";
import { Input, Switch } from "@/components/Controls";
import Modal from "@/components/Modal";
import PopoverPanel from "@/components/PopoverPanel";
import Select from "@/components/Select";
import { useScrollFade } from "@/hooks/useScrollFade";
import "../ProcessRules/ProcessRules.css";
import "./UserRules.css";
export default function UserRules({ preset }: { preset?: string }) {
  const t = useT(),
    targetLabelId = `${useId()}-target`,
    { subscribeProfileSwitched, subscribeProfileUpdated, subscribeEngineChanged } =
      useDesktopState(),
    alive = useRef(false),
    revision = useRef(0),
    pending = useRef(false),
    openDraftId = useRef<string | null>(null),
    latestStatus = useRef<UserRuleStatus | null>(null),
    baselineRef = useRef<DraftBaselineState<UserRule>>(createDraftBaselineState());
  const [status, setStatus] = useState<UserRuleStatus | null>(null),
    [baselineView, setBaselineView] =
      useState<DraftBaselineState<UserRule>>(createDraftBaselineState),
    [failed, setFailed] = useState(false),
    [busy, setBusy] = useState(false),
    [draft, setDraft] = useState<UserRule | null>(null);
  const updateBaseline = useCallback((next: DraftBaselineState<UserRule>) => {
    baselineRef.current = next;
    setBaselineView(next);
  }, []);
  // Keep background refreshes from overwriting the open draft's optimistic-lock baseline (#985).
  const load = useCallback(
    async (failedDraftId?: string) => {
      const seq = ++revision.current;
      try {
        const next = await ipc.userRules();
        if (alive.current && seq === revision.current) {
          latestStatus.current = next;
          setStatus(next);
          setFailed(false);
          void notify.resolve("user-rules-read");
          const snapshot = { items: next.rules };
          const reconciled =
            failedDraftId !== undefined && failedDraftId === openDraftId.current
              ? reconcileFailedSave(baselineRef.current, snapshot, failedDraftId)
              : reconcileBackgroundSnapshot(baselineRef.current, snapshot);
          updateBaseline(reconciled.state);
          if (reconciled.shouldNotify) {
            void notify.publish({
              kind: "warning",
              code: "draft.stale",
              titleKey: "ur.title",
              source: "user-rules-stale",
              operationId: "user-rules-stale",
              dedupeKey: "user-rules-stale",
            });
          } else if (!reconciled.state.stale) {
            void notify.resolve("user-rules-stale");
          }
        }
      } catch (e) {
        if (alive.current && seq === revision.current) {
          setFailed(true);
          notify.error(e, "user-rules-read");
        }
      }
    },
    [updateBaseline],
  );
  useEffect(() => {
    alive.current = true;
    void load();
    const off = [
      subscribeProfileSwitched(() => void load()),
      subscribeProfileUpdated(() => void load()),
      subscribeEngineChanged(() => void load()),
    ];
    return () => {
      alive.current = false;
      revision.current++;
      for (const cleanup of off) cleanup();
    };
  }, [load, subscribeProfileSwitched, subscribeProfileUpdated, subscribeEngineChanged]);
  const openDraft = useCallback(
    (rule: UserRule, source: UserRuleStatus | null) => {
      openDraftId.current = rule.id;
      updateBaseline(openDraftBaseline(source ? { items: source.rules } : null));
      void notify.resolve("user-rules-stale");
      setDraft(rule);
      if (source !== latestStatus.current) void load();
    },
    [load, updateBaseline],
  );
  const closeDraft = () => {
    openDraftId.current = null;
    setDraft(null);
    updateBaseline(closeDraftBaseline());
    void notify.resolve("user-rules-stale");
  };
  const discardAndReload = () => {
    closeDraft();
    void load();
  };
  useEffect(() => {
    if (preset)
      openDraft(
        {
          id: crypto.randomUUID(),
          ...ruleCandidate(preset),
          target: "DIRECT",
          enabled: true,
        },
        latestStatus.current,
      );
  }, [preset, openDraft]);
  const change = async (rules: UserRule[], expected: UserRule[], draftId?: string) => {
    if (!status || pending.current || failed) return;
    pending.current = true;
    setBusy(true);
    // 开关、上下移、增删改的结果都直接体现在列表里：成功不弹浮层，失败才报告。
    try {
      const result = await notify.run(
        "user-rules-save",
        "",
        () => ipc.setUserRules(expected, rules),
        undefined,
        { feedback: "error-only", titleKey: "ur.title" },
      );
      if (alive.current) {
        if (result.ok && draftId === openDraftId.current) closeDraft();
        await load(result.ok ? undefined : draftId);
      }
    } finally {
      pending.current = false;
      if (alive.current) setBusy(false);
    }
  };
  const saveDraft = (rule: UserRule, remove = false) => {
    const expected = baselineRef.current.baseline?.items;
    if (!expected) return;
    const rules = remove
      ? expected.filter((item) => item.id !== rule.id)
      : expected.some((item) => item.id === rule.id)
        ? expected.map((item) => (item.id === rule.id ? rule : item))
        : [...expected, rule];
    void change(rules, expected, rule.id);
  };
  const move = (index: number, offset: number) => {
    if (!status) return;
    const rules = [...status.rules];
    [rules[index], rules[index + offset]] = [rules[index + offset], rules[index]];
    void change(rules, status.rules);
  };
  const policy = (value: string) =>
    value === "DIRECT" ? t("pr.direct") : value === "REJECT" ? t("pr.reject") : value;
  const tableScrollRef = useScrollFade<HTMLDivElement>();
  return (
    <section className="cb-process-rules" aria-label={t("ur.title")}>
      <div className="cb-process-toolbar">
        <span className="cb-process-count">
          {t("ur.title")} <span>{status?.rules.length ?? "—"}</span>
        </span>
        <Button
          variant="primary"
          disabled={!status || busy || failed}
          onClick={() =>
            openDraft(
              {
                id: crypto.randomUUID(),
                kind: "DOMAIN",
                value: "",
                target: "DIRECT",
                enabled: true,
              },
              status,
            )
          }
        >
          {t("pr.add")}
        </Button>
      </div>

      <p className="cb-process-footnote">{t("ur.priority")}</p>
      {failed ? (
        <Button onClick={() => void load()}>{t("home.retryState")}</Button>
      ) : !status ? (
        <p role="status">{t("workflow.loading")}</p>
      ) : status.rules.length === 0 ? (
        <EmptyState variant="card" description={t("ur.empty")} />
      ) : (
        <div className="cb-card cb-process-table cb-scroll-fade" ref={tableScrollRef}>
          <table className="cb-data-table cb-user-data-table" aria-label={t("ur.title")}>
            <colgroup>
              <col className="cb-user-col-match" />
              <col className="cb-user-col-target" />
              <col className="cb-user-col-actions" />
            </colgroup>
            <thead className="cb-table-heading">
              <tr className="cb-th">
                <th scope="col">{t("ur.match")}</th>
                <th scope="col">{t("pr.targetLabel")}</th>
                <th scope="col">{t("pr.actions")}</th>
              </tr>
            </thead>
            <tbody>
              {status.rules.map((rule, index) => (
                <tr className="cb-process-row cb-user-row" key={rule.id}>
                  <td className="cb-process-identity">
                    <small>
                      {index + 1} · {rule.kind.replaceAll("_", "-")}
                    </small>
                    {rule.value}
                    {status.overlaps?.some(([i]) => i === index) && (
                      <small className="cb-rule-warning">{t("ur.overlap")}</small>
                    )}
                  </td>
                  <td>
                    <div className="cb-process-route">
                      <span className="cb-process-destination" title={rule.target}>
                        {policy(rule.target)}
                      </span>
                      {!status.targets.includes(rule.target) && (
                        <small className="cb-rule-warning">{t("pr.unavailable")}</small>
                      )}
                    </div>
                  </td>
                  <td>
                    <div className="cb-process-actions">
                      <Switch
                        size="compact"
                        aria-label={`${t("rs.enabled")} ${rule.value}`}
                        checked={rule.enabled}
                        disabled={busy}
                        onChange={(enabled) =>
                          void change(
                            status.rules.map((r) => (r.id === rule.id ? { ...r, enabled } : r)),
                            status.rules,
                          )
                        }
                      />
                      <IconAction
                        icon="edit"
                        label={t("pr.edit")}
                        size="small"
                        disabled={busy}
                        onClick={() => openDraft({ ...rule }, status)}
                      />
                      <PopoverPanel
                        label={`${t("pr.actions")} ${rule.value}`}
                        className="cb-row-menu-panel"
                        trigger={
                          <ButtonBase className="cb-row-actions-trigger" disabled={busy}>
                            ⋯
                          </ButtonBase>
                        }
                      >
                        {(close) => (
                          <div className="cb-row-menu">
                            <ButtonBase
                              className="cb-row-menu-item"
                              disabled={busy || index === 0}
                              onClick={() => {
                                close();
                                move(index, -1);
                              }}
                            >
                              {t("ur.up")}
                            </ButtonBase>
                            <ButtonBase
                              className="cb-row-menu-item"
                              disabled={busy || index === status.rules.length - 1}
                              onClick={() => {
                                close();
                                move(index, 1);
                              }}
                            >
                              {t("ur.down")}
                            </ButtonBase>
                            <ButtonBase
                              className="cb-row-menu-item cb-row-menu-item-danger"
                              disabled={busy}
                              onClick={() => {
                                close();
                                void change(
                                  status.rules.filter((r) => r.id !== rule.id),
                                  status.rules,
                                );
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
      <p className="cb-process-footnote">{t("ur.explain")}</p>
      {draft && (
        <Modal
          open
          footer={
            <div className="cb-process-form-actions">
              {(baselineView.baseline?.items ?? status?.rules ?? []).some(
                (r) => r.id === draft.id,
              ) && (
                <Button
                  tone="danger"
                  disabled={busy || failed}
                  onClick={() => saveDraft(draft, true)}
                >
                  {t("pr.remove")}
                </Button>
              )}
              <Button disabled={busy} onClick={closeDraft}>
                {t("pr.cancel")}
              </Button>
              <Button
                type="submit"
                form="cb-form-userrules"
                variant="primary"
                loading={busy}
                disabled={
                  busy ||
                  !status ||
                  failed ||
                  !draft.value.trim() ||
                  !status.targets.includes(draft.target)
                }
              >
                {t("pr.save")}
              </Button>
            </div>
          }
          closeDisabled={busy}
          title={t("ur.title")}
          onCancel={() => {
            if (!pending.current) closeDraft();
          }}
        >
          <form
            id="cb-form-userrules"
            className="cb-process-form"
            onSubmit={(e) => {
              e.preventDefault();
              if (draft.value.trim() && status?.targets.includes(draft.target)) saveDraft(draft);
            }}
          >
            {baselineView.stale && !baselineView.staleDismissed && (
              <div className="cb-draft-stale" role="status">
                <strong>{t("draft.staleTitle")}</strong>
                <p>{t("draft.staleBody")}</p>
                <div className="cb-draft-stale-actions">
                  <Button size="small" disabled={busy} onClick={discardAndReload}>
                    {t("draft.discardReload")}
                  </Button>
                  <Button
                    size="small"
                    disabled={busy}
                    onClick={() => updateBaseline(dismissStaleWarning(baselineRef.current))}
                  >
                    {t("draft.continueEditing")}
                  </Button>
                </div>
              </div>
            )}
            <div className="cb-process-field">
              <label htmlFor="cb-user-rule-value">{t("ur.match")}</label>
              <Select
                label={t("ur.match")}
                value={draft.kind}
                disabled={busy}
                options={["DOMAIN", "DOMAIN_SUFFIX", "IP_CIDR"].map((value) => ({
                  value,
                  label: value.replaceAll("_", "-"),
                }))}
                onChange={(kind) => setDraft({ ...draft, kind: kind as UserRule["kind"] })}
              />
              <Input
                id="cb-user-rule-value"
                autoFocus
                value={draft.value}
                disabled={busy}
                maxLength={253}
                placeholder="example.com / 192.0.2.0/24 / 2001:db8::/64"
                onChange={(e) => setDraft({ ...draft, value: e.target.value })}
              />
            </div>
            <div className="cb-process-field">
              <span id={targetLabelId} className="cb-field-label">
                {t("pr.targetLabel")}
              </span>
              <Select
                label={t("pr.targetLabel")}
                aria-labelledby={targetLabelId}
                value={draft.target}
                disabled={busy}
                options={(status?.targets ?? []).map((value) => ({
                  value,
                  label: policy(value),
                }))}
                onChange={(target) => setDraft({ ...draft, target })}
              />
            </div>
            <p className="cb-control-note">{t("ur.editor")}</p>
          </form>
        </Modal>
      )}
    </section>
  );
}
