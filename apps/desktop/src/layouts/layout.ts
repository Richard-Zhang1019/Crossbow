import type { TKey } from "@/i18n/i18n";

/** 策略组类型 → 文案键；satisfies 保证每种类型都有对应文案。 */
const GROUP_KINDS = {
  Selector: "layout.manual",
  URLTest: "layout.auto",
  Fallback: "layout.fallback",
  LoadBalance: "layout.balance",
  Direct: "layout.direct",
  Reject: "layout.reject",
} as const satisfies Record<string, TKey>;

export function friendlyKind(kind: string, t: (key: TKey) => string): string {
  const group = GROUP_KINDS[kind as keyof typeof GROUP_KINDS];
  if (group) return t(group);
  const protocol: Record<string, string> = {
    vless: "VLESS",
    vmess: "VMess",
    hysteria2: "Hysteria 2",
    hysteria: "Hysteria",
    shadowsocks: "Shadowsocks",
    trojan: "Trojan",
    tuic: "TUIC",
    http: "HTTP",
    socks5: "SOCKS5",
  };
  return protocol[kind.toLowerCase()] ?? kind;
}
