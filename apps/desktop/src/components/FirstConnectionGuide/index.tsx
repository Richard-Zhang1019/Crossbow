import { useCallback, useEffect, useRef, useState, type MutableRefObject } from "react";
import { Button, ButtonBase } from "@/components/Button";
import { Icon } from "@/components/Icon";
import { useT } from "@/i18n/i18n";
import { navigateTo, type NavigationTarget } from "@/lib/workflow";
import { useOperationNotice } from "@/notifications/NotificationProvider";
import { notify } from "@/notifications/service";
import {
  isPortUnavailable,
  nextSetupStep,
  readSetupProgress,
  writeSetupProgress,
  type SetupProgress,
} from "@/pages/Home/firstConnection";
import {
  ipc,
  type CoreStatus,
  type EngineConfigView,
  type PlatformCapabilities,
} from "@/services/ipc";

export interface FirstConnectionGuideState {
  setupStep: ReturnType<typeof nextSetupStep>;
  setupOperation: "download" | "start" | "verify" | null;
  downloadRunning: boolean;
  downloadFailed: boolean;
  portBlocked: boolean;
  verificationFailed: boolean;
  verifying: boolean;
  verified: boolean;
  showVerifyAction: boolean;
  verifyDisabled: boolean;
  runSetup: (operation: "download" | "start" | "verify") => Promise<void>;
}

/** 首次连接引导状态机：跟踪导入、内核下载、启动端口冲突与连通性验证。 */
export function useFirstConnectionGuide({
  capabilities,
  connectionRevision,
  listeners,
  setupRequest,
  activeId,
  engine,
  coreState,
  routingEnabled,
  canControl,
  needsProfile,
  engineReadFailed,
  busy,
  setBusy,
  refresh,
  isAlive,
}: {
  capabilities: PlatformCapabilities | null;
  connectionRevision: MutableRefObject<number>;
  listeners: Promise<void> | null;
  setupRequest: NavigationTarget | null;
  activeId: string | null;
  engine: EngineConfigView | null;
  coreState: CoreStatus["state"];
  routingEnabled: boolean;
  canControl: boolean;
  needsProfile: boolean;
  engineReadFailed: boolean;
  busy: boolean;
  setBusy: (busy: boolean) => void;
  refresh: (force?: boolean) => Promise<void>;
  isAlive: () => boolean;
}): FirstConnectionGuideState {
  const t = useT();
  const [setupProgress, setSetupProgress] = useState(readSetupProgress);
  const [setupOperation, setSetupOperation] = useState<"download" | "start" | "verify" | null>(
    null,
  );
  const [portConflict, setPortConflict] = useState<number | null>(null);
  const [verification, setVerification] = useState<{
    revision: number;
    profileId: string | null;
    reachable: boolean;
  } | null>(null);
  const installNotice = useOperationNotice("core-download");
  const mixedPort = engine?.mixed_port;

  const setProgress = useCallback((progress: NonNullable<SetupProgress>) => {
    writeSetupProgress(progress);
    setSetupProgress(progress);
  }, []);

  const handledSetupRequest = useRef<NavigationTarget | null>(null);
  useEffect(() => {
    if (needsProfile) setProgress("pending");
    if (setupRequest && setupRequest !== handledSetupRequest.current && canControl) {
      handledSetupRequest.current = setupRequest;
      if (
        readSetupProgress() !== "complete" ||
        coreState === "Stopped" ||
        coreState === "Crashed"
      ) {
        setProgress("pending");
      }
    }
  }, [needsProfile, setupRequest, canControl, coreState, setProgress]);

  const setupStep = needsProfile
    ? "import"
    : canControl && capabilities && !engineReadFailed && engine
      ? nextSetupStep({
          progress: setupProgress,
          configured: !!activeId,
          installed: engine.core_installed,
          coreState,
          takeoverAvailable: capabilities.system_proxy || capabilities.tun,
          takeoverEnabled: routingEnabled,
        })
      : null;

  const currentVerification =
    verification?.revision === connectionRevision.current &&
    verification.profileId === activeId &&
    canControl &&
    coreState === "Running"
      ? verification
      : null;
  const downloadRunning = installNotice?.kind === "progress";
  const downloadFailed = setupStep === "download" && installNotice?.kind === "error";
  const portBlocked = setupStep === "start" && portConflict === mixedPort;
  const verificationFailed = setupStep === "verify" && currentVerification?.reachable === false;
  const verifying = setupOperation === "verify";
  const verified = currentVerification?.reachable === true;
  // 测试入口在首次连接的最后一步出现；通过后留在标题行显示结果，直到连接关系变化。
  const showVerifyAction = setupStep === "verify" || !!currentVerification;
  const verifyDisabled = busy || !listeners || verifying;

  const runSetup = async (operation: "download" | "start" | "verify") => {
    if (setupOperation || busy || !engine || (operation === "verify" && !listeners)) return;
    setSetupOperation(operation);
    if (operation !== "verify") setBusy(true);
    try {
      if (operation === "download") {
        try {
          await ipc.coreInstall(engine.engine);
        } catch {
          // Download failures and progress use the backend operation notice.
        }
      } else if (operation === "start") {
        setPortConflict(null);
        await notify.run(
          "setup-core-start",
          t("setup.startAction"),
          async () => {
            try {
              await ipc.coreStart();
            } catch (error) {
              // 只消费本次启动在实际绑定失败处给出的分类，不作迟到的端口探测。
              if (isAlive())
                setPortConflict(isPortUnavailable(error, mixedPort) ? (mixedPort ?? null) : null);
              throw error;
            }
          },
          undefined,
          { feedback: "error-only", titleKey: "setup.startAction" },
        );
      } else {
        await listeners;
        if (!isAlive()) return;
        const revision = connectionRevision.current;
        setVerification(null);
        const outcome = await notify.run(
          "setup-verify",
          t("setup.verifyAction"),
          () => ipc.testSite("github"),
          undefined,
          { feedback: "error-only", titleKey: "setup.verifyAction" },
        );
        if (!isAlive() || revision !== connectionRevision.current) return;
        const reachable = outcome.ok && outcome.value.status === "ok";
        setVerification({ revision, profileId: activeId, reachable });
        if (reachable) setProgress("complete");
      }
    } catch (error) {
      if (isAlive()) notify.error(error, "setup-verify");
    } finally {
      if (isAlive()) {
        if (operation !== "verify") await refresh(true);
        setSetupOperation(null);
        if (operation !== "verify") setBusy(false);
      }
    }
  };

  return {
    setupStep,
    setupOperation,
    downloadRunning,
    downloadFailed,
    portBlocked,
    verificationFailed,
    verifying,
    verified,
    showVerifyAction,
    verifyDisabled,
    runSetup,
  };
}

