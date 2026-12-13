import type { Notification } from "./service";

type NoticeText = Pick<
  Notification,
  "kind" | "code" | "title" | "titleKey" | "description"
>;

/** 通知码 → 当前语言文案（service.ts 的 notificationText）。 */
export type NoticeTextFn = (
  code: string,
  params?: Record<string, string | number>,
) => string;
/** 字典键 → 当前语言文案；字典里没有这个键时返回 null。 */
export type NoticeTranslateFn = (key: string) => string | null;

/**
 * 标题：字典键优先（展示时才解析，切语言后历史记录跟着变），其次是发布方写死的
 * 标题，最后回落到通知码对应的文案。titleKey 经后端回传是宽泛的 string，
 * 字典里没有时不能把键名当标题显示（启动恢复通知曾因此显示成 store.recovered）。
 */
export function noticeTitle(
  notice: NoticeText,
  text: NoticeTextFn,
  translate: NoticeTranslateFn,
): string {
  return (
    (notice.titleKey && translate(notice.titleKey)) ||
    notice.title ||
    text(notice.code || notice.kind)
  );
}

/**
 * 正文。显式描述优先（下载内核的阶段码在展示时解析）。
 *
 * 标题已由字典键或写死标题给出、且带有通知码时，码对应的文案就是这条通知要
 * 报告的事，放到正文：前端发布的结果通知只传码，不把预翻译的句子写进历史。
 * 错误统一附「查看详情后重试」；其余按码取提示语。
 */
export function noticeDescription(
  notice: NoticeText,
  text: NoticeTextFn,
  translate: NoticeTranslateFn,
  hint: (code: string) => string,
): string {
  const titled =
    (notice.titleKey && translate(notice.titleKey)) || notice.title;
  if (notice.code === "core.restarting") {
    return titled ? text("core.restarting") : hint("core.restarting");
  }
  if (notice.description) {
    return notice.code === "core.install"
      ? text(`stage.${notice.description}`)
      : notice.description;
  }
  const own = notice.code && titled ? text(notice.code) : "";
  // 未知码时 text 原样返回码本身，不能把它当成正文。
  if (own && own !== notice.code) return own;
  if (notice.code === "sysproxy.restoreFailed")
    return text(`${notice.code}.hint`);
  if (notice.kind === "error") return text("failedHint");
  if (notice.code === "core.safeMode") return text("safeMode.hint");
  if (
    notice.code === "tun.externalProxy" ||
    notice.code === "tun.manualRecovery"
  ) {
    return text(`${notice.code}.hint`);
  }
  return hint(notice.code);
}
