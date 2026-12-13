import { IconAction } from "@/components/IconAction";
import ImportCompatibility from "./ImportCompatibility";
import { Input } from "@/components/Controls";
import type { NavigationTarget } from "@/lib/workflow";
import ConfigRecovery from "@/components/ConfigRecovery";
import { Button, ButtonBase } from "@/components/Button";
import { subscriptionCleanup } from "@/lib/unlisten";
import { notify } from "@/notifications/service";
import { useCallback, useEffect, useRef, useState } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { ipc, type PackagePreview, type Profile, type ProfileStatus } from "@/services/ipc";
import Select from "@/components/Select";
import OverridePanel from "@/pages/OverridePanel";
import RuleSets from "@/components/RuleSets";
import UserRules from "@/components/UserRules";
import ProcessRules from "@/components/ProcessRules";
import { translate, type TKey, useT } from "@/i18n/i18n";
import Modal from "@/components/Modal";
import { Icon } from "@/components/Icon";
import PopoverPanel from "@/components/PopoverPanel";
import { useClipboardFeedback } from "@/hooks/useClipboardFeedback";
import SegmentedControl from "@/components/SegmentedControl";
import { writeSetupProgress } from "@/pages/Home/firstConnection";

function fmtBytesLocal(n: number): string {
  if (n <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(Math.floor(Math.log(n) / Math.log(1024)), units.length - 1);
  return `${(n / 1024 ** i).toFixed(1)} ${units[i]}`;
}

function fmtTime(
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

/** 配置页：订阅导入（URL）、更新、激活、删除；覆写链在 M0-S3 接入。 */
export default function ProfilesPage({
  tab = "sources",
  focusProfileId,
  navigationRequest,
  onClearNavigation,
}: {
  tab?: "sources" | "rules" | "overrides";
  focusProfileId?: string;
  navigationRequest?: NavigationTarget | null;
  onClearNavigation?: () => void;
}) {
  const t = useT();
  const [ruleKind, setRuleKind] = useState<"user" | "process" | "rulesets">("user");
  const [recovering, setRecovering] = useState(false);
  const [creatingOverride, setCreatingOverride] = useState(false);
  const [statuses, setStatuses] = useState<ProfileStatus[]>([]);
  const [profiles, setProfiles] = useState<Profile[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  const [url, setUrl] = useState("");
  const [canImport, setCanImport] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [dragOver, setDragOver] = useState(false);
  // 删除配置不可恢复（本地副本与绑定一并移除）：这一处值得一次确认，
  // 规则、规则集、自定义组等能重建或已有快照的删除不加。
  const [confirmRemove, setConfirmRemove] = useState<Profile | null>(null);
  const [pkgBusy, setPkgBusy] = useState<"export" | "preview" | "import" | null>(null);
  const [exportingPackage, setExportingPackage] = useState(false);
  const [pkgPreview, setPkgPreview] = useState<PackagePreview | null>(null);
  const packageOperation = useRef(false);
  const mounted = useRef(false);
  const readRevision = useRef(0);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      ++readRevision.current;
    };
  }, []);
  const previewId = pkgPreview?.id;
  useEffect(() => {
    if (previewId)
      return () => {
        void ipc.cancelConfigPackage(previewId).catch(() => {});
      };
  }, [previewId]);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const importingFiles = useRef(false);
  useEffect(() => {
    if (focusProfileId) setSelectedId(focusProfileId);
    if (navigationRequest?.control === "cb-config-recovery") setRecovering(true);
    if (navigationRequest?.control === "cb-import-profile") setImporting(true);
    if (navigationRequest?.control === "cb-user-rule") setRuleKind("user");
    if (navigationRequest?.control === "cb-process-rule") setRuleKind("process");
  }, [focusProfileId, navigationRequest]);

  const refresh = useCallback(async () => {
    if (!mounted.current) return;
    const revision = ++readRevision.current;
    const results = await Promise.allSettled([
      ipc.listProfiles(),
      ipc.activeProfileId(),
      ipc.profileStatuses(),
    ]);
    if (!mounted.current || revision !== readRevision.current) return;
    const [profiles, active, statuses] = results;
    if (profiles.status === "fulfilled") setProfiles(profiles.value);
    if (active.status === "fulfilled") setActiveId(active.value);
    if (statuses.status === "fulfilled") setStatuses(statuses.value);
    if (results.some((r) => r.status === "rejected"))
      notify.error(
        results
          .filter((r) => r.status === "rejected")
          .map((r) => (r as PromiseRejectedResult).reason)
          .join("; "),
        "profiles-read",
      );
    else void notify.resolve("profiles-read");
  }, []);

  useEffect(() => {
    refresh();
  }, [refresh]);

  // 后台调度器完成自动更新后刷新列表
  useEffect(() => {
    const un = ipc.onProfileUpdated(() => refresh());
    return subscriptionCleanup(un);
  }, [refresh]);

  const importProfiles = useCallback(
    async (tasks: Array<() => Promise<Profile>>) => {
      if (!tasks.length || importingFiles.current) return false;
      importingFiles.current = true;
      setBusy("import");
      try {
        let allSucceeded = true;
        for (const [index, task] of tasks.entries()) {
          // A transient read failure should still let the user import the profile.
          const previous = await ipc.activeProfileId().catch(() => undefined);
          const result = await notify.run(`profile-import-${index}`, "", task, undefined, {
            titleKey: "profiles.title",
            successCode: "import.done",
            // #632：导入成功不提供「选择节点」动作——节点页展示的是当前仍生效的旧
            // 订阅，会把用户引到错误的来源。只有首次导入（尚无激活配置）保留设置引导；
            // activeProfileId 读取失败（undefined）同样不产生带错误上下文的跳转。
            nextActions: previous === null ? ["continueSetup"] : [],
          });
          if (!result.ok) allSucceeded = false;
          else if (previous === null) {
            writeSetupProgress("pending");
            window.dispatchEvent(new CustomEvent("cb:profile-switched"));
          }
        }
        await refresh();
        if (mounted.current && allSucceeded) setImporting(false);
        return allSucceeded;
      } finally {
        importingFiles.current = false;
        if (mounted.current) setBusy(null);
      }
    },
    [refresh],
  );

  useEffect(() => {
    // 拖入文件按订阅导入，只在「订阅」标签页生效：规则 / 覆写页里拖文件不应被当成订阅。
    if (tab !== "sources") return;
    let un: (() => void) | undefined;
    let disposed = false;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        if (event.payload.type === "enter" || event.payload.type === "over") {
          setDragOver(true);
        } else if (event.payload.type === "leave") {
          setDragOver(false);
        } else if (event.payload.type === "drop") {
          setDragOver(false);
          void importProfiles(event.payload.paths.map((path) => () => ipc.importProfileFile(path)));
        }
      })
      .then((u) => {
        if (disposed) u();
        else un = u;
      })
      .catch((error) => {
        if (!disposed) notify.error(error, "profile-file-import");
      });
    return () => {
      disposed = true;
      setDragOver(false);
      un?.();
    };
  }, [importProfiles, tab]);

  const run = async (key: string, fn: () => Promise<unknown>) => {
    setBusy(key);
    try {
      await notify.run(`profile-${key}`, t("profiles.title"), fn, undefined, {
        feedback: /^(update|activate|remove|interval|rename)-/.test(key) ? "error-only" : "task",
        titleKey: "profiles.title",
      });
      // 切换配置由后端的 profile://switched 事件通知各页（App 转发），这里不再重复发 DOM 事件。
      if (!mounted.current) return;
      await refresh();
    } finally {
      if (mounted.current) setBusy(null);
    }
  };

  const runPackageOperation = async (
    operation: "export" | "preview" | "import",
    run: () => Promise<void>,
  ) => {
    if (packageOperation.current) return;
    packageOperation.current = true;
    setPkgBusy(operation);
    try {
      await run();
    } catch (error) {
      const code = error instanceof Error ? error.message : String(error);
      const titleKey = (
        code.startsWith("pkg.error") && translate(code) ? code : "pkg.errorCommit"
      ) as TKey;
      notify.error(error, `pkg-${operation}`, titleKey);
    } finally {
      packageOperation.current = false;
      if (mounted.current) setPkgBusy(null);
    }
  };
  const exportPackage = () =>
    runPackageOperation("export", async () => {
      const saved = await ipc.exportConfigPackage();
      if (mounted.current) setExportingPackage(false);
      if (saved) notify.success("pkg.exported", "pkg-export");
      else void notify.resolve("pkg-export");
    });
  const importPackage = () =>
    runPackageOperation("preview", async () => {
      const preview = await ipc.previewConfigPackage();
      void notify.resolve("pkg-preview");
      if (!preview) return;
      if (!mounted.current) {
        await ipc.cancelConfigPackage(preview.id);
        return;
      }
      setPkgPreview(preview);
    });
  const confirmImport = () =>
    runPackageOperation("import", async () => {
      if (!pkgPreview) return;
      try {
        await ipc.importConfigPackage(pkgPreview.id);
        notify.success("pkg.imported", "pkg-import");
      } finally {
        // The backend consumes the preview even if commit fails. Retry starts
        // with a fresh preview and current conflict counts.
        if (mounted.current) setPkgPreview(null);
      }
    });
  const closeExportPackage = () => {
    if (!packageOperation.current) setExportingPackage(false);
  };
  const closeImportPackage = () => {
    if (!packageOperation.current) setPkgPreview(null);
  };
  const chosenFiles = (files: FileList | null) => {
    if (!files?.length) return;
    void importProfiles(
      Array.from(
        files,
        (file) => async () =>
          ipc.importProfileContent(file.name.replace(/\.[^.]+$/, ""), await file.text()),
      ),
    );
  };

  const selected =
    profiles.find((p) => p.id === selectedId) ??
    profiles.find((p) => p.id === activeId) ??
    profiles[0];
  useEffect(() => {
    if (focusProfileId && selected?.id === focusProfileId) {
      const frame = requestAnimationFrame(() =>
        document.getElementById("cb-profile-detail")?.focus(),
      );
      return () => cancelAnimationFrame(frame);
    }
  }, [focusProfileId, selected?.id]);
  const importUrl = async () => {
    if (!canImport) return;
    if ((await importProfiles([() => ipc.importProfileUrl(url.trim())])) && mounted.current)
      setUrl("");
  };
  return (
    <div className="cb-profiles-page">
      <div className="cb-config-bar">
        <p className="cb-config-hint">
          {t(
            tab === "overrides"
              ? "ov.hint"
              : tab === "rules"
                ? ruleKind === "user"
                  ? "ur.hint"
                  : ruleKind === "process"
                    ? "pr.hint"
                    : "rs.hint"
                : "studio.configHint",
          )}
        </p>
        <div className="cb-config-actions">
          {tab === "overrides" && (
            <Button variant="primary" onClick={() => setCreatingOverride(true)}>
              {t("ov.create")}
            </Button>
          )}
          {tab === "rules" && (
            <SegmentedControl
              size="compact"
              label={t("studio.routingRules")}
              value={ruleKind}
              onChange={(next) => {
                onClearNavigation?.();
                setRuleKind(next);
              }}
              options={[
                { value: "user", label: t("ur.title") },
                { value: "process", label: t("studio.processRules") },
                { value: "rulesets", label: t("rs.title") },
              ]}
            />
          )}
          {tab === "sources" && (
            <>
              {/* #538：低频操作（换机迁移 ×2、历史回滚）收进「备份与迁移」，
                  主链路「添加订阅」作为唯一 primary 不与低频按钮平铺。 */}
              <PopoverPanel
                label={t("settings.backupMigrate")}
                trigger={
                  <Button className="cb-backup-trigger" disabled={pkgBusy !== null}>
                    {t("settings.backupMigrate")}
                    <Icon name="chevron" />
                  </Button>
                }
              >
                {(close) => (
                  <div className="cb-backup-menu">
                    <ButtonBase
                      className="cb-backup-menu-item"
                      onClick={() => {
                        close();
                        setExportingPackage(true);
                      }}
                      disabled={pkgBusy !== null}
                    >
                      <span className="cb-backup-menu-icon">
                        <Icon name="download" size={14} />
                      </span>
                      <span className="cb-backup-menu-copy">
                        <span className="cb-backup-menu-title">{t("backup.exportEntry")}</span>
                        <span className="cb-backup-menu-hint">{t("backup.exportEntryHint")}</span>
                      </span>
                    </ButtonBase>
                    <ButtonBase
                      className="cb-backup-menu-item"
                      onClick={() => {
                        close();
                        void importPackage();
                      }}
                      disabled={pkgBusy !== null}
                    >
                      <span className="cb-backup-menu-icon">
                        <Icon name="upload" size={14} />
                      </span>
                      <span className="cb-backup-menu-copy">
                        <span className="cb-backup-menu-title">{t("backup.importEntry")}</span>
                        <span className="cb-backup-menu-hint">{t("backup.importEntryHint")}</span>
                      </span>
                    </ButtonBase>
                    <div className="cb-backup-menu-sep" />
                    <ButtonBase
                      className="cb-backup-menu-item"
                      onClick={() => {
                        close();
                        setRecovering(true);
                      }}
                    >
                      <span className="cb-backup-menu-icon">
                        <Icon name="refresh" size={14} />
                      </span>
                      <span className="cb-backup-menu-copy">
                        <span className="cb-backup-menu-title">{t("backup.title")}</span>
                        <span className="cb-backup-menu-hint">{t("backup.menuHint")}</span>
                      </span>
                    </ButtonBase>
                  </div>
                )}
              </PopoverPanel>
              <Button variant="primary" onClick={() => setImporting(true)}>
                <Icon name="download" />
                {t("studio.importSource")}
              </Button>
            </>
          )}
        </div>
      </div>
      {recovering && (
        <ConfigRecovery onClose={() => setRecovering(false)} onRestored={() => void refresh()} />
      )}
      {exportingPackage && (
        <Modal
          open
          footer={
            <div className="actions">
              <Button onClick={closeExportPackage} disabled={pkgBusy !== null}>
                {t("ov.cancel")}
              </Button>
              <Button
                variant="primary"
                loading={pkgBusy === "export"}
                onClick={() => void exportPackage()}
              >
                {t("pkg.chooseSave")}
              </Button>
            </div>
          }
          closeDisabled={pkgBusy !== null}
          title={t("pkg.export")}
          onCancel={closeExportPackage}
        >
          <p className="cb-control-note">{t("pkg.exportHint")}</p>
        </Modal>
      )}
      {pkgPreview && (
        <Modal
          open
          footer={
            <div className="actions">
              <Button onClick={closeImportPackage} disabled={pkgBusy !== null}>
                {t("ov.cancel")}
              </Button>
              <Button
                variant="primary"
                disabled={!!pkgPreview.report.policy_conflicts}
                loading={pkgBusy === "import"}
                onClick={() => void confirmImport()}
              >
                {t("pkg.import")}
              </Button>
            </div>
          }
          closeDisabled={pkgBusy !== null}
          title={t("pkg.import")}
          onCancel={closeImportPackage}
        >
          <p className="cb-control-note">
            {t("pkg.report", {
              added: pkgPreview.report.added_profiles,
              replaced: pkgPreview.report.replaced_profiles,
              addedOv: pkgPreview.report.added_overrides,
              replacedOv: pkgPreview.report.replaced_overrides,
            })}
          </p>
          <p className="cb-control-note">
            {t("pkg.policiesReport", {
              process: pkgPreview.report.added_process_rules ?? 0,
              replacedProcess: pkgPreview.report.replaced_process_rules ?? 0,
              sets: pkgPreview.report.added_rule_sets ?? 0,
              replacedSets: pkgPreview.report.replaced_rule_sets ?? 0,
            })}
          </p>
          {!!pkgPreview.report.same_name_items && (
            <p className="cb-control-note">
              {t("pkg.sameNames", { n: pkgPreview.report.same_name_items })}
            </p>
          )}
          {!!pkgPreview.report.unverified_targets && (
            <p className="cb-control-note">
              {t("pkg.targetsPending", { n: pkgPreview.report.unverified_targets })}
            </p>
          )}
          {!!pkgPreview.report.policy_conflicts && (
            <p role="alert" className="cb-control-note">
              {t("pkg.conflicts", { n: pkgPreview.report.policy_conflicts })}
            </p>
          )}
          <details>
            <summary>{t("pkg.scope")}</summary>
            <p className="cb-control-note">{t("pkg.range")}</p>
            <p className="cb-control-note">{t("pkg.importHint")}</p>
          </details>
          <p className="cb-control-note">
            {t(pkgPreview.report.selects_profile ? "pkg.selectsProfile" : "pkg.keepsProfile")}
          </p>
        </Modal>
      )}
      <input
        ref={fileInputRef}
        type="file"
        accept=".yaml,.yml,.txt,.conf"
        multiple
        hidden
        onChange={(e) => {
          void chosenFiles(e.target.files);
          e.target.value = "";
        }}
      />
      {tab === "sources" && dragOver && (
        <div className="cb-drop-indicator">{t("profiles.dropHint")}</div>
      )}
      {tab === "overrides" ? (
        <OverridePanel
          createOpen={creatingOverride}
          onCreateClose={() => setCreatingOverride(false)}
          profiles={profiles}
          activeId={activeId}
          onChanged={refresh}
        />
      ) : tab === "rules" ? (
        ruleKind === "user" ? (
          <UserRules
            preset={
              navigationRequest?.control === "cb-user-rule" ? navigationRequest.source : undefined
            }
          />
        ) : ruleKind === "process" ? (
          <ProcessRules
            presetProcess={
              navigationRequest?.control === "cb-process-rule"
                ? navigationRequest?.source
                : undefined
            }
          />
        ) : (
          <RuleSets />
        )
      ) : profiles.length === 0 ? (
        <div className="cb-empty">
          <Icon name="document" size={26} />
          <h2>{t("profiles.empty")}</h2>
          <p>{t("profiles.dropHint")}</p>
          <Button className="mt-4" onClick={() => setImporting(true)}>
            {t("studio.importSource")}
          </Button>
        </div>
      ) : (
        <div className="cb-context-layout">
          <nav className="cb-context-nav" aria-label={t("studio.sources")}>
            <div className="cb-context-scroll cb-profile-list">
              {profiles.map((profile) => {
                const tr = profile.traffic;
                const used = tr ? tr.upload + tr.download : 0;
                const pct = tr && tr.total > 0 ? Math.min(100, (used / tr.total) * 100) : 0;
                return (
                  <ButtonBase
                    key={profile.id}
                    className={`cb-profile-list-item ${profile.id === selected?.id ? "active" : ""}`}
                    aria-current={profile.id === selected?.id ? "page" : undefined}
                    onClick={() => setSelectedId(profile.id)}
                  >
                    <span className="cb-profile-item-head">
                      <span className="cb-profile-item-name">{profile.name}</span>
                      {profile.id === activeId && (
                        <span className="cb-profile-active-pill">{t("profiles.inUse")}</span>
                      )}
                    </span>
                    <small className="cb-profile-item-meta">
                      <span>
                        {profile.kind === "remote" ? t("profiles.remote") : t("profiles.local")}
                      </span>
                      <span>{fmtTime(profile.last_updated, t)}</span>
                    </small>
                    {tr && tr.total > 0 && (
                      <span className="cb-profile-quota-track" aria-hidden="true">
                        <span style={{ width: `${pct}%` }} />
                      </span>
                    )}
                  </ButtonBase>
                );
              })}
            </div>
          </nav>
          <div className="cb-profile-detail" id="cb-profile-detail" tabIndex={-1}>
            {selected && (
              <ProfileCard
                key={selected.id}
                profile={selected}
                status={statuses.find((s) => s.id === selected.id)}
                active={selected.id === activeId}
                busy={busy !== null}
                onUpdate={() => run(`update-${selected.id}`, () => ipc.updateProfile(selected.id))}
                onActivate={() =>
                  run(`activate-${selected.id}`, () => ipc.setActiveProfile(selected.id))
                }
                onRemove={() => setConfirmRemove(selected)}
                onSetInterval={(min) =>
                  run(`interval-${selected.id}`, () => ipc.setProfileInterval(selected.id, min))
                }
                onRename={(name) =>
                  run(`rename-${selected.id}`, () => ipc.renameProfile(selected.id, name))
                }
              />
            )}
          </div>
        </div>
      )}
      {confirmRemove && (
        <Modal
          open
          title={t("profiles.remove")}
          okText={t("profiles.remove")}
          cancelText={t("common.cancel")}
          okButtonProps={{ tone: "danger" }}
          onCancel={() => setConfirmRemove(null)}
          onOk={async () => {
            const target = confirmRemove;
            try {
              await run(`remove-${target.id}`, () => ipc.removeProfile(target.id));
            } finally {
              if (mounted.current) setConfirmRemove(null);
            }
          }}
          closeDisabled={busy !== null}
        >
          <p className="cb-control-note">{t("profiles.removeConfirm")}</p>
          <p>
            <b>{confirmRemove.name}</b>
          </p>
        </Modal>
      )}
      {importing && (
        <Modal
          open
          footer={
            <div className="actions">
              <Button disabled={busy !== null} onClick={() => fileInputRef.current?.click()}>
                {t("profiles.importFile")}
              </Button>
              <Button
                variant="primary"
                disabled={!canImport || !url.trim() || busy !== null}
                onClick={importUrl}
              >
                {busy === "import" ? t("profiles.importing") : t("profiles.import")}
              </Button>
            </div>
          }
          closeDisabled={busy !== null}
          title={t("studio.importSource")}
          onCancel={() => setImporting(false)}
        >
          <p className="cb-control-note">{t("profiles.dropHint")}</p>
          <label htmlFor="profile-url">{t("profiles.sourceLabel")}</label>
          <p id="profile-source-hint" className="cb-control-note">
            {t("profiles.sourceHint")}
          </p>
          <textarea
            id="profile-url"
            rows={4}
            aria-describedby="profile-source-hint"
            spellCheck={false}
            autoCapitalize="off"
            autoCorrect="off"
            style={{ width: "100%", resize: "vertical", minHeight: 96, maxHeight: 240 }}
            value={url}
            onChange={(e) => {
              setCanImport(false);
              setUrl(e.target.value);
            }}
            onKeyDown={(e) => {
              if (
                e.key === "Enter" &&
                (e.ctrlKey || e.metaKey) &&
                canImport &&
                url.trim() &&
                busy === null
              ) {
                e.preventDefault();
                void importUrl();
              }
            }}
            className="cb-input cb-selectable"
          />
          <ImportCompatibility content={url} onReady={setCanImport} />
        </Modal>
      )}
    </div>
  );
}

function ProfileCard({
  profile,
  status,
  active,
  busy,
  onUpdate,
  onActivate,
  onRemove,
  onSetInterval,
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
  onRename: (name: string) => void;
}) {
  const t = useT();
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
                className="cb-input cb-selectable"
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
              ? ` · ${profile.override_ids.length} ${t("studio.overrides")}`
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
                      used: fmtBytesLocal(used),
                      total: fmtBytesLocal(traffic.total),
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
                options={[
                  { value: 0, label: t("profiles.autoOff") },
                  ...[360, 720, 1440].map((min) => ({
                    value: min,
                    label: t("profiles.autoH", { n: min / 60 }),
                  })),
                ]}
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
