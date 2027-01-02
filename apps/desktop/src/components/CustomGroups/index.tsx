import { IconAction } from "@/components/IconAction";
import { useCallback, useEffect, useId, useRef, useState } from "react";
import Modal from "@/components/Modal";
import Select from "@/components/Select";
import { Input } from "@/components/Controls";
import { Button } from "@/components/Button";
import {
  ipc,
  type CustomGroup,
  type CustomGroupStatus,
  type GroupResolution,
} from "@/services/ipc";
import { notify } from "@/notifications/service";
import { useT } from "@/i18n/i18n";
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
import "../ProcessRules/ProcessRules.css";
import "./CustomGroups.css";
export default function CustomGroups({
  onClose,
  onChanged,
}: {
  onClose: () => void;
  onChanged: () => void;
}) {
  const t = useT(),
    fieldId = useId(),
    { subscribeProfileSwitched, subscribeProfileUpdated, subscribeEngineChanged } =
      useDesktopState(),
    alive = useRef(false),
    seq = useRef(0),
    pending = useRef(false),
    baselineRef = useRef<DraftBaselineState<CustomGroup>>(createDraftBaselineState()),
    readFailed = useRef(false),
    latestStatus = useRef<CustomGroupStatus | null>(null);
  const [status, setStatus] = useState<CustomGroupStatus | null>(null),
    [baselineView, setBaselineView] =
      useState<DraftBaselineState<CustomGroup>>(createDraftBaselineState),
    [draft, setDraft] = useState<CustomGroup | null>(null),
    [preview, setPreview] = useState<GroupResolution | null>(null),
    [checking, setChecking] = useState(false),
    [busy, setBusy] = useState(false),
    [failed, setFailed] = useState(false);
  const updateBaseline = useCallback((next: DraftBaselineState<CustomGroup>) => {
    baselineRef.current = next;
    setBaselineView(next);
  }, []);
  const load = useCallback(
    async (failedDraftId?: string): Promise<CustomGroupStatus | null> => {
      const id = ++seq.current;
      try {
        const result = await ipc.customGroups();
        if (alive.current && id === seq.current) {
          latestStatus.current = result;
          readFailed.current = false;
          setStatus(result);
          setFailed(false);
          void notify.resolve("custom-groups-read");
          const snapshot = { items: result.groups, context: result.context };
          const reconciled =
            failedDraftId === undefined
              ? reconcileBackgroundSnapshot(baselineRef.current, snapshot)
              : reconcileFailedSave(baselineRef.current, snapshot, failedDraftId);
          updateBaseline(reconciled.state);
          if (reconciled.shouldNotify) {
            void notify.publish({
              kind: "warning",
              code: "draft.stale",
              titleKey: "cg.title",
              source: "custom-groups-stale",
              operationId: "custom-groups-stale",
              dedupeKey: "custom-groups-stale",
            });
          } else if (!reconciled.state.stale) {
            void notify.resolve("custom-groups-stale");
          }
        }
        return readFailed.current ? null : latestStatus.current;
      } catch (e) {
        if (alive.current && id === seq.current) {
          readFailed.current = true;
          setFailed(true);
          notify.error(e, "custom-groups-read");
          return null;
        }
        return readFailed.current ? null : latestStatus.current;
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
      seq.current++;
      for (const cleanup of off) cleanup();
    };
  }, [load, subscribeProfileSwitched, subscribeProfileUpdated, subscribeEngineChanged]);
  const previewContext = baselineView.baseline?.context;
  const previewSourceCurrent = previewContext === status?.context;
  useEffect(() => {
    let current = true;
    setPreview(null);
    if (!draft || !previewContext || !previewSourceCurrent) {
      setChecking(false);
      return;
    }
    setChecking(true);
    const timer = setTimeout(
      () =>
        void ipc.previewCustomGroup(draft, previewContext).then(
          (p) => {
            if (current) {
              setPreview(p);
              setChecking(false);
              void notify.resolve("custom-group-preview");
            }
          },
          (e) => {
            if (current) {
              notify.error(e, "custom-group-preview");
              setPreview({ members: [], missing: [], error: String(e) });
              setChecking(false);
            }
          },
        ),
      250,
    );
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [draft, previewContext, previewSourceCurrent]);
  // 数字输入在编辑期间保留原始文本：清空输入框不能立刻变成 0（Number("") 是 0），
  // 确实是一个数时才写进草稿；框里为空时禁止保存。
  const [numberText, setNumberText] = useState({ interval: "", tolerance: "" });
  const editNumber = (field: "interval" | "tolerance", text: string) => {
    setNumberText((current) => ({ ...current, [field]: text }));
    const value = text.trim() === "" ? NaN : Number(text);
    if (Number.isFinite(value))
      setDraft((current) => (current ? { ...current, [field]: value } : current));
  };
  const numberBlank =
    draft?.kind === "url-test" && (!numberText.interval.trim() || !numberText.tolerance.trim());
  const open = (group: CustomGroup) => {
    if (!status) return;
    updateBaseline(openDraftBaseline({ items: status.groups, context: status.context }));
    void notify.resolve("custom-groups-stale");
    setNumberText({ interval: String(group.interval), tolerance: String(group.tolerance) });
    setDraft({ ...group, members: [...group.members] });
    if (status !== latestStatus.current) void load();
  };
  const closeDraft = () => {
    setDraft(null);
    updateBaseline(closeDraftBaseline());
    void notify.resolve("custom-groups-stale");
  };
  const discardAndReload = () => {
    closeDraft();
    void load();
  };
  // 列表里只展示前几个成员，其余用 +N 收敛；完整名单放在 title 里，避免长列表挤走编辑入口。
  const memberText = (resolved?: GroupResolution) => {
    if (!resolved) return "—";
    if (resolved.error) return resolved.error;
    const shown = resolved.members.slice(0, 6);
    return (
      shown.join(" · ") +
      (resolved.members.length > shown.length ? ` +${resolved.members.length - shown.length}` : "")
    );
  };
  const formatMissing = (missing: string[]) => {
    const shown = missing.slice(0, 3);
    return (
      shown.join(" · ") +
      (missing.length > shown.length ? ` +${missing.length - shown.length}` : "")
    );
  };
  const save = async (group: CustomGroup, remove = false) => {
    const baseline = baselineRef.current.baseline;
    if (!baseline?.context || pending.current || failed) return;
    const { items: expected, context } = baseline;
    const groups = remove
      ? expected.filter((item) => item.id !== group.id)
      : expected.some((item) => item.id === group.id)
        ? expected.map((item) => (item.id === group.id ? group : item))
        : [...expected, group];
    pending.current = true;
    setBusy(true); // 编辑结果直接体现在列表里：成功不弹浮层，失败才报告。
    try {
      const result = await notify.run(
        "custom-groups-save",
        "",
        () => ipc.setCustomGroups(expected, groups, context),
        undefined,
        { feedback: "error-only", titleKey: "cg.title" },
      );
      if (alive.current) {
        if (result.ok) {
          closeDraft();
          await load();
          if (alive.current) onChanged();
        } else {
          const reloaded = await load(group.id);
          if (
            alive.current &&
            (!reloaded || (remove && !reloaded.groups.some((g) => g.id === group.id)))
          ) {
            closeDraft();
          }
        }
      }
    } finally {
      pending.current = false;
      if (alive.current) setBusy(false);
    }
  };
  return (
    <Modal
      footer={
        draft ? (
          <div className="cb-process-form-actions">
            {(baselineView.baseline?.items ?? status?.groups ?? []).some(
              (g) => g.id === draft.id,
            ) && (
              <Button
                tone="danger"
                disabled={busy || failed}
                onClick={() => void save(draft, true)}
              >
                {t("pr.remove")}
              </Button>
            )}
            <Button disabled={busy} onClick={closeDraft}>
              {t("pr.cancel")}
            </Button>
            <Button
              type="submit"
              form="cb-form-customgroups"
              variant="primary"
              loading={busy}
              disabled={
                failed ||
                busy ||
                !previewSourceCurrent ||
                checking ||
                !preview ||
                !!preview.error ||
                !draft.name.trim() ||
                numberBlank
              }
            >
              {t("pr.save")}
            </Button>
          </div>
        ) : null
      }
      open
      width={680}
      closeDisabled={busy}
      title={t(draft ? "cg.editor" : "cg.title")}
      onCancel={() => {
        if (!pending.current) {
          if (draft) closeDraft();
          else onClose();
        }
      }}
    >
      {draft ? (
        <form
          id="cb-form-customgroups"
          className="cb-process-form cb-custom-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (
              !failed &&
              previewSourceCurrent &&
              !preview?.error &&
              !checking &&
              preview &&
              draft.name.trim() &&
              !numberBlank
            ) {
              void save(draft);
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
          <p className="cb-control-note">
            {t("cg.source")}:{" "}
            {status?.sources?.find(([id]) => id === draft.profile_id)?.[1] ??
              (draft.profile_id === status?.profile_id ? status?.profile_name : t("cg.inactive"))}
          </p>
          <div className="cb-process-field">
            <label htmlFor={`${fieldId}-name`}>{t("cg.name")}</label>
            <Input
              id={`${fieldId}-name`}
              autoFocus
              value={draft.name}
              maxLength={80}
              disabled={busy}
              onChange={(e) => setDraft({ ...draft, name: e.target.value })}
            />
          </div>
          <div className="cb-custom-pair">
            <div className="cb-process-field">
              <span id={`${fieldId}-kind`} className="cb-field-label">
                {t("cg.kind")}
              </span>
              <Select
                label={t("cg.kind")}
                aria-labelledby={`${fieldId}-kind`}
                value={draft.kind}
                disabled={busy}
                options={[
                  { value: "select", label: t("cg.manual") },
                  { value: "url-test", label: t("cg.auto") },
                ]}
                onChange={(kind) => setDraft({ ...draft, kind: kind as CustomGroup["kind"] })}
              />
            </div>
            <div className="cb-process-field">
              <span id={`${fieldId}-membership`} className="cb-field-label">
                {t("cg.membership")}
              </span>
              <Select
                label={t("cg.membership")}
                aria-labelledby={`${fieldId}-membership`}
                value={draft.membership}
                disabled={busy}
                options={[
                  { value: "explicit", label: t("cg.explicit") },
                  { value: "filter", label: t("cg.filter") },
                ]}
                onChange={(membership) =>
                  setDraft({ ...draft, membership: membership as CustomGroup["membership"] })
                }
              />
            </div>
          </div>
          {draft.membership === "explicit" ? (
            <div className="cb-process-field">
              <span id={`${fieldId}-nodes`} className="cb-field-label">
                {t("cg.nodes")}
              </span>
              <Select
                multiple
                label={t("cg.nodes")}
                aria-labelledby={`${fieldId}-nodes`}
                selectionLabel={t("cg.nodes")}
                disabled={busy}
                value={draft.members}
                options={[...new Set([...(status?.candidates ?? []), ...draft.members])].map(
                  (value) => ({
                    value,
                    label:
                      draft.profile_id === status?.profile_id &&
                      !(status?.candidates ?? []).includes(value)
                        ? `${value} (${t("cg.missingTag")})`
                        : value,
                  }),
                )}
                onChange={(members) => setDraft({ ...draft, members })}
              />
            </div>
          ) : (
            <div className="cb-process-field">
              <label htmlFor={`${fieldId}-filter`}>{t("cg.filter")}</label>
              <Input
                id={`${fieldId}-filter`}
                value={draft.filter}
                disabled={busy}
                maxLength={256}
                onChange={(e) => setDraft({ ...draft, filter: e.target.value })}
              />
            </div>
          )}
          {draft.kind === "url-test" && (
            <>
              <p className="cb-control-note">{t("cg.autoNote")}</p>
              <div className="cb-process-field">
                <label htmlFor={`${fieldId}-url`}>{t("cg.url")}</label>
                <Input
                  id={`${fieldId}-url`}
                  value={draft.url}
                  disabled={busy}
                  onChange={(e) => setDraft({ ...draft, url: e.target.value })}
                />
              </div>
              <div className="cb-custom-pair">
                <div className="cb-process-field">
                  <label htmlFor={`${fieldId}-interval`}>{t("cg.interval")}</label>
                  <Input
                    id={`${fieldId}-interval`}
                    type="number"
                    min={30}
                    max={86400}
                    value={numberText.interval}
                    disabled={busy}
                    onChange={(e) => editNumber("interval", e.target.value)}
                  />
                </div>
                <div className="cb-process-field">
                  <label htmlFor={`${fieldId}-tolerance`}>{t("cg.tolerance")}</label>
                  <Input
                    id={`${fieldId}-tolerance`}
                    type="number"
                    min={1}
                    max={65535}
                    value={numberText.tolerance}
                    disabled={busy}
                    onChange={(e) => editNumber("tolerance", e.target.value)}
                  />
                </div>
              </div>
            </>
          )}
          <section className="cb-custom-preview" aria-label={t("cg.preview")} aria-busy={checking}>
            <div className="cb-custom-preview-head">
              <strong>{t("cg.preview")}</strong>
              {!checking &&
                draft.membership === "explicit" &&
                (preview?.missing.length ?? 0) > 0 && (
                  <Button
                    size="small"
                    disabled={busy}
                    onClick={() =>
                      setDraft({
                        ...draft,
                        members: draft.members.filter((m) => !preview!.missing.includes(m)),
                      })
                    }
                  >
                    {t("cg.removeMissing")}
                  </Button>
                )}
            </div>
            {checking ? (
              <p role="status">{t("workflow.loading")}</p>
            ) : preview?.error ? (
              <>
                <p role="status" className="cb-custom-warn">
                  {preview.error}
                  {preview.missing.length > 0 && ` · ${preview.missing.join(", ")}`}
                </p>
                {preview.members.length > 0 && (
                  <p className="cb-selectable">
                    {t("cg.activeMembers")}: {preview.members.join(" · ")}
                  </p>
                )}
              </>
            ) : (
              <p className="cb-selectable">{preview?.members.join(" · ") || "—"}</p>
            )}
          </section>
        </form>
      ) : (
        <section className="cb-process-rules">
          <div className="cb-process-toolbar cb-custom-toolbar">
            <div className="cb-custom-source">
              <small>{t("cg.source")}</small>
              <strong>{status?.profile_name ?? "—"}</strong>
            </div>
            <div className="cb-process-actions">
              <Button disabled={busy} onClick={() => void load()}>
                {t("proxies.refresh")}
              </Button>
              <Button
                variant="primary"
                disabled={
                  !status?.profile_id ||
                  !!status.error ||
                  !status.candidates.length ||
                  failed ||
                  busy
                }
                onClick={() =>
                  open({
                    id: crypto.randomUUID(),
                    profile_id: status!.profile_id!,
                    name: "",
                    kind: "select",
                    membership: "explicit",
                    members: [],
                    filter: "",
                    url: "https://www.gstatic.com/generate_204",
                    interval: 300,
                    tolerance: 50,
                  })
                }
              >
                {t("cg.add")}
              </Button>
            </div>
          </div>
          <p className="cb-control-note cb-custom-summary">{t("cg.summary")}</p>
          <details className="cb-custom-help">
            <summary>{t("cg.help")}</summary>
            <p className="cb-control-note">{t("cg.scope")}</p>
            <p className="cb-control-note">{t("cg.route")}</p>
          </details>
          {failed ? (
            <Button onClick={() => void load()}>{t("home.retryState")}</Button>
          ) : (
            <>
              {status?.error ? (
                <p className="cb-control-note">{status.error}</p>
              ) : !status ? (
                <p role="status">{t("workflow.loading")}</p>
              ) : null}
              <div className="cb-custom-list">
                {status?.groups.length === 0 && <p className="cb-control-note">{t("cg.empty")}</p>}
                {status?.groups.map((g) => {
                  const resolved = status.resolutions.find(([id]) => id === g.id)?.[1];
                  const hasPartial =
                    !!resolved && resolved.missing.length > 0 && resolved.members.length > 0;
                  return (
                    <div className="cb-custom-list-row" key={g.id}>
                      <div>
                        <strong>{g.name}</strong>
                        <small>
                          {t(g.kind === "select" ? "cg.manual" : "cg.auto")} ·{" "}
                          {status.sources?.find(([id]) => id === g.profile_id)?.[1] ??
                            t("cg.inactive")}
                        </small>
                        {hasPartial ? (
                          <>
                            <p title={resolved.members.join(", ")}>
                              {memberText({ ...resolved, error: null })}
                            </p>
                            <p className="cb-custom-warn" title={resolved.missing.join(", ")}>
                              {t("cg.missingSkipped", {
                                n: resolved.missing.length,
                                nodes: formatMissing(resolved.missing),
                              })}
                            </p>
                          </>
                        ) : resolved?.error ? (
                          <p
                            className={
                              g.profile_id === status?.profile_id ? "cb-custom-warn" : undefined
                            }
                            title={resolved.missing.join(", ") || resolved.error}
                          >
                            {resolved.error}
                            {resolved.missing.length > 0 && ` · ${formatMissing(resolved.missing)}`}
                          </p>
                        ) : (
                          <p title={resolved?.members.join(", ")}>{memberText(resolved)}</p>
                        )}
                      </div>
                      <IconAction
                        icon="edit"
                        label={t("pr.edit")}
                        size="small"
                        disabled={busy}
                        onClick={() => open(g)}
                      />
                    </div>
                  );
                })}
              </div>
            </>
          )}
        </section>
      )}
    </Modal>
  );
}
