import type { DnsSettings } from "@/services/ipc";

export type DnsValidationField = "proxy" | "direct" | "bootstrap" | "form";

export interface DnsValidationIssue {
  field: DnsValidationField;
  key: string;
}

const VALID_IPV4 = /^(?:0|[1-9]\d{0,2})(?:\.(?:0|[1-9]\d{0,2})){3}$/;

function isValidIpv4(host: string): boolean {
  if (!VALID_IPV4.test(host)) return false;
  return host.split(".").every((octet) => Number(octet) <= 255);
}

function isValidIpv6Bracketed(host: string): boolean {
  if (!host.startsWith("[") || !host.endsWith("]") || host.includes("%")) {
    return false;
  }
  try {
    const parsed = new URL(`http://${host}`);
    return parsed.hostname === host.toLowerCase();
  } catch {
    return false;
  }
}

export function isIpLiteral(host: string): boolean {
  return isValidIpv4(host) || isValidIpv6Bracketed(host);
}

/**
 * Mirrors `crates/crossbow-core/src/dns_settings.rs::validate_for_engine` so
 * input validation fails inline in the form without hitting the pending error queue.
 */
function parseUpstream(raw: string): { scheme: "https" | "tls" | "udp"; server: string } | string {
  const s = raw.trim();
  if (!s) return "dns.err.empty";

  const idx = s.indexOf("://");
  let scheme: "https" | "tls" | "udp" = "udp";
  let rest = s;
  if (idx !== -1) {
    const rawScheme = s.slice(0, idx);
    if (rawScheme !== "https" && rawScheme !== "tls" && rawScheme !== "udp") {
      return "dns.err.scheme";
    }
    scheme = rawScheme;
    rest = s.slice(idx + 3);
  }

  if (s.length > 2048 || /\s/.test(s) || /[#?@]/.test(rest)) {
    return "dns.err.chars";
  }

  let parsed: URL;
  try {
    parsed = new URL(`${scheme}://${rest}`);
  } catch {
    return "dns.err.url";
  }

  const hostname = parsed.hostname;
  if (!hostname || (!hostname.startsWith("[") && hostname.includes(":"))) {
    return "dns.err.host";
  }
  if (hostname.startsWith("[") && !isValidIpv6Bracketed(hostname)) {
    return "dns.err.host";
  }

  if (parsed.port !== "") {
    const port = Number(parsed.port);
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      return "dns.err.port";
    }
  }

  if (scheme !== "https" && rest.includes("/")) {
    return "dns.err.path";
  }

  return { scheme, server: hostname };
}

export function validateDnsDraft(
  draft: DnsSettings,
  engine: "mihomo" | "singbox" | undefined,
): DnsValidationIssue | null {
  if (draft.mode !== "custom") return null;

  if (draft.proxy_nameservers.length === 0 && draft.direct_nameservers.length === 0) {
    return { field: "form", key: "dns.err.needUpstream" };
  }

  const lists: Array<[DnsValidationField, string[]]> = [
    ["proxy", draft.proxy_nameservers],
    ["direct", draft.direct_nameservers],
    ["bootstrap", draft.bootstrap_nameservers],
  ];
  for (const [field, list] of lists) {
    if (list.length > 8) {
      return { field, key: "dns.err.tooMany" };
    }
    for (const item of list) {
      const parsed = parseUpstream(item);
      if (typeof parsed === "string") {
        return { field, key: parsed };
      }
    }
  }

  if (
    engine === "mihomo" &&
    draft.proxy_nameservers.length > 0 &&
    draft.direct_nameservers.length === 0 &&
    draft.bootstrap_nameservers.length === 0
  ) {
    return { field: "direct", key: "dns.err.mihomoNeedDirect" };
  }

  if (engine === "singbox") {
    if (draft.bootstrap_nameservers.length > 0) {
      return { field: "bootstrap", key: "dns.err.singboxNoBootstrap" };
    }
    if (draft.proxy_nameservers.length !== 1 || draft.direct_nameservers.length !== 1) {
      return { field: "form", key: "dns.err.singboxCount" };
    }
    const direct = parseUpstream(draft.direct_nameservers[0]);
    if (typeof direct === "string") {
      return { field: "direct", key: direct };
    }
    if (!isIpLiteral(direct.server)) {
      return { field: "direct", key: "dns.err.singboxDirectIp" };
    }
  }

  return null;
}

export function isBootstrapDisabled(
  engine: "mihomo" | "singbox" | undefined,
  bootstrap: string,
): boolean {
  return engine === "singbox" && bootstrap.trim().length === 0;
}
