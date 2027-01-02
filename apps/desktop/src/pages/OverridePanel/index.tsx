import { IconAction } from "@/components/IconAction";
import Modal from "@/components/Modal";
import SegmentedControl from "@/components/SegmentedControl";
import { EmptyState } from "@/components/EmptyState";
import { Input, Switch } from "@/components/Controls";
import { Button, ButtonBase } from "@/components/Button";
import FitItems from "@/components/FitItems";
import { notify } from "@/notifications/service";
import { useCallback, useEffect, useId, useRef, useState } from "react";
import { ipc, type OverrideDef, type OverrideKind, type Profile } from "@/services/ipc";
import { useT } from "@/i18n/i18n";
import "./OverridePanel.css";

/** 覆写面板：列表 + 新建 + 编辑器 + 绑定当前订阅。 */
export default function OverridePanel({
  profiles,
  createOpen,
  onCreateClose,
  activeId,
  onChanged,
}: {
  profiles: Profile[];
  createOpen: boolean;
  onCreateClose: () => void;
  activeId: string | null;
  onChanged: () => void;
}) {
  const t = useT();
  const controlId = useId();
  const enabledLabelId = `${controlId}-enabled`;
  const bindLabelId = `${controlId}-bind`;
  const [overrides, setOverrides] = useState<OverrideDef[]>([]);
  const [loadError, setLoadError] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [draft, setDraft] = useState<string | null>(null);
  // 切换条目会丢掉未保存的草稿：只有真的改过才拦一次（#753）。
  const [pendingSelectId, setPendingSelectId] = useState<string | null>(null);
  const cancelRename = useRef(false);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [nameDraft, setNameDraft] = useState("");
  const [newName, setNewName] = useState("");
  const [creating, setCreating] = useState(false);
  const createFlight = useRef(false);
  const [newKind, setNewKind] = useState<OverrideKind>("script");
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const mutationInFlight = useRef(false);
  const mounted = useRef(true);
  const refreshSeq = useRef(0);
  const active = profiles.find((p) => p.id === activeId);

  const refresh = useCallback(async (): Promise<boolean> => {
    // 读取失败保留错误态 + 重试入口，不再吞成空列表伪装「尚无覆写」
    //（对照 Home 的 readErrors 模式，#562-1）
    const seq = ++refreshSeq.current;
    try {
      const next = await ipc.listOverrides();
      if (!mounted.current || seq !== refreshSeq.current) return false;
      setOverrides(next);
      setLoadError(false);
      void notify.resolve("override-load");
      return true;
    } catch (error) {
      if (!mounted.current || seq !== refreshSeq.current) return false;
      setLoadError(true);
      notify.error(error, "override-load");
      return false;
    }
  }, []);

  useEffect(() => {
    mounted.current = true;
    void refresh();
    return () => {
      mounted.current = false;
      refreshSeq.current++;
    };
  }, [refresh]);

  const create = async (kind: OverrideKind) => {
    if (!newName.trim() || createFlight.current || mutationInFlight.current) return;
    createFlight.current = true;
    mutationInFlight.current = true;
    setCreating(true);
    try {
      const def = await ipc.createOverride(newName.trim(), kind);
      if (!mounted.current) return;
      setNewName("");
      await refresh();
      if (!mounted.current) return;
      setSelectedId(def.id);
      setDraft(null);
      onChanged();
      onCreateClose();
      void notify.resolve("override-create");
    } catch (e) {
      notify.error(e, "override-create");
    } finally {
      createFlight.current = false;
      mutationInFlight.current = false;
      if (mounted.current) setCreating(false);
    }
  };

  /**
   * 保存流程（校验先行）：
   * 1. 落库内容 → 2. 校验渲染 → 失败：⚠ 标注错误、内核不动
   *                     → 成功：清除错误并热重启应用
   */
  const save = async (id: string, content: string) => {
    if (mutationInFlight.current) return;
    mutationInFlight.current = true;
    setBusyAction(`save:${id}`);
    try {
      await ipc.updateOverride(id, content);
      await ipc.validateOverrides();
      await ipc.applyOverrides();
      void notify.resolve(`override-save-${id}`);
      const refreshed = await refresh();
      if (mounted.current) {
        setSelectedId(id);
        if (refreshed) setDraft(null);
        onChanged();
      }
    } catch (e) {
      notify.error(e, `override-save-${id}`);
      await refresh(); // 拉取 last_error 展示 ⚠
      if (mounted.current) onChanged();
    } finally {
      mutationInFlight.current = false;
      if (mounted.current) setBusyAction(null);
    }
  };

  const commitRename = async (id: string, name: string, previous: string) => {
    setRenamingId(null);
    // 没改名就失焦不该发一次更新（#753）。
    if (!name.trim() || name.trim() === previous || mutationInFlight.current) return;
    mutationInFlight.current = true;
    setBusyAction(`rename:${id}`);
    try {
      await ipc.updateOverride(id, undefined, name.trim());
      await refresh();
      void notify.resolve(`override-rename-${id}`);
    } catch (e) {
      notify.error(e, `override-rename-${id}`);
    } finally {
      mutationInFlight.current = false;
      if (mounted.current) setBusyAction(null);
    }
  };

  const remove = async (id: string) => {
    if (mutationInFlight.current) return;
    mutationInFlight.current = true;
    setBusyAction(`remove:${id}`);
    try {
      await ipc.removeOverride(id);
      if (mounted.current && (selectedId === id || selectedId === null)) {
        setSelectedId(null);
        setDraft(null);
      }
      void notify.resolve(`override-remove-${id}`);
      await refresh();
      if (mounted.current) onChanged();
    } catch (e) {
      notify.error(e, `override-remove-${id}`);
    } finally {
      mutationInFlight.current = false;
      if (mounted.current) setBusyAction(null);
    }
  };

  const toggleEnabled = async (id: string, enabled: boolean) => {
    if (mutationInFlight.current) return;
    mutationInFlight.current = true;
    setBusyAction(`enable:${id}`);
    try {
      await ipc.setOverrideEnabled(id, enabled);
      await refresh();
      if (mounted.current) onChanged();
      void notify.resolve(`override-enabled-${id}`);
    } catch (error) {
      notify.error(error, `override-enabled-${id}`);
    } finally {
      mutationInFlight.current = false;
      if (mounted.current) setBusyAction(null);
    }
  };

  const toggleBind = async (oid: string, bound: boolean) => {
    if (!activeId || mutationInFlight.current) return;
    mutationInFlight.current = true;
    setBusyAction(`bind:${oid}`);
    try {
      await ipc.toggleOverrideBinding(activeId, oid, bound);
      if (mounted.current) onChanged();
      void notify.resolve(`override-bind-${activeId}-${oid}`);
    } catch (e) {
      notify.error(e, `override-bind-${activeId}-${oid}`);
    } finally {
      mutationInFlight.current = false;
      if (mounted.current) setBusyAction(null);
    }
  };

  const bound = (oid: string) => active?.override_ids.includes(oid) ?? false;

  const selected = overrides.find((override) => override.id === selectedId) ?? overrides[0];
  return (
    <section className="cb-overrides-workspace">
      {pendingSelectId && (
        <Modal
          open
          title={t("ov.discardTitle")}
          okText={t("ov.discard")}
          cancelText={t("common.cancel")}
          okButtonProps={{ tone: "danger" }}
          onCancel={() => setPendingSelectId(null)}
          onOk={async () => {
            const next = pendingSelectId;
            setPendingSelectId(null);
            setSelectedId(next);
            setDraft(null);
          }}
        >
          <p className="cb-control-note">{t("ov.discardBody")}</p>
        </Modal>
      )}
      {createOpen && (
        <Modal
          open
          footer={
            <div className="actions">
              <Button disabled={creating} onClick={onCreateClose}>
                {t("ov.cancel")}
              </Button>
              <Button
                type="submit"
                form="cb-form-overridepanel"
                variant="primary"
                disabled={creating || busyAction !== null || !newName.trim()}
                loading={creating}
              >
                {t("ov.createAction")}
              </Button>
            </div>
          }
          closeDisabled={creating}
          title={t("ov.create")}
          onCancel={() => {
            if (!creating) onCreateClose();
          }}
        >
          <form
            id="cb-form-overridepanel"
            className="cb-override-create-form"
            onSubmit={(e) => {
              e.preventDefault();
              void create(newKind);
            }}
          >
            <label htmlFor="new-override-name">{t("ov.namePlaceholder")}</label>
            <Input
              id="new-override-name"
              autoFocus
              value={newName}
              disabled={creating}
              onChange={(e) => setNewName(e.target.value)}
              placeholder={t("ov.namePlaceholder")}
            />
            <SegmentedControl
              label={t("ov.type")}
              value={newKind}
              onChange={setNewKind}
              disabled={creating}
              options={[
                { value: "script", label: t("ov.newScript") },
                { value: "merge", label: t("ov.newMerge") },
              ]}
            />
          </form>
        </Modal>
      )}
      {loadError && overrides.length === 0 ? (
        <EmptyState
          role="status"
          description={t("ov.loadFailed")}
          action={
            <Button size="small" onClick={() => void refresh()}>
              {t("ov.retry")}
            </Button>
          }
        />
      ) : overrides.length === 0 ? (
        <EmptyState description={t("ov.empty")} />
      ) : (
        <div className="cb-context-layout">
          <nav className="cb-context-nav" aria-label={t("ov.title")}>
            <FitItems
              items={overrides}
              rowHeight={68}
              label={t("ov.title")}
              render={(override) => (
                <ButtonBase
                  key={override.id}
                  title={override.name}
                  className={`cb-profile-list-item ${selected?.id === override.id ? "active" : ""}`}
                  aria-current={selected?.id === override.id ? "page" : undefined}
                  disabled={busyAction !== null}
                  onClick={() => {
                    if (mutationInFlight.current || override.id === selected?.id) return;
                    setRenamingId(null);
                    // 当前条目有未保存的改动时先确认，避免静默丢弃。
                    if (
                      draft !== null &&
                      draft !== selected?.content &&
                      override.id !== selectedId
                    ) {
                      setPendingSelectId(override.id);
                      return;
                    }
                    setSelectedId(override.id);
                    setDraft(null);
                  }}
                >
                  <span className="cb-profile-item-head">
                    <span
                      className={`cb-override-dot ${override.enabled ? "is-enabled" : "is-disabled"}`}
                      aria-hidden="true"
                    />
                    <span className="cb-profile-item-name">{override.name}</span>
                  </span>
                  <small className="cb-profile-item-meta">
                    <span className="cb-override-item-tags">
                      <span>
                        {override.kind === "script" ? t("ov.kindScript") : t("ov.kindMerge")}
                      </span>
                      {activeId && bound(override.id) && (
                        <span className="cb-profile-active-pill">{t("ov.boundBadge")}</span>
                      )}
                    </span>
                    <span
                      className={override.last_error ? "cb-rule-warning" : undefined}
                      title={override.last_error ?? undefined}
                    >
                      {override.enabled ? t("ov.enabled") : t("ov.disabled")}
                    </span>
                  </small>
                </ButtonBase>
              )}
            />
          </nav>
          {selected && (
            <div className="cb-override-detail">
              <div className="cb-editor-tools">
                <div className="cb-override-title">
                  {renamingId === selected.id ? (
                    <Input
                      autoFocus
                      aria-label={t("profiles.rename")}
                      value={nameDraft}
                      onChange={(e) => setNameDraft(e.target.value)}
                      onBlur={() => {
                        if (cancelRename.current) {
                          cancelRename.current = false;
                          setRenamingId(null);
                          return;
                        }
                        void commitRename(selected.id, nameDraft, selected.name);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") e.currentTarget.blur();
                        // Escape 放弃改名：标记后关闭输入框，失焦不再提交。
                        if (e.key === "Escape") {
                          cancelRename.current = true;
                          e.currentTarget.blur();
                        }
                      }}
                    />
                  ) : (
                    <h2 title={selected.name}>{selected.name}</h2>
                  )}
                  <IconAction
                    icon="edit"
                    label={t("profiles.rename")}
                    size="small"
                    disabled={busyAction !== null}
                    onClick={() => {
                      cancelRename.current = false;
                      setNameDraft(selected.name);
                      setRenamingId(selected.id);
                    }}
                  />
                </div>
                <div className="cb-override-state-controls">
                  <div className="cb-override-toggle">
                    <span id={enabledLabelId}>{t("ov.enabled")}</span>
                    <Switch
                      size="compact"
                      aria-labelledby={enabledLabelId}
                      checked={selected.enabled}
                      disabled={busyAction !== null}
                      onChange={(value) => void toggleEnabled(selected.id, value)}
                    />
                  </div>
                  <div className="cb-override-toggle">
                    <span id={bindLabelId}>{t("ov.bind")}</span>
                    <Switch
                      size="compact"
                      aria-labelledby={bindLabelId}
                      checked={activeId ? bound(selected.id) : false}
                      disabled={!activeId || busyAction !== null}
                      onChange={(value) => void toggleBind(selected.id, value)}
                    />
                  </div>
                </div>
              </div>
              <div className="cb-editor">
                <div className="cb-editor-head">
                  <span>{selected.kind === "script" ? "JavaScript" : "YAML"}</span>
                </div>
                <textarea
                  aria-label={t("ov.edit")}
                  spellCheck={false}
                  readOnly={busyAction !== null}
                  value={draft ?? selected.content}
                  onChange={(e) => {
                    setSelectedId(selected.id);
                    setDraft(e.target.value);
                  }}
                  className="cb-selectable"
                />
              </div>
              {selected.last_error && (
                <p className="cb-control-note cb-override-error" role="alert">
                  {selected.last_error}
                </p>
              )}
              <div className="cb-profile-actions">
                <Button
                  tone="danger"
                  disabled={busyAction !== null}
                  loading={busyAction === `remove:${selected.id}`}
                  onClick={() => remove(selected.id)}
                >
                  {t("profiles.remove")}
                </Button>
                <Button
                  variant="primary"
                  disabled={busyAction !== null}
                  loading={busyAction === `save:${selected.id}`}
                  onClick={() => save(selected.id, draft ?? selected.content)}
                >
                  {busyAction === `save:${selected.id}` ? "…" : t("ov.save")}
                </Button>
              </div>
            </div>
          )}
        </div>
      )}
    </section>
  );
}
