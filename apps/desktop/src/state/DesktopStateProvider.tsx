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
import { subscribeAll } from "@/lib/unlisten";
import { notify, resolveRestartHints } from "@/notifications/service";
import {
  ipc,
  type CoreStatus,
  type DiagnosisSnapshot,
  type EngineConfigView,
  type Profile,
  type UpdateState,
} from "@/services/ipc";
import { createLatestRead } from "./latestRead";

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

type CoreStatusListener = (status: CoreStatus, source: "event" | "read") => void;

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
  diagnosisReport: DiagnosisSnapshot | null;
  setDiagnosisReport: (report: DiagnosisSnapshot | null) => void;
  listenersReady: Promise<void>;
  subscribeCoreStatus: (cb: CoreStatusListener) => () => void;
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
  const [diagnosisReport, setDiagnosisReport] = useState<DiagnosisSnapshot | null>(null);

  const alive = useRef(true);
  const [coreRead] = useState(createLatestRead<CoreStatus>);
  const [profilesRead] = useState(createLatestRead<ProfilesSnapshot>);
  const [engineRead] = useState(createLatestRead<EngineConfigView>);
  const [tunRead] = useState(createLatestRead<TunStatusView>);
  const [updateRead] = useState(createLatestRead<UpdateState | null>);
  const corePhase = useRef<CoreStatus["state"] | null>(null);

  const coreStatusListeners = useRef(new Set<CoreStatusListener>());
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

  const applyCoreStatus = useCallback((status: CoreStatus, source: "event" | "read") => {
    if (!alive.current) return;
    const changed = status.state !== corePhase.current;
    corePhase.current = status.state;
    if (status.state === "Running" && (changed || source === "event")) void resolveRestartHints();
    setCoreStatus(status);
    if (changed || source === "event") {
      for (const cb of [...coreStatusListeners.current]) cb(status, source);
    }
  }, []);

  const refreshCoreStatus = useCallback(
    async ({ joinInFlight = false, throwOnError = false }: RefreshOptions = {}) => {
      try {
        return await coreRead.read(
          ipc.coreStatus,
          (status) => applyCoreStatus(status, "read"),
          joinInFlight,
        );
      } catch (error) {
        if (throwOnError) throw error;
        if (alive.current) reportDiagError("desktop-state-core-status", error);
        return null;
      }
    },
    [applyCoreStatus, coreRead],
  );

  const refreshProfiles = useCallback(
    async ({ joinInFlight = false, throwOnError = false }: RefreshOptions = {}) => {
      try {
        return await profilesRead.read(
          async () => {
            const [profiles, activeProfileId] = await Promise.all([
              ipc.listProfiles(),
              ipc.activeProfileId(),
            ]);
            return { profiles, activeProfileId };
          },
          (snapshot) => {
            if (!alive.current) return;
            setProfiles(snapshot.profiles);
            setActiveProfileId(snapshot.activeProfileId);
            setProfilesError(null);
            setProfilesLoaded(true);
            void notify.resolve("profile-switch-read");
          },
          joinInFlight,
          (error) => {
            if (!alive.current) return;
            setProfilesError(error);
            setProfilesLoaded(true);
            notify.error(error, "profile-switch-read");
          },
        );
      } catch (error) {
        if (throwOnError) throw error;
        return null;
      }
    },
    [profilesRead],
  );

  const refreshEngineConfig = useCallback(
    async ({ joinInFlight = false, throwOnError = false }: RefreshOptions = {}) => {
      try {
        return await engineRead.read(
          ipc.getEngineConfig,
          (cfg) => {
            if (alive.current) setEngineConfig(cfg);
          },
          joinInFlight,
        );
      } catch (error) {
        if (throwOnError) throw error;
        if (alive.current) notify.error(error, "app-engine-read");
        return null;
      }
    },
    [engineRead],
  );

  const refreshTunStatus = useCallback(
    async ({ joinInFlight = false, throwOnError = false }: RefreshOptions = {}) => {
      try {
        return await tunRead.read(
          ipc.tunStatus,
          (tun) => {
            if (alive.current) setTunStatus(tun);
          },
          joinInFlight,
        );
      } catch (error) {
        if (throwOnError) throw error;
        if (alive.current) reportDiagError("desktop-state-tun-status", error);
        return null;
      }
    },
    [tunRead],
  );

  const refreshUpdateState = useCallback(
    async ({ joinInFlight = false, throwOnError = false }: RefreshOptions = {}) => {
      try {
        return await updateRead.read(
          ipc.updateStateGet,
          (state) => {
            if (alive.current) setUpdateState(state);
          },
          joinInFlight,
        );
      } catch (error) {
        if (throwOnError) throw error;
        if (alive.current) reportDiagError("desktop-state-update-init", error);
        return null;
      }
    },
    [updateRead],
  );

  const commitUpdateState = useCallback(
    (state: UpdateState | null) => {
      updateRead.accept(state);
      setUpdateState(state);
    },
    [updateRead],
  );

  const subscribeCoreStatus = useCallback(
    (cb: CoreStatusListener) => addSubscriber(coreStatusListeners, cb),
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
    const listen =
      <T,>(
        name: string,
        register: (cb: (value: T) => void) => Promise<() => void>,
        receive: (value: T) => void,
      ) =>
      () =>
        register((value) => {
          if (mounted) receive(value);
        }).catch((error) => {
          if (mounted) reportDiagError(`desktop-state-listener:${name}`, error);
          throw error;
        });
    const group = subscribeAll([
      listen("core", ipc.onCoreStatus, (status) => {
        coreRead.accept(status);
        applyCoreStatus(status, "event");
      }),
      listen("update", ipc.onUpdateState, commitUpdateState),
      listen("profile-switched", ipc.onProfileSwitched, (id) => notifyProfileSwitched(id)),
      listen("profile-updated", ipc.onProfileUpdated, (id) => {
        void refreshProfiles();
        for (const cb of [...profileUpdatedListeners.current]) cb(id);
      }),
      listen("engine", ipc.onEngineChanged, (engine) => {
        void refreshEngineConfig();
        for (const cb of [...engineChangedListeners.current]) cb(engine);
      }),
      listen("tun", ipc.onTunStatus, (enabled) => {
        setTunStatus((current) => ({
          ready: false,
          coreRunning: false,
          ...current,
          enabled,
          canRevoke: current?.canRevoke || enabled,
        }));
        void refreshTunStatus();
        for (const cb of [...tunStatusListeners.current]) cb(enabled);
      }),
    ]);
    void group.ready.then(() => {
      if (mounted) resolveListenersReady.current?.();
    });

    void refreshCoreStatus({ joinInFlight: true });
    void refreshUpdateState({ joinInFlight: true });
    void refreshProfiles({ joinInFlight: true });
    void refreshEngineConfig({ joinInFlight: true });
    void refreshTunStatus({ joinInFlight: true });

    return () => {
      mounted = false;
      group.cancel();
    };
  }, [
    applyCoreStatus,
    commitUpdateState,
    coreRead,
    notifyProfileSwitched,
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
      diagnosisReport,
      setDiagnosisReport,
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
      diagnosisReport,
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
