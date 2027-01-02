import { IconAction } from "@/components/IconAction";
import { useCallback, useEffect, useRef, useState } from "react";
import Select from "@/components/Select";
import Modal from "@/components/Modal";
import { EmptyState } from "@/components/EmptyState";
import { Button, ButtonBase } from "@/components/Button";
import { Input } from "@/components/Controls";
import PopoverPanel from "@/components/PopoverPanel";
import { useScrollFade } from "@/hooks/useScrollFade";
import { notify } from "@/notifications/service";
import { ipc, type ProcessRuleStatus } from "@/services/ipc";
import { useT } from "@/i18n/i18n";
import { useDesktopState } from "@/state/DesktopStateProvider";
import "./ProcessRules.css";

type Draft = { id: string | null; process: string; target: string };
export default function ProcessRules({ presetProcess }: { presetProcess?: string }) {
  const t = useT();
  const { subscribeProfileSwitched, subscribeProfileUpdated } = useDesktopState();
  const [status, setStatus] = useState<ProcessRuleStatus | null>(null);
  const [readError, setReadError] = useState(false);
  const [editing, setEditing] = useState<Draft | null>(null);
  const [processInvalid, setProcessInvalid] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const alive = useRef(false),
    sequence = useRef(0),
    pending = useRef(false),
    readFailed = useRef(false),
    latestStatus = useRef<ProcessRuleStatus | null>(null);
  const load = useCallback(async (): Promise<ProcessRuleStatus | null> => {
    const request = ++sequence.current;
    try {
      const next = await ipc.processRules();
      if (alive.current && sequence.current === request) {
        latestStatus.current = next;
        readFailed.current = false;
        setStatus(next);
        setReadError(false);
        void notify.resolve("process-rules-read");
      }
      return readFailed.current ? null : latestStatus.current;
    } catch (error) {
      if (alive.current && sequence.current === request) {
        readFailed.current = true;
        setReadError(true);
        notify.error(error, "process-rules-read");
        return null;
      }
      return readFailed.current ? null : latestStatus.current;
    }
  }, []);
  useEffect(() => {
    alive.current = true;
    void load();
    const off = [
      subscribeProfileSwitched(() => void load()),
      subscribeProfileUpdated(() => void load()),
    ];
    return () => {
      alive.current = false;
      sequence.current++;
      for (const cleanup of off) cleanup();
    };
  }, [load, subscribeProfileSwitched, subscribeProfileUpdated]);
  useEffect(() => {
    if (presetProcess) {
      setProcessInvalid(false);
      setEditing({ id: null, process: presetProcess, target: "DIRECT" });
    }
  }, [presetProcess]);
  const policy = (value: string) =>
    value === "DIRECT" ? t("pr.direct") : value === "REJECT" ? t("pr.reject") : value;
  const tableScrollRef = useScrollFade<HTMLDivElement>();
  const save = async () => {
    if (!editing || pending.current || readError) return;
    const draft = editing,
      process = draft.process.trim();
    if (!process) {
      setProcessInvalid(true);
      return;
    }
    setProcessInvalid(false);
    pending.current = true;
    setBusy("save");
    try {
      const result = await notify.run(
        draft.id ? `process-rule-${draft.id}` : "process-rule-new",
        "",
        () => ipc.setProcessRule(draft.id, process, draft.target),
        undefined,
        // 保存结果直接体现在列表里：成功不弹浮层，失败才报告。
        { feedback: "error-only", titleKey: "studio.processRules" },
      );
      if (alive.current) {
        if (result.ok) setEditing(null);
        const reloaded = await load();
        if (
          alive.current &&
          (!reloaded ||
            (!result.ok &&
              draft.id !== null &&
              !reloaded.rules.some((rule) => rule.id === draft.id)))
        ) {
          setProcessInvalid(false);
          setEditing(null);
        }
      }
    } finally {
      pending.current = false;
      if (alive.current) setBusy(null);
    }
  };
  const remove = async (id: string) => {
    if (pending.current || readError) return;
    pending.current = true;
    setBusy(id);
    try {
      await notify.run(
        `process-rule-remove-${id}`,
        "",
        () => ipc.removeProcessRule(id),
        undefined,
        { feedback: "error-only", titleKey: "studio.processRules" },
      );
      if (alive.current) await load();
    } finally {
      pending.current = false;
      if (alive.current) setBusy(null);
    }
  };
  return (
    <section className="cb-process-rules" aria-label={t("studio.processRules")}>
      <div className="cb-process-toolbar">
        <span className="cb-process-count">
          {t("pr.list")}
          <span>{readError ? "—" : (status?.rules.length ?? "—")}</span>
        </span>
        <Button
          variant="primary"
          disabled={!status || busy !== null || readError}
          onClick={() => {
            setProcessInvalid(false);
            setEditing({ id: null, process: "", target: "DIRECT" });
          }}
        >
          {t("pr.add")}
        </Button>
      </div>
      {readError ? (
        <EmptyState
          variant="card"
          description={t("home.statePendingHint")}
          action={<Button onClick={() => void load()}>{t("home.retryState")}</Button>}
        />
      ) : !status ? (
        <p role="status" className="cb-control-note">
          {t("workflow.loading")}
        </p>
      ) : status.rules.length === 0 ? (
        <EmptyState
          variant="card"
          icon="sliders"
          iconSize={26}
          headingLevel={3}
          title={t("pr.emptyTitle")}
          description={t("pr.empty")}
        />
      ) : (
        <div className="cb-card cb-process-table" role="table" aria-label={t("pr.list")}>
          <div className="cb-table-heading" role="rowgroup">
            <div className="cb-th cb-table-row cb-process-columns" role="row">
              <span role="columnheader">{t("pr.processLabel")}</span>
              <span role="columnheader">{t("pr.targetLabel")}</span>
              <span role="columnheader">{t("pr.actions")}</span>
            </div>
          </div>
          <div className="cb-rule-table-body cb-scroll-fade" ref={tableScrollRef} role="rowgroup">
            {status.rules.map((rule) => {
              const unavailable = !status.targets.includes(rule.target);
              return (
                <div key={rule.id} className="cb-table-row cb-selectable cb-process-row" role="row">
                  <div className="cb-process-identity" role="cell">
                    <span title={rule.process}>{rule.process}</span>
                  </div>
                  <div className="cb-process-route" role="cell">
                    <span className="cb-process-destination" title={rule.target}>
                      {policy(rule.target)}
                    </span>
                    {unavailable && (
                      <span className="cb-rule-warning">{t("pr.unavailable")}</span>
                    )}
                  </div>
                  <div className="cb-process-actions" role="cell">
                    <IconAction
                      icon="edit"
                      label={t("pr.edit")}
                      size="small"
                      disabled={busy !== null}
                      onClick={() => {
                        setProcessInvalid(false);
                        setEditing({
                          id: rule.id,
                          process: rule.process,
                          target: rule.target,
                        });
                      }}
                    />
                    <PopoverPanel
                      label={`${t("pr.actions")} ${rule.process}`}
                      className="cb-row-menu-panel"
                      trigger={
                        <ButtonBase
                          className="cb-row-actions-trigger"
                          disabled={busy !== null}
                        >
                          ⋯
                        </ButtonBase>
                      }
                    >
                      {(close) => (
                        <div className="cb-row-menu">
                          <ButtonBase
                            className="cb-row-menu-item cb-row-menu-item-danger"
                            disabled={busy !== null}
                            onClick={() => {
                              close();
                              void remove(rule.id);
                            }}
                          >
                            {t("pr.remove")}
                          </ButtonBase>
                        </div>
                      )}
                    </PopoverPanel>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}
      <p className="cb-process-footnote">{t("pr.footnote")}</p>
      {editing && (
        <Modal
          open
          footer={
            <div className="cb-process-form-actions">
              <Button
                disabled={busy !== null}
                onClick={() => {
                  setProcessInvalid(false);
                  setEditing(null);
                }}
              >
                {t("pr.cancel")}
              </Button>
              <Button
                type="submit"
                form="cb-form-processrules"
                variant="primary"
                loading={busy === "save"}
                disabled={
                  readError ||
                  busy !== null ||
                  !editing.process.trim() ||
                  !(status?.targets ?? []).includes(editing.target)
                }
              >
                {t("pr.save")}
              </Button>
            </div>
          }
          closeDisabled={busy !== null}
          title={t(editing.id ? "pr.editTitle" : "pr.add")}
          onCancel={() => {
            if (!pending.current) {
              setProcessInvalid(false);
              setEditing(null);
            }
          }}
        >
          <form
            id="cb-form-processrules"
            className="cb-process-form"
            onSubmit={(e) => {
              e.preventDefault();
              void save();
            }}
          >
            <label>
              {t("pr.processLabel")}
              <Input
                autoFocus
                maxLength={128}
                disabled={busy !== null}
                value={editing.process}
                aria-invalid={processInvalid}
                aria-describedby={processInvalid ? "process-rule-error" : undefined}
                onChange={(e) => {
                  setProcessInvalid(false);
                  setEditing({ ...editing, process: e.target.value });
                }}
                placeholder={t("pr.processPlaceholder")}
              />
            </label>
            {processInvalid && (
              <p id="process-rule-error" role="alert" className="cb-control-note cb-field-error">
                {t("pr.processRequired")}
              </p>
            )}
            <label>
              {t("pr.targetLabel")}
              <Select
                label={t("pr.targetLabel")}
                disabled={busy !== null}
                value={editing.target}
                options={(status?.targets ?? ["DIRECT", "REJECT"]).map((value) => ({
                  value,
                  label: policy(value),
                }))}
                onChange={(target) => setEditing({ ...editing, target })}
              />
            </label>
            <p className="cb-control-note">{t("pr.editorHint")}</p>
          </form>
        </Modal>
      )}
    </section>
  );
}
