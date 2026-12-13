export type SetupProgress = "pending" | "complete" | null;
const PROGRESS_KEY = "crossbow:first-connection";

function browserStorage(): Storage | null {
  // 首页在首次渲染时读取进度（useState 初始化器）。存储不可用（被策略禁用、
  // 隐私模式、配额）时按「没有进度」处理，不能让整页在渲染期抛错（#753）。
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

export function readSetupProgress(storage: Storage | null = browserStorage()): SetupProgress {
  try {
    const value = storage?.getItem(PROGRESS_KEY);
    return value === "pending" || value === "complete" ? value : null;
  } catch {
    return null;
  }
}

export function writeSetupProgress(
  progress: NonNullable<SetupProgress>,
  storage: Storage | null = browserStorage(),
): void {
  try {
    storage?.setItem(PROGRESS_KEY, progress);
  } catch {
    /* 写不进去只影响下次启动的引导，不影响本次使用 */
  }
}

export function nextSetupStep({
  progress,
  configured,
  installed,
  coreState,
  takeoverAvailable,
  takeoverEnabled,
}: {
  progress: SetupProgress;
  configured: boolean;
  installed: boolean;
  coreState: "Stopped" | "Starting" | "Running" | "Crashed";
  takeoverAvailable: boolean;
  takeoverEnabled: boolean;
}) {
  if (!configured) return "import";
  if (progress !== "pending") return null;
  if (coreState === "Starting") return "start";
  if (coreState !== "Running") return installed ? "start" : "download";
  if (takeoverAvailable && !takeoverEnabled) return "takeover";
  return "verify";
}

/** 端口变更后的旧失败不能再引导修改当前端口；不以文案猜测故障原因。 */
export function isPortUnavailable(error: unknown, port: number | undefined): boolean {
  return (
    !!error &&
    typeof error === "object" &&
    "kind" in error &&
    error.kind === "portUnavailable" &&
    "port" in error &&
    error.port === port
  );
}
