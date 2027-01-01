import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { reportDiagError } from "@/lib/diagLog";
import { subscriptionCleanup } from "@/lib/unlisten";
import { notify, resolveRestartHints } from "@/notifications/service";
import {
  ipc,
  type CoreStatus,
  type EngineConfigView,
  type Profile,
  type UpdateState,
} from "@/services/ipc";

export interface TunStatusView {
  enabled: boolean;
  ready: boolean;
  canRevoke?: boolean;
  coreRunning: boolean;
}

export interface RefreshOptions {
  joinInFlight?: boolean;
  throwOnError?: boolean;
}

export interface ProfilesSnapshot {
  profiles: Profile[];
  activeProfileId: string | null;
}

export interface DesktopStateValue {
  coreStatus: CoreStatus | null;
  refreshCoreStatus: (options?: RefreshOptions) => Promise<CoreStatus | null>;
  profiles: Profile[];
  activeProfileId: string | null;
  profilesLoaded: boolean;
  profilesError: unknown | null;
  refreshProfiles: (options?: RefreshOptions) => Promise<ProfilesSnapshot | null>;
  engineConfig: EngineConfigView | null;
  refreshEngineConfig: (options?: RefreshOptions) => Promise<EngineConfigView | null>;
  tunStatus: TunStatusView | null;
  refreshTunStatus: (options?: RefreshOptions) => Promise<TunStatusView | null>;
  updateState: UpdateState | null;
  refreshUpdateState: (options?: RefreshOptions) => Promise<UpdateState | null>;
  commitUpdateState: (state: UpdateState | null) => void;
  listenersReady: Promise<void>;
  subscribeCoreStatus: (cb: (status: CoreStatus) => void) => () => void;
  subscribeTunStatus: (cb: (enabled: boolean) => void) => () => void;
  subscribeEngineChanged: (cb: (engine: string) => void) => () => void;
  subscribeProfileSwitched: (cb: (id: string) => void) => () => void;
  subscribeProfileUpdated: (cb: (id: string) => void) => () => void;
  notifyProfileSwitched: (id?: string) => void;
}

const DesktopStateContext = createContext<DesktopStateValue | null>(null);

function addSubscriber<T>(setRef: React.MutableRefObject<Set<T>>, cb: T): () => void {
  const set = setRef.current;
  set.add(cb);
  return () => {
    set.delete(cb);
  };
}

