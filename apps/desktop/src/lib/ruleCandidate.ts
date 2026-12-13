import type { UserRule } from "@/services/ipc";

/**
 * 连接详情里的目标 → 一条只匹配该地址的规则草稿。
 *
 * 连接行的 host 是「地址 + 目的端口」的端点写法（见后端 compact_connections）：
 * 域名 `example.com:443`、IPv4 `192.0.2.1:443`、IPv6 `2001:db8::1:443`
 * （不带方括号，端口直接接在地址后面），调用方传入的总是这种带端口的写法。
 * 裸 IPv6 不能套用「去掉最后一个
 * `:数字`」就完事的写法：`2001:db8::1:443` 会被裁成 `2001:db8:`，
 * 生成无效的 `2001:db8:/128`（#753）。
 *
 * 只生成精确匹配这一个地址的规则，不生成后缀规则或网段，
 * 避免把规则扩大到用户没有选择的范围。
 */
export function ruleCandidate(raw: string): Pick<UserRule, "kind" | "value"> {
  const host = endpointHost(raw);
  if (host.includes(":") || /^\d+\.\d+\.\d+\.\d+$/.test(host)) {
    return { kind: "IP_CIDR", value: `${host}/${host.includes(":") ? 128 : 32}` };
  }
  return { kind: "DOMAIN", value: host };
}

function stripZone(address: string): string {
  const pct = address.indexOf("%");
  return pct >= 0 ? address.slice(0, pct) : address;
}

/** 从端点写法里取出主机部分；不是「地址:端口」形式时原样返回。 */
export function endpointHost(raw: string): string {
  const endpoint = raw.trim();
  const bracketed = endpoint.match(/^\[(.*)\](?::\d*)?$/);
  if (bracketed) return stripZone(bracketed[1]);
  if (!isBareIpv6Endpoint(endpoint)) {
    return endpoint.replace(/:\d*$/, "");
  }
  const withoutZonePort = endpoint.replace(/%[^:]+(?::\d*)?$/, "");
  if (withoutZonePort !== endpoint) return withoutZonePort;
  if (
    endpoint.endsWith(":::") ||
    (endpoint.endsWith(":") && !endpoint.endsWith("::"))
  ) {
    return endpoint.slice(0, -1);
  }
  if (endpoint.endsWith("::")) return endpoint;
  const portMatch = endpoint.match(/^(.*):(\d+)$/);
  if (!portMatch) return endpoint;
  const candidate = portMatch[1];
  // Do not turn the compressed half of e.g. `2001:db8::1` into a bogus trailing-colon prefix.
  if (/(?:^|[^:]):$/.test(candidate)) return endpoint;
  // An uncompressed bare IPv6 without `::` or IPv4-mapped dots only has a port when >7 colons.
  if (!endpoint.includes("::") && !endpoint.includes(".")) {
    const colons = endpoint.split(":").length - 1;
    if (colons <= 7) return endpoint;
  }
  return candidate;
}

/** 两个及以上的冒号只可能出现在裸 IPv6 里（域名与 IPv4 最多一个冒号）。 */
function isBareIpv6Endpoint(endpoint: string): boolean {
  return endpoint.indexOf(":") !== endpoint.lastIndexOf(":");
}
