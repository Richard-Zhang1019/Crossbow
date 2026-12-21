import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { OTHER_REGION, REGIONS, regionOfName } from "./regions.ts";

/** 典型机场节点命名样本集：覆盖旗标、简繁中文、英文、日韩文、城市别名、IATA 机场码与误判边界。 */
const CORPUS = [
  // Flag emojis & flag priority over conflicting keyword
  ["🇭🇰 IEPL 01", "hk"],
  ["🇹🇼 彰化家宽 02", "tw"],
  ["🇯🇵 软银-JP-Hy2", "jp"],
  ["🇸🇬 Direct 01", "sg"],
  ["🇰🇷 KT-01", "kr"],
  ["🇺🇸 香港中转-01", "us"],
  ["🇲🇴 Macau-01", "mo"],
  ["🇩🇪 Frankfurt-01", "eu"],
  ["🇮🇪 Dublin-01", "eu"],

  // Chinese (Simplified & Traditional)
  ["香港 01 | IPLC", "hk"],
  ["台灣 台北 02", "tw"],
  ["日本 东京 01", "jp"],
  ["狮城 03 [BGP]", "sg"],
  ["韩国 首尔 02", "kr"],
  ["美国 洛杉矶 CN2 GIA", "us"],
  ["美國 聖何塞 04", "us"],
  ["澳门 01", "mo"],
  ["英国 伦敦 01", "eu"],
  ["德国 法兰克福 02", "eu"],

  // English country & city names
  ["Hong Kong 01", "hk"],
  ["HongKong-BGP-02", "hk"],
  ["Taiwan Taipei 01", "tw"],
  ["Japan Tokyo 03", "jp"],
  ["Osaka-Softbank-01", "jp"],
  ["Singapore 01", "sg"],
  ["South Korea Seoul 02", "kr"],
  ["United States Los Angeles 01", "us"],
  ["San Jose CN2 02", "us"],
  ["New York 01", "us"],
  ["Seattle-03", "us"],
  ["Macau 01", "mo"],
  ["London-UK-01", "eu"],
  ["Frankfurt 02", "eu"],
  ["Amsterdam 01", "eu"],
  ["Russia Moscow 01", "eu"],

  // Japanese & Korean native names
  ["東京-01", "jp"],
  ["大阪-02", "jp"],
  ["福岡-01", "jp"],
  ["シンガポール-01", "sg"],
  ["서울-01", "kr"],
  ["한국-02", "kr"],

  // ISO & IATA airport codes with digits / underscores / hyphens / brackets
  ["HK01", "hk"],
  ["HKG-02", "hk"],
  ["TPE_01", "tw"],
  ["NRT01", "jp"],
  ["HND-02", "jp"],
  ["KIX_03", "jp"],
  ["SIN01", "sg"],
  ["ICN-02", "kr"],
  ["US01", "us"],
  ["US_West_02", "us"],
  ["LAX01", "us"],
  ["SJC-02", "us"],
  ["SFO_01", "us"],
  ["SEA-01", "us"],
  ["JFK01", "us"],
  ["MFM-01", "mo"],
  ["LHR-01", "eu"],
  ["CDG02", "eu"],
  ["FRA_01", "eu"],
  ["AMS01", "eu"],

  // False-positive / boundary guards ("us", "de", "fr", "sg", "mo", "se", "no", "it" substrings)
  ["Plus-01", OTHER_REGION],
  ["Status-Check", OTHER_REGION],
  ["Custom-Relay-01", OTHER_REGION],
  ["Focus-01", OTHER_REGION],
  ["Music-Node-02", OTHER_REGION],
  ["Cluster-02", OTHER_REGION],
  ["Trust-01", OTHER_REGION],
  ["Australia-Sydney-01", OTHER_REGION],
  ["Canada-Toronto-01", OTHER_REGION],
  ["Debug-01", OTHER_REGION],
  ["Demo-01", OTHER_REGION],
  ["Free-Node-01", OTHER_REGION],
  ["Single-Hop-01", OTHER_REGION],
  ["Server-01", OTHER_REGION],
  ["No-Log-01", OTHER_REGION],
  ["Direct-It-01", OTHER_REGION],
];

test("regionOfName achieves 100% accuracy on the curated node naming corpus", () => {
  const failures = [];
  for (const [name, expected] of CORPUS) {
    const actual = regionOfName(name);
    if (actual !== expected) {
      failures.push(`${name}: expected ${expected}, got ${actual}`);
    }
  }
  const accuracy = (CORPUS.length - failures.length) / CORPUS.length;
  assert.equal(
    failures.length,
    0,
    `accuracy ${(accuracy * 100).toFixed(1)}% (${CORPUS.length - failures.length}/${CORPUS.length}):\n${failures.join("\n")}`,
  );
});

test("flag emoji always takes precedence over conflicting region keywords", () => {
  assert.equal(regionOfName("🇺🇸 香港中转 01"), "us");
  assert.equal(regionOfName("🇯🇵 US-LAX-Relay"), "jp");
  assert.equal(regionOfName("🇸🇬 HKG-Direct"), "sg");
});

test("GroupCard.tsx contains no hardcoded region literals", () => {
  const source = readFileSync(new URL("./GroupCard.tsx", import.meta.url), "utf8");
  for (const forbidden of ["香港", "洛杉矶", "法兰克福", "🇭🇰", "🇺🇸"]) {
    assert.equal(
      source.includes(forbidden),
      false,
      `GroupCard.tsx should not embed region literal ${forbidden}`,
    );
  }
  assert.ok(REGIONS.length >= 8);
});
