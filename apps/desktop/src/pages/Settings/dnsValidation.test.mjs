import assert from "node:assert/strict";
import test from "node:test";
import { isBootstrapDisabled, validateDnsDraft } from "./dnsValidation.ts";

test("inherit mode bypasses custom upstream validation", () => {
  assert.equal(
    validateDnsDraft(
      { mode: "inherit", proxy_nameservers: [], direct_nameservers: [], bootstrap_nameservers: [] },
      "mihomo",
    ),
    null,
  );
});

test("custom mode requires at least one proxy or direct upstream", () => {
  assert.deepEqual(
    validateDnsDraft(
      { mode: "custom", proxy_nameservers: [], direct_nameservers: [], bootstrap_nameservers: [] },
      "mihomo",
    ),
    { field: "form", key: "dns.err.needUpstream" },
  );
});

test("rejects unsupported scheme, path on non-https, port 0, and unbracketed ipv6", () => {
  assert.deepEqual(
    validateDnsDraft(
      {
        mode: "custom",
        proxy_nameservers: ["quic://dns.example"],
        direct_nameservers: ["223.5.5.5"],
        bootstrap_nameservers: [],
      },
      "mihomo",
    ),
    { field: "proxy", key: "dns.err.scheme" },
  );
  assert.deepEqual(
    validateDnsDraft(
      {
        mode: "custom",
        proxy_nameservers: ["https://dns.example/dns-query"],
        direct_nameservers: ["tls://223.5.5.5/path"],
        bootstrap_nameservers: [],
      },
      "mihomo",
    ),
    { field: "direct", key: "dns.err.path" },
  );
  assert.deepEqual(
    validateDnsDraft(
      {
        mode: "custom",
        proxy_nameservers: ["https://dns.example:0/dns-query"],
        direct_nameservers: ["223.5.5.5"],
        bootstrap_nameservers: [],
      },
      "mihomo",
    ),
    { field: "proxy", key: "dns.err.port" },
  );
  assert.deepEqual(
    validateDnsDraft(
      {
        mode: "custom",
        proxy_nameservers: ["2001:db8::1"],
        direct_nameservers: ["223.5.5.5"],
        bootstrap_nameservers: [],
      },
      "mihomo",
    ),
    { field: "proxy", key: "dns.err.url" },
  );
});

test("enforces mihomo and sing-box engine rules", () => {
  assert.deepEqual(
    validateDnsDraft(
      {
        mode: "custom",
        proxy_nameservers: ["https://dns.example/dns-query"],
        direct_nameservers: [],
        bootstrap_nameservers: [],
      },
      "mihomo",
    ),
    { field: "direct", key: "dns.err.mihomoNeedDirect" },
  );
  assert.deepEqual(
    validateDnsDraft(
      {
        mode: "custom",
        proxy_nameservers: ["https://dns.example/dns-query"],
        direct_nameservers: ["223.5.5.5"],
        bootstrap_nameservers: ["119.29.29.29"],
      },
      "singbox",
    ),
    { field: "bootstrap", key: "dns.err.singboxNoBootstrap" },
  );
  assert.deepEqual(
    validateDnsDraft(
      {
        mode: "custom",
        proxy_nameservers: ["https://dns.example/dns-query"],
        direct_nameservers: ["dns.alidns.com"],
        bootstrap_nameservers: [],
      },
      "singbox",
    ),
    { field: "direct", key: "dns.err.singboxDirectIp" },
  );
  assert.equal(
    validateDnsDraft(
      {
        mode: "custom",
        proxy_nameservers: ["https://dns.example/dns-query"],
        direct_nameservers: ["udp://[2400:3200::1]:53"],
        bootstrap_nameservers: [],
      },
      "singbox",
    ),
    null,
  );
});

test("caps each list at 8 entries", () => {
  const nine = Array.from({ length: 9 }, (_, i) => `1.1.1.${i + 1}`);
  assert.deepEqual(
    validateDnsDraft(
      {
        mode: "custom",
        proxy_nameservers: nine,
        direct_nameservers: ["223.5.5.5"],
        bootstrap_nameservers: [],
      },
      "mihomo",
    ),
    { field: "proxy", key: "dns.err.tooMany" },
  );
});

test("allows clearing legacy bootstrap upstreams under sing-box", () => {
  assert.equal(isBootstrapDisabled("singbox", ""), true);
  assert.equal(isBootstrapDisabled("singbox", "   "), true);
  assert.equal(isBootstrapDisabled("singbox", "223.5.5.5"), false);
  assert.equal(isBootstrapDisabled("mihomo", ""), false);
});
