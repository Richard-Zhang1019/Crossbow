export type LogLevel = "debug" | "info" | "warning" | "error";

export function normalizeLogLevel(type: string): LogLevel {
  const normalized = type.trim().toLowerCase();
  if (normalized === "debug" || normalized === "trace") return "debug";
  if (normalized === "warning" || normalized === "warn") return "warning";
  if (
    normalized === "error" ||
    normalized === "err" ||
    normalized === "fatal" ||
    normalized === "panic"
  ) {
    return "error";
  }
  return "info";
}

/** mihomo 连接日志的结构化视图；解析失败的行走原始整行。 */
export interface ParsedLog {
  network: string;
  process: string;
  source: string;
  target: string;
  rule: string;
  outbound: string;
  error?: string;
}

function parseEndpoint(raw: string): { source: string; process: string } {
  const pm = /^(.*?)\((.*)\)$/.exec(raw);
  return {
    source: pm ? pm[1] : raw,
    process: pm ? pm[2] : "",
  };
}

export function parseLog(payload: string): ParsedLog | null {
  const dialMatch = /^\[(TCP|UDP)\]\s+dial\s+(.+?)\s+-->\s+(.+)$/.exec(payload);
  if (dialMatch) {
    const [, network, leftPart, rightPart] = dialMatch;
    const rightMatch = /^(\S+)\s+error:\s+(.+)$/.exec(rightPart);
    if (!rightMatch) return null;
    const [, target, error] = rightMatch;

    let outbound = "";
    let rule = "";
    let endpoint = "";

    const endpointTail = /^(.+)\s+((?:\[[^\]]+\]|[\d.]+):\d+(?:\(.*\))?)$/.exec(leftPart);
    if (endpointTail) {
      const [, head, ep] = endpointTail;
      const ruleMatch = /^(.+?)\s+\(match\s+(.+)\)$/.exec(head);
      if (ruleMatch) {
        [, outbound, rule] = ruleMatch;
      } else if (/\s+\(match\s+/.test(head)) {
        return null;
      } else {
        outbound = head;
      }
      endpoint = ep;
    } else {
      const withRule = /^(.+?)\s+\(match\s+([^)]+)\)\s+(.+)$/.exec(leftPart);
      if (!withRule) return null;
      [, outbound, rule, endpoint] = withRule;
    }

    const { source, process } = parseEndpoint(endpoint);
    return {
      network,
      process,
      source,
      target,
      rule,
      outbound,
      error,
    };
  }

  const m = /^\[(TCP|UDP)\]\s+(.+?)\s+-->\s+(.+)$/.exec(payload);
  if (!m) return null;
  const [, network, left, right] = m;
  const { source, process } = parseEndpoint(left);
  const rm = /^(.+?)\s+match\s+(.*?)\s+using\s+(.+)$/.exec(right);
  if (!rm) return null;
  return {
    network,
    process,
    source,
    target: rm[1],
    rule: rm[2],
    outbound: rm[3],
  };
}

/** 规则段拆成「类型 + 明细」：DomainSuffix(qq.com) / RuleSet/cn_ip → type / detail */
export function splitRule(rule: string): { type: string; detail: string } {
  const paren = /^([A-Za-z][A-Za-z0-9-]*)\((.*)\)$/.exec(rule);
  if (paren) return { type: paren[1], detail: paren[2] };
  const slash = /^([A-Za-z][A-Za-z0-9-]*)\/(.+)$/.exec(rule);
  if (slash) return { type: slash[1], detail: slash[2] };
  return { type: rule, detail: "" };
}
