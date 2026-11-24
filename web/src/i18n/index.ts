import { useEffect, useState } from "react";

import { EN } from "./dict.en";
import { ZH_HANT } from "./dict.zh-hant";

/**
 * 多语言唯一机制：
 * - key 只有一种形式：中文原文（gettext 风格）
 * - 每种语言一张字典；查不到原样显示 key
 * - 切换语言整页重载，避免组件级订阅不一致
 */

export type Lang = "zh-Hans" | "zh-Hant" | "en";

type Dict = Record<string, string>;

const DICTS: Record<Lang, Dict> = {
  "zh-Hans": {},
  "zh-Hant": ZH_HANT,
  en: EN,
};

const KEY = "mt.lang";

export function getLang(): Lang {
  const saved = localStorage.getItem(KEY);
  if (saved === "zh-Hans" || saved === "zh-Hant" || saved === "en") return saved;
  const nav = typeof navigator !== "undefined" ? navigator.language : "zh-Hans";
  if (nav.startsWith("en")) return "en";
  if (nav.includes("Hant") || nav.includes("TW") || nav.includes("HK")) return "zh-Hant";
  return "zh-Hans";
}

export function setLang(lang: Lang) {
  localStorage.setItem(KEY, lang);
  window.location.reload();
}

type Vars = Record<string, string | number>;

export function t(key: string, lang?: Lang | Vars, forceLang?: Lang): string {
  let lang2: Lang = getLang();
  let vars: Vars | undefined;
  if (typeof lang === "object" && lang !== null) vars = lang;
  else if (typeof lang === "string") lang2 = lang;
  // 第三个参数：既带变量、又要指定语言时用 t(key, vars, lang)
  if (forceLang) lang2 = forceLang;
  let out = DICTS[lang2][key] ?? key;
  if (vars) for (const [k, v] of Object.entries(vars)) out = out.split("{" + k + "}").join(String(v));
  return out;
}

/** 仅用于让调用方拿到当前语言；切换语言会重载页面。 */
export function useLang(): Lang {
  const [lang] = useState<Lang>(() => getLang());
  useEffect(() => {}, []);
  return lang;
}
