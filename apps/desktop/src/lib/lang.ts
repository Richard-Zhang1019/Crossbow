export type Lang = "zh" | "en";

export function isLang(value: unknown): value is Lang {
  return value === "zh" || value === "en";
}

/** 设置存储或后端事件里的语言值：白名单之外的值回落到中文，避免 dict[lang] 取到 undefined。 */
export function asLang(value: unknown): Lang {
  return isLang(value) ? value : "zh";
}
