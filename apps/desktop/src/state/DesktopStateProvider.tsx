import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { subscribeAll, subscriptionCleanup, unsubscribe } from "@/lib/unlisten";
import { reportDiagError } from "@/lib/diagLog";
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
  coreRunning: boolean;
}

export interface DesktopStateValue {
  coreStatus: CoreStatus | null;
  refreshCoreStatus: () => Promise<void>;
  profiles: Profile[];
  activeProfileId: string | null;
  profilesLoaded: boolean;
  profilesError: unknown | null;
  refreshProfiles: () => Promise<void>;
  engineConfig: EngineConfigView | null;
  refreshEngineConfig: () => Promise<void>;
  tunStatus: TunStatusView | null;
  refreshTunStatus: () => Promise<void>;
  updateState: UpdateState | null;
}

const DesktopStateContext = createContext<DesktopStateValue | null>(null);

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

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const refreshCoreStatus = useCallback(async () => {
    try {
      const status = await ipc.coreStatus();
      if (alive.current) setCoreStatus(status);
    } catch (error) {
      if (alive.current) reportDiagError("desktop-state-core-status", error);
    }
  }, []);

  const refreshProfiles = useCallback(async () => {
    const rev = ++profileRev.current;
    try {
      const [rows, id] = await Promise.all([ipc.listProfiles(), ipc.activeProfileId()]);
      if (!alive.current || rev !== profileRev.current) return;
      setProfiles(rows);
      setActiveProfileId(id);
      setProfilesError(null);
      setProfilesLoaded(true);
      void notify.resolve("profile-switch-read");
    } catch (err) {
      if (!alive.current || rev !== profileRev.current) return;
      setProfilesError(err);
      setProfilesLoaded(true);
      notify.error(err, "profile-switch-read");
    }
  }, []);

  const refreshEngineConfig = useCallback(async () => {
    try {
      const cfg = await ipc.getEngineConfig();
      if (alive.current) setEngineConfig(cfg);
    } catch (err) {
      notify.error(err, "app-engine-read");
    }
  }, []);

  const refreshTunStatus = useCallback(async () => {
    try {
      const tun = await ipc.tunStatus();
      if (alive.current) setTunStatus(tun);
    } catch (error) {
      if (alive.current) reportDiagError("desktop-state-tun-status", error);
    }
  }, []);

  useEffect(() => {
    let mounted = true;
    let receivedCore = false;
    const unCore = ipc.onCoreStatus((status) => {
      receivedCore = true;
      if (status.state === "Running") void resolveRestartHints();
      if (mounted) setCoreStatus(status);
    });
    void unCore
      .then(() => ipc.coreStatus())
      .then((status) => {
        if (mounted && !receivedCore) setCoreStatus(status);
      })
      .catch((error) => {
        if (mounted) reportDiagError("desktop-state-core-init", error);
      });

    let receivedUpdate = false;
    const unUpdate = ipc.onUpdateState((state) => {
      receivedUpdate = true;
      if (mounted) setUpdateState(state);
    });
    void unUpdate
      .then(() => ipc.updateStateGet())
      .then((state) => {
        if (mounted && !receivedUpdate) setUpdateState(state);
      })
      .catch((error) => {
        if (mounted) reportDiagError("desktop-state-update-init", error);
      });

    return () => {
      mounted = false;
      unsubscribe(unCore);
      unsubscribe(unUpdate);
    };
  }, []);

  useEffect(() => {
    void refreshProfiles();
    const group = subscribeAll([
      () =>
        ipc.onProfileSwitched(() => {
          window.dispatchEvent(new CustomEvent("cb:profile-switched"));
        }),
      () => ipc.onProfileUpdated(() => void refreshProfiles()),
    ]);
    const onSwitched = () => void refreshProfiles();
    window.addEventListener("cb:profile-switched", onSwitched);
    return () => {
      window.removeEventListener("cb:profile-switched", onSwitched);
      group.cancel();
    };
  }, [refreshProfiles]);

  useEffect(() => {
    void refreshEngineConfig();
    return subscriptionCleanup(ipc.onEngineChanged(() => void refreshEngineConfig()));
  }, [refreshEngineConfig]);

  useEffect(() => {
    void refreshTunStatus();
    return subscriptionCleanup(ipc.onTunStatus(() => void refreshTunStatus()));
  }, [refreshTunStatus]);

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
