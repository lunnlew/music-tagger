/**
 * i18n 骨架（M7）：三语词典 + 本地持久化。
 * 原则：只翻译界面文案；标签/源数据永远保持原文（写入用原文）。
 * 全屏接线逐步做，这里先提供机制与导航级文案。
 */

export type Lang = "zh-Hans" | "zh-Hant" | "en";

type Dict = Record<string, string>;

const zhHans: Dict = {
  "app.name": "音橱",
  "nav.library": "曲库",
  "nav.review": "人工复核",
  "nav.match": "专辑匹配",
  "nav.encoding": "编码修复",
  "nav.organize": "整理归档",
  "nav.history": "历史版本",
  "nav.jobs": "任务中心",
  "nav.import": "导入",
  "nav.export": "导出",
  "nav.locks": "锁",
  "nav.duplicates": "重复文件",
  "nav.trash": "回收区",
  "nav.settings": "设置",
  "act.scan": "扫描",
  "act.match": "匹配",
  "act.write": "写入",
  "act.pause": "暂停",
  "act.retry": "仅重试失败项",
  "state.ready": "就绪",
  "state.offline": "离线",
  "lib.offline.readonly": "当前离线，只读浏览",
};

const zhHant: Dict = {
  ...zhHans,
  "app.name": "音櫥",
  "nav.library": "曲庫",
  "nav.review": "人工複核",
  "nav.match": "專輯匹配",
  "nav.encoding": "編碼修復",
  "nav.organize": "整理歸檔",
  "nav.history": "歷史版本",
  "nav.jobs": "任務中心",
  "nav.import": "匯入",
  "nav.export": "匯出",
  "nav.locks": "鎖",
  "nav.duplicates": "重複檔案",
  "nav.trash": "回收區",
  "nav.settings": "設定",
  "act.scan": "掃描",
  "act.match": "匹配",
  "act.write": "寫入",
  "act.pause": "暫停",
  "act.retry": "僅重試失敗項",
  "state.ready": "就緒",
  "state.offline": "離線",
  "lib.offline.readonly": "目前離線，唯讀瀏覽",
};

const en: Dict = {
  "app.name": "Music Shelf",
  "nav.library": "Library",
  "nav.review": "Review queue",
  "nav.match": "Album match",
  "nav.encoding": "Encoding fix",
  "nav.organize": "Organize",
  "nav.history": "History",
  "nav.jobs": "Jobs",
  "nav.import": "Import",
  "nav.export": "Export",
  "nav.locks": "Locks",
  "nav.duplicates": "Duplicates",
  "nav.trash": "Trash",
  "nav.settings": "Settings",
  "act.scan": "Scan",
  "act.match": "Match",
  "act.write": "Write",
  "act.pause": "Pause",
  "act.retry": "Retry failed only",
  "state.ready": "Ready",
  "state.offline": "Offline",
  "lib.offline.readonly": "Offline — read-only browsing",
};

const DICTS: Record<Lang, Dict> = { "zh-Hans": zhHans, "zh-Hant": zhHant, en };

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
  window.dispatchEvent(new CustomEvent("mt-lang", { detail: lang }));
}

export function t(key: string, lang: Lang = getLang()): string {
  return DICTS[lang][key] ?? DICTS["zh-Hans"][key] ?? key;
}