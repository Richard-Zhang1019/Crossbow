import { appIpc } from "./app";
import { coreIpc } from "./core";
import { notificationsIpc } from "./notifications";
import { observabilityIpc } from "./observability";
import { profilesIpc } from "./profiles";
import { proxiesIpc } from "./proxies";
import { rulesIpc } from "./rules";

export type * from "@/types";
export { CORE_MODES } from "@/types/core";

export const ipc = {
  ...notificationsIpc,
  ...coreIpc,
  ...profilesIpc,
  ...rulesIpc,
  ...proxiesIpc,
  ...observabilityIpc,
  ...appIpc,
};
