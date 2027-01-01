export type NotificationKind = "success" | "info" | "warning" | "error" | "progress";

export type NotificationAction =
  | "settings"
  | "diagnostics"
  | "logs"
  | "profiles"
  | "nodes"
  | "continueSetup"
  | "retryDownload"
  | "retrySystemProxy";

export interface Notification {
  id: string;
  kind: NotificationKind;
  code: string;
  title: string;
  titleKey: string;
  description: string;
  details: string;
  source: string;
  operationId: string;
  dedupeKey: string;
  duration: number | null;
  actions: NotificationAction[];
  progress: number | null;
  createdAt: number;
  updatedAt: number;
  readAt: number | null;
  resolvedAt: number | null;
  count: number;
  dismissed: boolean;
}

export interface NotificationSnapshot {
  revision: number;
  active: Notification[];
  history: Notification[];
  navigateTo: string | null;
}

export type NotificationInput = Partial<Notification> & Pick<Notification, "kind">;

export type NotificationNoticePayload = Omit<NotificationInput, "kind"> & {
  kind: NotificationKind;
  id: string;
  code: string;
  title: string;
  titleKey: string;
  description: string;
  details: string;
  source: string;
  operationId: string;
  dedupeKey: string;
  duration: number | null;
  actions: NotificationAction[];
  progress: number | null;
};
