import { invoke } from "@tauri-apps/api/core";
import type {
  ConfigSnapshot,
  ImportInspection,
  OverrideDef,
  OverrideKind,
  PackagePreview,
  Profile,
  ProfileStatus,
} from "@/types";
import { listenParsed } from "./events";

type ProfileDropResult = { Ok: string[] } | { Err: string };

export const profilesIpc = {
  inspectProfileImport: (content: string) =>
    invoke<ImportInspection>("inspect_profile_import", { content }),
  listProfiles: () => invoke<Profile[]>("list_profiles"),
  activeProfileId: () => invoke<string | null>("active_profile_id"),
  importProfileUrl: (url: string, name?: string) =>
    invoke<Profile>("import_profile_url", { url, name: name ?? null }),
  importProfileContent: (name: string, content: string) =>
    invoke<Profile>("import_profile_content", { name, content }),
  pickProfileFiles: () => invoke<string[]>("pick_profile_files"),
  importProfileToken: (token: string) => invoke<Profile>("import_profile_token", { token }),
  onProfileDropTokens: (cb: (result: ProfileDropResult) => void) =>
    listenParsed<ProfileDropResult>("profile://drop-tokens", cb),
  updateProfile: (id: string) => invoke<Profile>("update_profile", { id }),
  setProfileInterval: (id: string, intervalMin: number) =>
    invoke<void>("set_profile_interval", { id, intervalMin }),
  setProfileTrustInbounds: (id: string, trustInbounds: boolean) =>
    invoke<void>("set_profile_trust_inbounds", { id, trustInbounds }),
  renameProfile: (id: string, name: string) => invoke<void>("rename_profile", { id, name }),
  listOverrides: () => invoke<OverrideDef[]>("list_overrides"),
  createOverride: (name: string, kind: OverrideKind) =>
    invoke<OverrideDef>("create_override", { name, kind }),
  updateOverride: (id: string, content?: string, name?: string) =>
    invoke<void>("update_override", { id, content: content ?? null, name: name ?? null }),
  removeOverride: (id: string) => invoke<void>("remove_override", { id }),
  toggleOverrideBinding: (profileId: string, overrideId: string, enabled: boolean) =>
    invoke<void>("toggle_override_binding", { profileId, overrideId, enabled }),
  setOverrideEnabled: (id: string, enabled: boolean) =>
    invoke<void>("set_override_enabled", { id, enabled }),
  validateOverrides: () => invoke<void>("validate_overrides"),
  applyOverrides: () => invoke<void>("apply_overrides"),
  onProfileUpdated: (cb: (id: string) => void) =>
    listenParsed<string>("profile://updated", cb, "string"),
  setActiveProfile: (id: string) => invoke<void>("set_active_profile", { id }),
  removeProfile: (id: string) => invoke<void>("remove_profile", { id }),
  exportConfigPackage: (password: string) => invoke<boolean>("export_config_package", { password }),
  previewConfigPackage: (password?: string) =>
    invoke<PackagePreview | null>("preview_config_package", { password: password ?? null }),
  cancelConfigPackage: (id: string) => invoke<void>("cancel_config_package", { id }),
  cancelPendingConfigPackage: () => invoke<void>("cancel_pending_config_package"),
  importConfigPackage: (id: string) => invoke<void>("import_config_package", { id }),
  profileStatuses: () => invoke<ProfileStatus[]>("profile_statuses"),
  configSnapshots: () => invoke<ConfigSnapshot[]>("config_snapshots"),
  restoreConfigSnapshot: (id: string) => invoke<void>("restore_config_snapshot", { id }),
  onProfileSwitched: (cb: (id: string) => void) =>
    listenParsed<string>("profile://switched", cb, "string"),
};
