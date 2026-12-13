import documentsData from "./documents.json";

// One navigation source; each document owns a real Astro/Markdown route file.
export type DocLang = "zh" | "en";
export const groups = [
  { id: "start", zh: "开始使用", en: "Getting started" },
  { id: "routing", zh: "配置与分流", en: "Configuration & routing" },
  { id: "network", zh: "连接与网络", en: "Connection & network" },
  { id: "observe", zh: "观测与排障", en: "Observability & diagnosis" },
  { id: "maintenance", zh: "维护与恢复", en: "Maintenance & recovery" },
] as const;
export type DocGroup = (typeof groups)[number]["id"];
export interface DocEntry {
  readonly group: DocGroup;
  readonly slug: string;
  readonly title: Readonly<Record<DocLang, string>>;
  readonly description: Readonly<Record<DocLang, string>>;
}
export const documents: readonly DocEntry[] = documentsData as readonly DocEntry[];
export const overview = {
  slug: "",
  group: "start",
  title: { zh: "使用文档", en: "Documentation" },
  description: {
    zh: "从第一次连接到日常分流、诊断与维护，找到你现在需要的操作。",
    en: "Find your next step, from the first connection to routing, diagnosis and maintenance.",
  },
};
export function docHref(lang: DocLang, slug = "", base = "") {
  return `${base.replace(/\/$/, "")}${lang === "zh" ? "/zh" : ""}/guide${slug ? "/" + slug : ""}`;
}
export const legacySections = [
  "quick-start",
  "deeplink",
  "proxy-vs-tun",
  "engines",
  "override",
  "ports",
  "lightweight",
  "subscriptions",
  "recovery",
  "data-locations",
  "tray-speed",
  "notifications",
  "linux",
  "windows",
  "troubleshooting",
  "updates",
] as const;
