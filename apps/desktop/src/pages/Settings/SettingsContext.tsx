import { createContext, useContext } from "react";
import type { PlatformCapabilities } from "@/services/ipc";
import type { useSettingsState } from "./useSettingsState";

export type SettingsContextValue = ReturnType<typeof useSettingsState> & {
  capabilities: PlatformCapabilities | null;
};

const SettingsContext = createContext<SettingsContextValue | null>(null);

export function SettingsProvider({
  value,
  children,
}: {
  value: SettingsContextValue;
  children: React.ReactNode;
}) {
  return <SettingsContext.Provider value={value}>{children}</SettingsContext.Provider>;
}

export function useSettingsContext(): SettingsContextValue {
  const ctx = useContext(SettingsContext);
  if (!ctx) {
    throw new Error("useSettingsContext must be used within SettingsProvider");
  }
  return ctx;
}
