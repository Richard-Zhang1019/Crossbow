import { invoke } from "@tauri-apps/api/core";
import type { NotificationNoticePayload, NotificationSnapshot } from "@/notifications/types";
import { listenParsed } from "./events";

export const notificationsIpc = {
  onNotifications: (cb: (snapshot: NotificationSnapshot) => void) =>
    listenParsed<NotificationSnapshot>("app://notifications", cb),
  notificationSnapshot: () => invoke<NotificationSnapshot>("notification_snapshot"),
  notificationPublish: (notice: NotificationNoticePayload) =>
    invoke<string>("notification_publish", { notice }),
  notificationResolve: (source: string, code?: string) =>
    invoke<void>("notification_resolve", code ? { source, code } : { source }),
  notificationDismiss: (id: string) => invoke<void>("notification_dismiss", { id }),
  notificationMarkRead: (id: string | null) => invoke<void>("notification_mark_read", { id }),
  notificationPause: (id: string, paused: boolean) =>
    invoke<void>("notification_pause", { id, paused }),
  notificationAction: (action: string, id: string) =>
    invoke<void>("notification_action", { action, id }),
  notificationClearCompleted: () => invoke<number>("notification_clear_completed"),
  notificationRestoreCompleted: () => invoke<void>("notification_restore_completed"),
  notificationAckNavigation: () => invoke<void>("notification_ack_navigation"),
  notificationResize: (height: number) => invoke<void>("notification_resize", { height }),
};
