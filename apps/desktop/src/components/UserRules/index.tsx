import { IconAction } from "@/components/IconAction";
import { useCallback, useEffect, useRef, useState } from "react";
import { ipc, type UserRule, type UserRuleStatus } from "@/services/ipc";
import { useT } from "@/i18n/i18n";
import { ruleCandidate } from "@/lib/ruleCandidate";
import { subscriptionCleanup } from "@/lib/unlisten";
import {
  closeDraftBaseline,
  createDraftBaselineState,
  dismissStaleWarning,
  openDraftBaseline,
  reconcileBackgroundSnapshot,
  syncDraftBaseline,
  type DraftBaselineState,
} from "@/lib/draftBaseline";
import { notify } from "@/notifications/service";
import { EmptyState } from "@/components/EmptyState";
import { Button } from "@/components/Button";
import { Input } from "@/components/Controls";
import Modal from "@/components/Modal";
import Select from "@/components/Select";
import "../ProcessRules/ProcessRules.css";
import "./UserRules.css";
export default function UserRules({ preset }: { preset?: string }) {
  const t = useT(),
    alive = useRef(false),
    revision = useRef(0),
    pending = useRef(false),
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
    async (options?: { syncBaseline?: boolean }) => {
      const seq = ++revision.current;
      try {
        const next = await ipc.userRules();
        if (alive.current && seq === revision.current) {
          latestStatus.current = next;
          setStatus(next);
          setFailed(false);
          void notify.resolve("user-rules-read");
          if (options?.syncBaseline) {
            updateBaseline(syncDraftBaseline(baselineRef.current, { items: next.rules }));
            void notify.resolve("user-rules-stale");
          } else {
            const reconciled = reconcileBackgroundSnapshot(baselineRef.current, {
              items: next.rules,
            });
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
    void load(); // 注册失败在注册当下就处理：卸载时才挂 catch 的话，组件还挂着的那段时间里是未处理的 rejection。
    const off = [
      ipc.onProfileSwitched(() => void load()),
      ipc.onProfileUpdated(() => void load()),
      ipc.onEngineChanged(() => void load()),
    ].map((p) =>
      subscriptionCleanup(p, (e) => {
        if (alive.current) notify.error(e, "user-rules-listener");
      }),
    );
    return () => {
      alive.current = false;
      revision.current++;
      for (const cleanup of off) cleanup();
    };
  }, [load]);
  const openDraft = useCallback(
    (rule: UserRule) => {
      const current = latestStatus.current;
      updateBaseline(openDraftBaseline(current ? { items: current.rules } : null));
      void notify.resolve("user-rules-stale");
      setDraft(rule);
    },
    [updateBaseline],
  );
  const closeDraft = () => {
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
      openDraft({
        id: crypto.randomUUID(),
        ...ruleCandidate(preset),
        target: "DIRECT",
        enabled: true,
      });
  }, [preset, openDraft]);
  const change = async (rules: UserRule[], expected = latestStatus.current?.rules) => {
    if (!status || !expected || pending.current || failed) return;
    pending.current = true;
    setBusy(true);
    let saved = false;
    // 开关、上下移、增删改的结果都直接体现在列表里：成功不弹浮层，失败才报告。
    try {
      const result = await notify.run(
        "user-rules-save",
        "",
        () => ipc.setUserRules(expected, rules),
        undefined,
        { feedback: "error-only", titleKey: "ur.title" },
      );
      saved = alive.current && result.ok;
      if (saved) closeDraft();
    } finally {
      pending.current = false;
      if (alive.current) setBusy(false);
    }
    // A rejected save is usually a stale list (another writer or a refresh landed
    // mid-edit). Reload and explicitly sync the baseline so the preserved draft can retry (#951).
    if (alive.current) await load(saved ? undefined : { syncBaseline: true });
  };
  const move = (index: number, offset: number) => {
    if (!status) return;
    const rules = [...status.rules];
    [rules[index], rules[index + offset]] = [rules[index + offset], rules[index]];
    void change(rules);
  };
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
            openDraft({
              id: crypto.randomUUID(),
              kind: "DOMAIN",
              value: "",
              target: "DIRECT",
              enabled: true,
            })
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
        <div className="cb-card cb-process-table" role="table" aria-label={t("ur.title")}>
          <div className="cb-table-heading" role="rowgroup">
            <div className="cb-th cb-table-row cb-user-row" role="row">
              <span role="columnheader">{t("ur.match")}</span>
              <span role="columnheader">{t("pr.targetLabel")}</span>
              <span role="columnheader">{t("pr.actions")}</span>
            </div>
          </div>
          <div role="rowgroup">
            {status.rules.map((rule, index) => (
              <div className="cb-table-row cb-process-row cb-user-row" role="row" key={rule.id}>
                <div className="cb-process-identity" role="cell">
                  <small>
                    {index + 1} · {rule.kind.replaceAll("_", "-")}
                  </small>
                  {rule.value}
                  {status.overlaps?.some(([i]) => i === index) && <small>{t("ur.overlap")}</small>}
                </div>
                <div className="cb-process-route" role="cell">
                  {rule.target}
                  {!status.targets.includes(rule.target) && <small>{t("pr.unavailable")}</small>}
                </div>
                <div className="cb-process-actions" role="cell">
                  <IconAction
                    icon="arrow-up"
                    disabled={busy || index === 0}
                    label={t("ur.up")}
                    onClick={() => move(index, -1)}
                  />
                  <IconAction
                    icon="arrow-down"
                    disabled={busy || index === status.rules.length - 1}
                    label={t("ur.down")}
                    onClick={() => move(index, 1)}
                  />
                  <Button
                    size="small"
                    aria-pressed={rule.enabled}
                    disabled={busy}
                    onClick={() =>
                      void change(
                        status.rules.map((r) =>
                          r.id === rule.id ? { ...r, enabled: !r.enabled } : r,
                        ),
                      )
                    }
                  >
                    {t(rule.enabled ? "ur.on" : "ur.off")}
                  </Button>
                  <IconAction
                    icon="edit"
                    label={t("pr.edit")}
                    size="small"
                    disabled={busy}
                    onClick={() => openDraft({ ...rule })}
                  />
                </div>
              </div>
            ))}
          </div>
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
                  disabled={busy}
                  onClick={() => {
                    const expected = baselineRef.current.baseline?.items ?? status?.rules ?? [];
                    void change(
                      expected.filter((r) => r.id !== draft.id),
                      expected,
                    );
                  }}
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
              if (status) {
                const expected = baselineRef.current.baseline?.items ?? status.rules;
                const rules = expected.some((r) => r.id === draft.id)
                  ? expected.map((r) => (r.id === draft.id ? draft : r))
                  : [...expected, draft];
                void change(rules, expected);
              }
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
            <label>
              {t("pr.targetLabel")}
              <Select
                label={t("pr.targetLabel")}
                value={draft.target}
                disabled={busy}
                options={(status?.targets ?? []).map((value) => ({ value, label: value }))}
                onChange={(target) => setDraft({ ...draft, target })}
              />
            </label>
            <p className="cb-control-note">{t("ur.editor")}</p>
          </form>
        </Modal>
      )}
    </section>
  );
}