/** 标题行右侧的连通性验证入口。 */
export function FirstConnectionVerifyAction({ guide }: { guide: FirstConnectionGuideState }) {
  const t = useT();
  if (!guide.showVerifyAction) return null;
  return (
    <div className="cb-home-lead-meta">
      <ButtonBase
        className="cb-path-test"
        title={t("setup.verifyHint")}
        aria-describedby="cb-verify-scope"
        disabled={guide.verifyDisabled}
        aria-busy={guide.verifying || undefined}
        onClick={() => void guide.runSetup("verify")}
      >
        <Icon
          name={guide.verified ? "check" : guide.verificationFailed ? "refresh" : "activity"}
          size={13}
        />
        {/* 标签即结果；live 让读屏在按钮保持焦点时也能读到变化。 */}
        <span aria-live="polite">
          {t(
            guide.verifying
              ? "setup.verifying"
              : guide.verified
                ? "setup.verified"
                : guide.verificationFailed
                  ? "setup.retryVerify"
                  : "setup.verifyAction",
          )}
        </span>
      </ButtonBase>
      <span id="cb-verify-scope" hidden>
        {t("setup.verifyHint")}
      </span>
    </div>
  );
}

/** 端口冲突与导入引导提示区。 */
export function FirstConnectionNotices({ guide }: { guide: FirstConnectionGuideState }) {
  const t = useT();
  return (
    <>
      {guide.portBlocked && (
        <div className="cb-home-note">
          <p role="status">{t("setup.portConflict")}</p>
          <Button
            size="small"
            onClick={() =>
              navigateTo({
                page: "settings",
                settingSection: "network",
                control: "cb-port-setting",
              })
            }
          >
            {t("setup.editPort")}
          </Button>
        </div>
      )}
      {guide.setupStep === "import" && (
        <div className="cb-home-import">
          <Button
            variant="primary"
            size="small"
            onClick={() => navigateTo({ page: "profiles", control: "cb-import-profile" })}
          >
            <Icon name="download" size={13} />
            {t("setup.importAction")}
          </Button>
          <p>{t("setup.importHint")}</p>
        </div>
      )}
    </>
  );
}

/** 连接路径内核卡片内的下载 / 启动按钮。 */
export function FirstConnectionCoreAction({
  guide,
  coreState,
  busy,
}: {
  guide: FirstConnectionGuideState;
  coreState: CoreStatus["state"];
  busy: boolean;
}) {
  const t = useT();
  if (guide.setupStep !== "download" && guide.setupStep !== "start") return null;
  const step = guide.setupStep;
  return (
    <Button
      size="small"
      loading={
        guide.setupOperation === step ||
        (step === "download" ? guide.downloadRunning : coreState === "Starting")
      }
      disabled={busy}
      onClick={() => void guide.runSetup(step)}
    >
      {t(guide.downloadFailed ? "setup.retryDownload" : `setup.${step}Action`)}
    </Button>
  );
}
