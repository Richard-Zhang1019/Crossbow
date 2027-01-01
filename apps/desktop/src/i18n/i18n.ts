import { useCallback, useEffect, useState } from "react";
import { ipc } from "@/services/ipc";
import { reportDiagError } from "@/lib/diagLog";
import { asLang, type Lang } from "@/lib/lang";
import { interpolate } from "@/lib/interpolate";
import { zh } from "./zh";
import { en } from "./en";

export type { Lang } from "@/lib/lang";

// 交叉校验：一种语言缺键时这里直接报编译错误（#753：stats.resumed 曾只缺在通知里）。
// 标注为 Record<Lang, …> 让 dict[lang] 按 Tk 索引始终有值，取值处不再需要兜底。
const dict: Record<Lang, Record<TKey, string>> = { zh, en } as const satisfies {
  zh: Record<keyof typeof en, string>;
  en: Record<keyof typeof zh, string>;
};

let lang: Lang = "zh";
const listeners = new Set<() => void>();

export { asLang, isLang } from "@/lib/lang";

function syncDocumentLang(l: Lang) {
  if (typeof document !== "undefined") {
    document.documentElement.lang = l === "zh" ? "zh-CN" : "en";
  }
}

export function setLang(l: Lang) {
  syncDocumentLang(l);
  if (l === lang) return;
  lang = l;
  for (const f of listeners) f();
}

export function currentLang(): Lang {
  return lang;
}

export type TKey = keyof typeof zh & keyof typeof en;

export function useT() {
  const [activeLang, setActiveLang] = useState<Lang>(lang);
  useEffect(() => {
    const sync = () => setActiveLang(lang);
    listeners.add(sync);
    setActiveLang(lang);
    return () => {
      listeners.delete(sync);
    };
  }, []);
  return useCallback(
    (key: TKey, params?: Record<string, string | number>): string =>
      interpolate(dict[activeLang][key], params),
    [activeLang],
  );
}

/** 后端数据驱动的键（通知 titleKey 等）：字典里有才翻译，否则返回 null 交给调用方兜底。 */
export function translate(key: string, params?: Record<string, string | number>): string | null {
  const table: Record<string, string> = dict[lang];
  return Object.hasOwn(table, key) ? interpolate(table[key], params) : null;
}

/** 同上，但未知键原样显示（后端新增而前端尚无文案的检查项 id 等）。 */
export function lookup(key: string, params?: Record<string, string | number>): string {
  return translate(key, params) ?? key;
}

/** 启动时调用：读取持久化语言并跟随设置页修改。 */
let initialized = false;
export function initLang({ skipRead = false }: { skipRead?: boolean } = {}) {
  if (initialized) return;
  initialized = true;
  syncDocumentLang(lang);
  if (!skipRead) {
    ipc
      .getUiSettings()
      .then((u) => setLang(asLang(u.lang)))
      .catch((error) => reportDiagError("i18n-init-settings", error)); // 读取失败保持默认语言，设置页可再改
  }
  // 应用生命周期监听：模块单例存活期间永不退订（有意为之）；
  // 注册失败则语言固定为默认，避免未处理 rejection（#562-7）
  ipc
    .onLang((l) => setLang(asLang(l)))
    .catch((error) => reportDiagError("i18n-lang-listener", error));
}
