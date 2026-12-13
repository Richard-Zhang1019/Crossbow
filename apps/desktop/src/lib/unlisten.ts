/**
 * 页面卸载时统一退订；注册和退订均可能失败，收尾错误不再打扰已卸载页面。
 * 必须在注册时就处理拒绝（下方 subscriptionCleanup 或调用方的 catch），
 * 不能只等到 cleanup 才处理。
 */
export function unsubscribe(promise: Promise<() => void>): void {
  void promise.then((off) => off()).catch(() => {});
}

/**
 * 非关键监听：在注册当下处理拒绝，而非等卸载后才挂 catch。
 * 已有数据的初始读取/轮询继续兜底；返回统一的卸载动作。
 * 需要把注册失败报告出去的调用方传 onError（默认静默）。
 */
export function subscriptionCleanup(
  promise: Promise<() => void>,
  onError?: (error: unknown) => void,
): () => void {
  void promise.catch((error) => {
    onError?.(error);
  });
  return () => unsubscribe(promise);
}

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

export interface SubscriptionGroup {
  /** 全部监听就绪（或重试耗尽）后 resolve，永不 reject。 */
  ready: Promise<void>;
  /** 退订已注册的监听并停止重试；在 ready 之前调用也可以。 */
  cancel(): void;
}

/**
 * 并行注册一组「必须先就绪」的监听。调用方把 ready 当作功能的前置条件
 * （首页验证连接、诊断检查），所以 ready 不能是 rejected 的 Promise：
 * 那会让这些功能到重启前都不可用（#753）。单个注册失败不拖垮其余，
 * 按间隔重试；重试耗尽则放弃该监听并照常就绪。
 */
export function subscribeAll(
  tasks: readonly (() => Promise<() => void>)[],
  {
    retries = 3,
    delayMs = 1000,
    sleep: wait = sleep,
  }: {
    retries?: number;
    delayMs?: number;
    sleep?: (ms: number) => Promise<void>;
  } = {},
): SubscriptionGroup {
  const registered: (() => void)[] = [];
  const abortWaits = new Set<() => void>();
  let cancelled = false;
  const cancellableWait = (ms: number): Promise<void> => {
    if (cancelled) return Promise.resolve();
    if (wait === sleep) {
      return new Promise<void>((resolve) => {
        const stop = () => {
          clearTimeout(timer);
          abortWaits.delete(stop);
          resolve();
        };
        const timer = setTimeout(stop, ms);
        abortWaits.add(stop);
      });
    }
    return new Promise<void>((resolve) => {
      const stop = () => {
        abortWaits.delete(stop);
        resolve();
      };
      abortWaits.add(stop);
      void wait(ms)
        .catch(() => {})
        .finally(stop);
    });
  };
  const register = async (task: () => Promise<() => void>, attempt: number): Promise<void> => {
    if (cancelled) return;
    try {
      const unlisten = await task();
      if (cancelled) unlisten();
      else registered.push(unlisten);
    } catch {
      if (cancelled || attempt >= retries) return;
      await cancellableWait(delayMs);
      await register(task, attempt + 1);
    }
  };
  return {
    ready: Promise.all(tasks.map((task) => register(task, 0))).then(() => {}),
    cancel() {
      cancelled = true;
      for (const stop of [...abortWaits]) stop();
      for (const unlisten of registered.splice(0)) {
        try {
          unlisten();
        } catch {
          /* 退订失败不再打扰已卸载页面 */
        }
      }
    },
  };
}
