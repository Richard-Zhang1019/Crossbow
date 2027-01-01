// Pure editing-baseline state machine for optimistic-lock editors (#985).
// Separates display-list refreshes from the editing baseline captured when a draft opens.

export interface DraftBaselineSnapshot<T> {
  items: T[];
  context?: string;
}

export interface DraftBaselineState<T> {
  active: boolean;
  baseline: DraftBaselineSnapshot<T> | null;
  stale: boolean;
  staleDismissed: boolean;
  lastStaleKey: string | null;
}

export interface ReconcileResult<T> {
  state: DraftBaselineState<T>;
  changed: boolean;
  shouldNotify: boolean;
}

function snapshotKey<T>(snapshot: DraftBaselineSnapshot<T>): string {
  return JSON.stringify({
    items: snapshot.items,
    context: snapshot.context ?? null,
  });
}

function cloneSnapshot<T>(snapshot: DraftBaselineSnapshot<T>): DraftBaselineSnapshot<T> {
  return {
    items: snapshot.items,
    ...(snapshot.context !== undefined ? { context: snapshot.context } : {}),
  };
}

export function createDraftBaselineState<T>(): DraftBaselineState<T> {
  return {
    active: false,
    baseline: null,
    stale: false,
    staleDismissed: false,
    lastStaleKey: null,
  };
}

export function openDraftBaseline<T>(
  snapshot: DraftBaselineSnapshot<T> | null,
): DraftBaselineState<T> {
  return {
    active: true,
    baseline: snapshot ? cloneSnapshot(snapshot) : null,
    stale: false,
    staleDismissed: false,
    lastStaleKey: null,
  };
}

export function closeDraftBaseline<T>(): DraftBaselineState<T> {
  return createDraftBaselineState<T>();
}

export function dismissStaleWarning<T>(state: DraftBaselineState<T>): DraftBaselineState<T> {
  if (!state.active || !state.stale || state.staleDismissed) return state;
  return {
    ...state,
    staleDismissed: true,
  };
}

// A retry may pick up changes outside the draft, but must never authorize
// replacing edits to the same item (including deletion) or a changed source.
export function reconcileFailedSave<T extends { id: string }>(
  state: DraftBaselineState<T>,
  next: DraftBaselineSnapshot<T>,
  draftId: string,
): ReconcileResult<T> {
  const baseline = state.baseline;
  const itemKey = (items: T[]) => JSON.stringify(items.find((item) => item.id === draftId));
  if (
    state.active &&
    baseline &&
    baseline.context === next.context &&
    itemKey(baseline.items) === itemKey(next.items)
  ) {
    return reconcileBackgroundSnapshot({ ...state, baseline: cloneSnapshot(next) }, next);
  }
  const result = reconcileBackgroundSnapshot(state, next);
  if (result.state.staleDismissed) {
    return { ...result, state: { ...result.state, staleDismissed: false } };
  }
  return result;
}

export function reconcileBackgroundSnapshot<T>(
  state: DraftBaselineState<T>,
  next: DraftBaselineSnapshot<T>,
): ReconcileResult<T> {
  if (!state.active) {
    return { state, changed: false, shouldNotify: false };
  }
  if (state.baseline === null) {
    return {
      state: {
        ...state,
        baseline: cloneSnapshot(next),
      },
      changed: false,
      shouldNotify: false,
    };
  }
  const baseKey = snapshotKey(state.baseline);
  const nextKey = snapshotKey(next);
  if (baseKey === nextKey) {
    if (!state.stale && !state.staleDismissed && state.lastStaleKey === null) {
      return { state, changed: false, shouldNotify: false };
    }
    return {
      state: {
        ...state,
        stale: false,
        staleDismissed: false,
        lastStaleKey: null,
      },
      changed: false,
      shouldNotify: false,
    };
  }
  const isNewChange = state.lastStaleKey !== nextKey;
  return {
    state: {
      ...state,
      stale: true,
      staleDismissed: isNewChange ? false : state.staleDismissed,
      lastStaleKey: nextKey,
    },
    changed: true,
    shouldNotify: isNewChange,
  };
}
