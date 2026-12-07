import { test } from "node:test";
import assert from "node:assert/strict";
import { normalizeLogLevel, parseLog, splitRule } from "./logParse.ts";

test("normalizeLogLevel maps variants to four canonical levels", () => {
  assert.equal(normalizeLogLevel("debug"), "debug");
  assert.equal(normalizeLogLevel("TRACE"), "debug");
  assert.equal(normalizeLogLevel("info"), "info");
  assert.equal(normalizeLogLevel("warn"), "warning");
  assert.equal(normalizeLogLevel("WARNING"), "warning");
  assert.equal(normalizeLogLevel("err"), "error");
  assert.equal(normalizeLogLevel("ERROR"), "error");
  assert.equal(normalizeLogLevel("fatal"), "error");
  assert.equal(normalizeLogLevel("panic"), "error");
  assert.equal(normalizeLogLevel("unknown"), "info");
});

test("parseLog parses standard TCP and UDP mihomo logs", () => {
  assert.deepEqual(
    parseLog(
      "[TCP] 198.18.0.1:64354(language_server) --> play.googleapis.com:443 match RuleSet(geolocation-!cn) using 三毛机场2.0[🇬🇧 英国]",
    ),
    {
      network: "TCP",
      process: "language_server",
      source: "198.18.0.1:64354",
      target: "play.googleapis.com:443",
      rule: "RuleSet(geolocation-!cn)",
      outbound: "三毛机场2.0[🇬🇧 英国]",
    },
  );

  assert.deepEqual(
    parseLog(
      "[UDP] [fdfe:dcba:9876::1]:64374(Browser Helper (Renderer)) --> dns.weixin.qq.com.cn:80 match RuleSet(cn_domain) using DIRECT",
    ),
    {
      network: "UDP",
      process: "Browser Helper (Renderer)",
      source: "[fdfe:dcba:9876::1]:64374",
      target: "dns.weixin.qq.com.cn:80",
      rule: "RuleSet(cn_domain)",
      outbound: "DIRECT",
    },
  );
});

test("parseLog parses mihomo dial error logs with and without match rule", () => {
  assert.deepEqual(
    parseLog(
      "[TCP] dial DIRECT (match RuleSet/cn_ip) [fdfe:dcba:9876::1]:64342(WeChat) --> [2408:8756:f50:3053::a8]:8080 error: dial tcp [2408:8756:f50:3053::a8]:8080: connect: no route to host",
    ),
    {
      network: "TCP",
      process: "WeChat",
      source: "[fdfe:dcba:9876::1]:64342",
      target: "[2408:8756:f50:3053::a8]:8080",
      rule: "RuleSet/cn_ip",
      outbound: "DIRECT",
      error: "dial tcp [2408:8756:f50:3053::a8]:8080: connect: no route to host",
    },
  );

  assert.deepEqual(
    parseLog(
      "[UDP] dial Proxy Group (match Match) 198.18.0.1:53974(Browser Helper (Renderer)) --> 1.1.1.1:443 error: i/o timeout",
    ),
    {
      network: "UDP",
      process: "Browser Helper (Renderer)",
      source: "198.18.0.1:53974",
      target: "1.1.1.1:443",
      rule: "Match",
      outbound: "Proxy Group",
      error: "i/o timeout",
    },
  );

  assert.deepEqual(
    parseLog(
      "[TCP] dial DIRECT 198.18.0.1:62538(crossbow-desktop) --> example.com:443 error: connection refused",
    ),
    {
      network: "TCP",
      process: "crossbow-desktop",
      source: "198.18.0.1:62538",
      target: "example.com:443",
      rule: "",
      outbound: "DIRECT",
      error: "connection refused",
    },
  );

  assert.deepEqual(
    parseLog(
      "[TCP] dial DIRECT (match ProcessName/Browser Helper (Renderer)) 198.18.0.1:64342(Browser Helper (Renderer)) --> example.com:443 error: i/o timeout",
    ),
    {
      network: "TCP",
      process: "Browser Helper (Renderer)",
      source: "198.18.0.1:64342",
      target: "example.com:443",
      rule: "ProcessName/Browser Helper (Renderer)",
      outbound: "DIRECT",
      error: "i/o timeout",
    },
  );

  assert.deepEqual(
    parseLog(
      "[TCP] dial DIRECT (match AND/((DOMAIN,a.com),(NETWORK,tcp))) [fdfe:dcba:9876::1]:64342(WeChat) --> example.com:443 error: i/o timeout",
    ),
    {
      network: "TCP",
      process: "WeChat",
      source: "[fdfe:dcba:9876::1]:64342",
      target: "example.com:443",
      rule: "AND/((DOMAIN,a.com),(NETWORK,tcp))",
      outbound: "DIRECT",
      error: "i/o timeout",
    },
  );

  assert.deepEqual(
    parseLog(
      "[TCP] dial Proxy (HK) (match RuleSet/cn_ip) 198.18.0.1:64342(WeChat) --> example.com:443 error: i/o timeout",
    ),
    {
      network: "TCP",
      process: "WeChat",
      source: "198.18.0.1:64342",
      target: "example.com:443",
      rule: "RuleSet/cn_ip",
      outbound: "Proxy (HK)",
      error: "i/o timeout",
    },
  );
});

test("parseLog returns null for unstructured raw logs", () => {
  assert.equal(
    parseLog(
      "XTLS Vision server responded unknown UUID: 24040000-0000-0000-0500-040000000300",
    ),
    null,
  );
  assert.equal(parseLog("[TCP] dial DIRECT bad-line"), null);
  assert.equal(
    parseLog(
      "[TCP] dial DIRECT (match Broken 198.18.0.1:64342(WeChat) --> example.com:443 error: i/o timeout",
    ),
    null,
  );
});

test("splitRule handles parenthesis, slash, hyphenated, and plain rule formats", () => {
  assert.deepEqual(splitRule("RuleSet(cn_domain)"), {
    type: "RuleSet",
    detail: "cn_domain",
  });
  assert.deepEqual(splitRule("RuleSet/cn_ip"), {
    type: "RuleSet",
    detail: "cn_ip",
  });
  assert.deepEqual(splitRule("IP-CIDR/10.0.0.0/8"), {
    type: "IP-CIDR",
    detail: "10.0.0.0/8",
  });
  assert.deepEqual(splitRule("SUB-RULE(cn)"), {
    type: "SUB-RULE",
    detail: "cn",
  });
  assert.deepEqual(splitRule("Match"), {
    type: "Match",
    detail: "",
  });
});
