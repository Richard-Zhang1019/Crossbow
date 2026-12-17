import assert from "node:assert/strict";
import { test } from "node:test";
import { noticeDescription, noticeTitle } from "./presentation.ts";

// A stand-in for the bilingual copy table: known codes resolve, unknown codes come back as-is.
const COPY = {
  "import.done": "订阅导入成功",
  "logs.exported": "脱敏日志已导出",
  "store.recovered": "配置恢复结果",
  "tun.externalProxy": "检测到外部系统代理，请手动关闭",
  "tun.externalProxy.hint": "处理后提示会自动解除。",
  "sysproxy.restoreFailed": "系统代理恢复未完成",
  "sysproxy.restoreFailed.hint": "系统代理可能仍指向已停止的内核端口。",
  "core.safeMode": "已进入安全模式",
  "safeMode.hint": "覆写导致内核启动失败，已临时禁用全部覆写。",
  "core.install": "下载安装内核",
  "stage.downloading": "正在下载内核…",
  "core.restarting": "正在重启内核，稍后请重试。",
  "core.restarting.hint": "",
  "customGroups.degraded": "订阅已更新，部分自定义组受影响",
  "customGroups.degraded.hint": "已自动跳过失效节点或空组。",
  error: "操作失败",
  success: "操作成功",
  info: "提示",
  warning: "需要注意",
  progress: "正在处理",
  failedHint: "操作未完成，请查看详情后重试。",
};
const text = (code) => COPY[code] ?? code;
const hint = (code) => COPY[`${code}.hint`] ?? "";
const DICT = { "backup.title": "恢复快照", "profiles.title": "配置" };
const translate = (key) => (Object.hasOwn(DICT, key) ? DICT[key] : null);
const notice = (fields) => ({
  kind: "info",
  code: "",
  title: "",
  titleKey: "",
  description: "",
  ...fields,
});
const body = (fields) => noticeDescription(notice(fields), text, translate, hint);

test("title comes from the dictionary key, then the stored title, then the code", () => {
  assert.equal(noticeTitle(notice({ titleKey: "backup.title" }), text, translate), "恢复快照");
  assert.equal(noticeTitle(notice({ title: "写死的标题" }), text, translate), "写死的标题");
  assert.equal(
    noticeTitle(notice({ code: "import.done", kind: "success" }), text, translate),
    "订阅导入成功",
  );
});

test("a title key that is not in the dictionary falls back instead of showing the raw key", () => {
  // The startup recovery notice set title_key = "store.recovered", which only exists as a code.
  const startup = notice({
    kind: "warning",
    code: "store.recovered",
    titleKey: "store.recovered",
    description: "主文件不可用……",
  });
  assert.equal(noticeTitle(startup, text, translate), "配置恢复结果");
  assert.equal(body(startup), "主文件不可用……");
});

test("explicit descriptions win and the core download stage is resolved at display time", () => {
  assert.equal(
    body({ description: "系统代理可能仍指向已停止的内核端口。" }),
    "系统代理可能仍指向已停止的内核端口。",
  );
  assert.equal(body({ code: "core.install", description: "downloading" }), "正在下载内核…");
});

test("a result published with only a code and a title key resolves its body from the code", () => {
  assert.equal(
    body({ kind: "success", code: "logs.exported", titleKey: "backup.title" }),
    "脱敏日志已导出",
  );
  assert.equal(body({ kind: "success", code: "logs.exported", title: "Logs" }), "脱敏日志已导出");
});

test("an error with a dictionary title keeps the retry hint because it carries no code", () => {
  assert.equal(
    body({ kind: "error", titleKey: "backup.title", description: "" }),
    "操作未完成，请查看详情后重试。",
  );
});

test("backend notices without a title keep their existing copy: the code is the title, hints go in the body", () => {
  assert.equal(body({ kind: "warning", code: "tun.externalProxy" }), "处理后提示会自动解除。");
  assert.equal(
    body({ kind: "warning", code: "sysproxy.restoreFailed" }),
    "系统代理可能仍指向已停止的内核端口。",
  );
  assert.equal(
    body({ kind: "warning", code: "core.safeMode" }),
    "覆写导致内核启动失败，已临时禁用全部覆写。",
  );
  assert.equal(
    body({ kind: "warning", code: "customGroups.degraded" }),
    "已自动跳过失效节点或空组。",
  );
  assert.equal(
    body({ kind: "error", code: "profile.updateFailed" }),
    "操作未完成，请查看详情后重试。",
  );
  assert.equal(body({ kind: "success", code: "import.done" }), "");
  assert.equal(body({ kind: "info" }), "");
});

test("an unknown code next to a title is never echoed as the body", () => {
  assert.equal(body({ kind: "success", code: "not.a.code", titleKey: "backup.title" }), "");
});

test("title and body never throw on the shape the backend returns", () => {
  const empty = { kind: "error" };
  assert.equal(noticeTitle(empty, text, translate), "操作失败");
  assert.equal(body(empty), "操作未完成，请查看详情后重试。");
});

test("core.restarting resolves from current copy instead of frozen pre-translated description", () => {
  const stale = {
    kind: "info",
    code: "core.restarting",
    titleKey: "profiles.title",
    description: "Core is restarting; try again shortly.",
  };
  assert.equal(body(stale), "正在重启内核，稍后请重试。");
  assert.equal(
    body({
      kind: "info",
      code: "core.restarting",
      description: "Core is restarting; try again shortly.",
    }),
    "",
  );
});