export function DesktopStateProvider({ children }: { children: React.ReactNode }) {
  const [coreStatus, setCoreStatus] = useState<CoreStatus | null>(null);
  const [profiles, setProfiles] = useState<Profile[]>([]);
  const [activeProfileId, setActiveProfileId] = useState<string | null>(null);
  const [profilesLoaded, setProfilesLoaded] = useState(false);
  const [profilesError, setProfilesError] = useState<unknown | null>(null);
  const [engineConfig, setEngineConfig] = useState<EngineConfigView | null>(null);
  const [tunStatus, setTunStatus] = useState<TunStatusView | null>(null);
  const [updateState, setUpdateState] = useState<UpdateState | null>(null);

  const alive = useRef(true);
  const profileRev = useRef(0);
  const coreEventRev = useRef(0);
  const tunEventRev = useRef(0);
  const latestTunEvent = useRef<boolean | null>(null);
  const updateEventRev = useRef(0);

  const coreInFlight = useRef<Promise<CoreStatus> | null>(null);
  const profilesInFlight = useRef<Promise<ProfilesSnapshot> | null>(null);
  const engineInFlight = useRef<Promise<EngineConfigView> | null>(null);
  const tunInFlight = useRef<Promise<TunStatusView> | null>(null);
  const updateInFlight = useRef<Promise<UpdateState | null> | null>(null);

  const coreStatusListeners = useRef(new Set<(status: CoreStatus) => void>());
  const tunStatusListeners = useRef(new Set<(enabled: boolean) => void>());
  const engineChangedListeners = useRef(new Set<(engine: string) => void>());
  const profileSwitchedListeners = useRef(new Set<(id: string) => void>());
  const profileUpdatedListeners = useRef(new Set<(id: string) => void>());

  const resolveListenersReady = useRef<(() => void) | null>(null);
  const listenersReadyRef = useRef<Promise<void> | null>(null);
  if (!listenersReadyRef.current) {
    listenersReadyRef.current = new Promise<void>((resolve) => {
      resolveListenersReady.current = resolve;
    });
  }
  const listenersReady = listenersReadyRef.current;

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const refreshCoreStatus = useCallback(
    async ({ joinInFlight = false, throwOnError = false }: RefreshOptions = {}) => {
      const existing = joinInFlight ? coreInFlight.current : null;
      const eventRev = coreEventRev.current;
      const task = existing ?? ipc.coreStatus();
      if (!existing) {
        coreInFlight.current = task;
        const clear = () => {
          if (coreInFlight.current === task) coreInFlight.current = null;
        };
        void task.then(clear, clear);
      }
      try {
        const status = await task;
        if (alive.current && coreEventRev.current === eventRev) {
          setCoreStatus(status);
        }
        return status;
      } catch (error) {
        if (throwOnError) throw error;
        if (alive.current) reportDiagError("desktop-state-core-status", error);
        return null;
      }
    },
    [],
  );

  const refreshProfiles = useCallback(
    async ({ joinInFlight = false, throwOnError = false }: RefreshOptions = {}) => {
      const existing = joinInFlight ? profilesInFlight.current : null;
      const rev = existing ? profileRev.current : ++profileRev.current;
      const task =
        existing ??
        Promise.all([ipc.listProfiles(), ipc.activeProfileId()]).then(([rows, id]) => ({
          profiles: rows,
          activeProfileId: id,
        }));
      if (!existing) {
        profilesInFlight.current = task;
        const clear = () => {
          if (profilesInFlight.current === task) profilesInFlight.current = null;
        };
        void task.then(clear, clear);
      }
      try {
        const snapshot = await task;
        if (alive.current && (existing || rev === profileRev.current)) {
          setProfiles(snapshot.profiles);
          setActiveProfileId(snapshot.activeProfileId);
          setProfilesError(null);
          setProfilesLoaded(true);
          void notify.resolve("profile-switch-read");
        }
        return snapshot;
      } catch (error) {
        if (alive.current && (existing || rev === profileRev.current)) {
          setProfilesError(error);
          setProfilesLoaded(true);
          notify.error(error, "profile-switch-read");
        }
        if (throwOnError) throw error;
        return null;
      }
    },
    [],
  );

  const refreshEngineConfig = useCallback(
    async ({ joinInFlight = false, throwOnError = false }: RefreshOptions = {}) => {
      const existing = joinInFlight ? engineInFlight.current : null;
      const task = existing ?? ipc.getEngineConfig();
      if (!existing) {
        engineInFlight.current = task;
        const clear = () => {
          if (engineInFlight.current === task) engineInFlight.current = null;
        };
        void task.then(clear, clear);
      }
      try {
        const cfg = await task;
        if (alive.current) setEngineConfig(cfg);
        return cfg;
      } catch (error) {
        if (throwOnError) throw error;
        if (alive.current) notify.error(error, "app-engine-read");
        return null;
      }
    },
    [],
  );

  const refreshTunStatus = useCallback(
    async ({ joinInFlight = false, throwOnError = false }: RefreshOptions = {}) => {
      const existing = joinInFlight ? tunInFlight.current : null;
      const eventRev = tunEventRev.current;
      const task = existing ?? ipc.tunStatus();
      if (!existing) {
        tunInFlight.current = task;
        const clear = () => {
          if (tunInFlight.current === task) tunInFlight.current = null;
        };
        void task.then(clear, clear);
      }
      try {
        const tun = await task;
        const next: TunStatusView =
          tunEventRev.current !== eventRev && latestTunEvent.current !== null
            ? {
                ...tun,
                enabled: latestTunEvent.current,
                canRevoke: tun.canRevoke || latestTunEvent.current,
              }
            : tun;
        if (alive.current) setTunStatus(next);
        return next;
      } catch (error) {
        if (throwOnError) throw error;
        if (alive.current) reportDiagError("desktop-state-tun-status", error);
        return null;
      }
    },
    [],
  );

  const refreshUpdateState = useCallback(
    async ({ joinInFlight = false, throwOnError = false }: RefreshOptions = {}) => {
      const existing = joinInFlight ? updateInFlight.current : null;
      const eventRev = updateEventRev.current;
      const task = existing ?? ipc.updateStateGet();
      if (!existing) {
        updateInFlight.current = task;
        const clear = () => {
          if (updateInFlight.current === task) updateInFlight.current = null;
        };
        void task.then(clear, clear);
      }
      try {
        const state = await task;
        if (alive.current && updateEventRev.current === eventRev) {
          setUpdateState(state);
        }
        return state;
      } catch (error) {
        if (throwOnError) throw error;
        if (alive.current) reportDiagError("desktop-state-update-init", error);
        return null;
      }
    },
    [],
  );

  const commitUpdateState = useCallback((state: UpdateState | null) => {
    updateEventRev.current += 1;
    setUpdateState(state);
  }, []);

  const subscribeCoreStatus = useCallback(
    (cb: (status: CoreStatus) => void) => addSubscriber(coreStatusListeners, cb),
    [],
  );
  const subscribeTunStatus = useCallback(
    (cb: (enabled: boolean) => void) => addSubscriber(tunStatusListeners, cb),
    [],
  );
  const subscribeEngineChanged = useCallback(
    (cb: (engine: string) => void) => addSubscriber(engineChangedListeners, cb),
    [],
  );
  const subscribeProfileSwitched = useCallback(
    (cb: (id: string) => void) => addSubscriber(profileSwitchedListeners, cb),
    [],
  );
  const subscribeProfileUpdated = useCallback(
    (cb: (id: string) => void) => addSubscriber(profileUpdatedListeners, cb),
    [],
  );

  const notifyProfileSwitched = useCallback(
    (id = "") => {
      void refreshProfiles();
      for (const cb of [...profileSwitchedListeners.current]) cb(id);
    },
    [refreshProfiles],
  );

  useEffect(() => {
    let mounted = true;
    const unCore = ipc.onCoreStatus((status) => {
      if (!mounted) return;
      coreEventRev.current += 1;
      if (status.state === "Running") void resolveRestartHints();
      setCoreStatus(status);
      for (const cb of [...coreStatusListeners.current]) cb(status);
    });
    const unUpdate = ipc.onUpdateState((state) => {
      if (!mounted) return;
      updateEventRev.current += 1;
      setUpdateState(state);
    });
    const unSwitched = ipc.onProfileSwitched((id) => {
      if (!mounted) return;
      void refreshProfiles();
      for (const cb of [...profileSwitchedListeners.current]) cb(id);
    });
    const unUpdated = ipc.onProfileUpdated((id) => {
      if (!mounted) return;
      void refreshProfiles();
      for (const cb of [...profileUpdatedListeners.current]) cb(id);
    });
    const unEngine = ipc.onEngineChanged((engine) => {
      if (!mounted) return;
      void refreshEngineConfig();
      for (const cb of [...engineChangedListeners.current]) cb(engine);
    });
    const unTun = ipc.onTunStatus((enabled) => {
      if (!mounted) return;
      tunEventRev.current += 1;
      latestTunEvent.current = enabled;
      setTunStatus((current) => ({
        ready: false,
        coreRunning: false,
        ...current,
        enabled,
        canRevoke: current?.canRevoke || enabled,
      }));
      for (const cb of [...tunStatusListeners.current]) cb(enabled);
      void refreshTunStatus();
    });

    const cleanups = [unCore, unUpdate, unSwitched, unUpdated, unEngine, unTun].map((p) =>
      subscriptionCleanup(p),
    );
    void Promise.allSettled([unCore, unUpdate, unSwitched, unUpdated, unEngine, unTun]).then(() => {
      resolveListenersReady.current?.();
    });

    void refreshCoreStatus({ joinInFlight: true });
    void refreshUpdateState({ joinInFlight: true });
    void refreshProfiles({ joinInFlight: true });
    void refreshEngineConfig({ joinInFlight: true });
    void refreshTunStatus({ joinInFlight: true });

    return () => {
      mounted = false;
      for (const cleanup of cleanups) cleanup();
    };
  }, [
    refreshCoreStatus,
    refreshUpdateState,
    refreshProfiles,
    refreshEngineConfig,
    refreshTunStatus,
  ]);

  const value = useMemo<DesktopStateValue>(
    () => ({
      coreStatus,
      refreshCoreStatus,
      profiles,
      activeProfileId,
      profilesLoaded,
      profilesError,
      refreshProfiles,
      engineConfig,
      refreshEngineConfig,
      tunStatus,
      refreshTunStatus,
      updateState,
      refreshUpdateState,
      commitUpdateState,
      listenersReady,
      subscribeCoreStatus,
      subscribeTunStatus,
      subscribeEngineChanged,
      subscribeProfileSwitched,
      subscribeProfileUpdated,
      notifyProfileSwitched,
    }),
    [
      coreStatus,
      refreshCoreStatus,
      profiles,
      activeProfileId,
      profilesLoaded,
      profilesError,
      refreshProfiles,
      engineConfig,
      refreshEngineConfig,
      tunStatus,
      refreshTunStatus,
      updateState,
      refreshUpdateState,
      commitUpdateState,
      listenersReady,
      subscribeCoreStatus,
      subscribeTunStatus,
      subscribeEngineChanged,
      subscribeProfileSwitched,
      subscribeProfileUpdated,
      notifyProfileSwitched,
    ],
  );

  return <DesktopStateContext.Provider value={value}>{children}</DesktopStateContext.Provider>;
}

export function useDesktopState(): DesktopStateValue {
  const ctx = useContext(DesktopStateContext);
  if (!ctx) {
    throw new Error("useDesktopState must be used within DesktopStateProvider");
  }
  return ctx;
}
