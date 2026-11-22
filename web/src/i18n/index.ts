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
  "nav.import": "导入",
  "nav.export": "导出",
  "nav.locks": "锁",
  "nav.duplicates": "重复文件",
  "nav.trash": "回收区",
  "act.scan": "扫描",
  "act.match": "匹配",
  "act.write": "写入",
  "act.pause": "暂停",
  "act.retry": "仅重试失败项",
  "state.ready": "就绪",
  "state.offline": "离线",
  "lib.offline.readonly": "当前离线，只读浏览",  "nav.lib": "库",
  "nav.smart": "智能列表",
  "nav.allTracks": "全部曲目",
  "nav.recent": "最近导入",
  "nav.unmatched": "未匹配",
  "nav.pending": "待确认",
  "nav.conflict": "冲突",
  "nav.dupGroups": "重复",
  "nav.artists": "艺术家",
  "nav.jobs": "任务中心",
  "nav.history": "历史版本",
  "nav.settings": "设置",
  "nav.offline": "离线",
  "title.library": "曲库",
  "title.track": "单曲编辑",
  "title.match": "专辑匹配",
  "title.review": "人工复核",
  "title.encoding": "编码修复",
  "title.organize": "整理归档",
  "title.jobs": "任务中心",
  "title.import": "导入",
  "title.export": "导出",
  "title.locks": "锁管理",
  "title.duplicates": "重复文件",
  "title.trash": "回收区",
  "title.history": "历史版本",
  "sett.title": "设置",
  "sett.general": "通用",
  "sett.automation": "自动化",
  "sett.sources": "数据源",
  "sett.library": "库与根",
  "sett.importExport": "导入导出",
  "h2.appearance": "外观",
  "h2.language": "语言",
  "h2.startup": "启动",
  "h2.update": "更新",
  "h2.data": "数据",
  "h2.about": "关于",
  "h2.level": "自动化级别",
  "h2.threshold": "判定阈值",
  "h2.fuse": "熔断与恢复",
  "h2.runtime": "运行时",
  "h2.enabledSources": "已启用的源",
  "h2.libraries": "库",
  "h2.strategy": "这个库的策略",
  "h2.import": "导入 / 导出",

  "lib.rootsSuffix": "的根目录",  "act.save": "保存更改",
  "act.discard": "放弃修改",
  "act.changeCover": "更换封面",
  "act.embedCover": "写入音频",
  "act.remove": "移除",
  "act.restore": "恢复",
  "act.restoreAll": "整批恢复",
  "act.purge": "清理过期",
  "act.scanning": "扫描中…",
  "act.saving": "写入中…",

};

const zhHant: Dict = {
  ...zhHans,
  "app.name": "音櫥",
  "nav.library": "曲庫",
  "nav.review": "人工複核",
  "nav.match": "專輯匹配",
  "nav.encoding": "編碼修復",
  "nav.organize": "整理歸檔",
  "nav.import": "匯入",
  "nav.export": "匯出",
  "nav.locks": "鎖",
  "nav.duplicates": "重複檔案",
  "nav.trash": "回收區",
  "act.scan": "掃描",
  "act.match": "匹配",
  "act.write": "寫入",
  "act.pause": "暫停",
  "act.retry": "僅重試失敗項",
  "state.ready": "就緒",
  "state.offline": "離線",
  "lib.offline.readonly": "目前離線，唯讀瀏覽",  "nav.lib": "庫",
  "nav.smart": "智慧列表",
  "nav.allTracks": "全部曲目",
  "nav.recent": "最近匯入",
  "nav.unmatched": "未匹配",
  "nav.pending": "待確認",
  "nav.conflict": "衝突",
  "nav.dupGroups": "重複",
  "nav.artists": "藝術家",
  "nav.jobs": "任務中心",
  "nav.history": "歷史版本",
  "nav.settings": "設定",
  "nav.offline": "離線",
  "title.library": "曲庫",
  "title.track": "單曲編輯",
  "title.match": "專輯匹配",
  "title.review": "人工複核",
  "title.encoding": "編碼修復",
  "title.organize": "整理歸檔",
  "title.jobs": "任務中心",
  "title.import": "匯入",
  "title.export": "匯出",
  "title.locks": "鎖管理",
  "title.duplicates": "重複檔案",
  "title.trash": "回收區",
  "title.history": "歷史版本",
  "sett.title": "設定",
  "sett.general": "通用",
  "sett.automation": "自動化",
  "sett.sources": "資料來源",
  "sett.library": "庫與根",
  "sett.importExport": "匯入匯出",
  "h2.appearance": "外觀",
  "h2.language": "語言",
  "h2.startup": "啟動",
  "h2.update": "更新",
  "h2.data": "資料",
  "h2.about": "關於",
  "h2.level": "自動化級別",
  "h2.threshold": "判定門檻",
  "h2.fuse": "熔斷與恢復",
  "h2.runtime": "執行時",
  "h2.enabledSources": "已啟用的來源",
  "h2.libraries": "庫",
  "h2.strategy": "這個庫的策略",
  "h2.import": "匯入 / 匯出",

  "lib.rootsSuffix": " 的根目錄",  "act.save": "儲存變更",
  "act.discard": "放棄修改",
  "act.changeCover": "更換封面",
  "act.embedCover": "寫入音檔",
  "act.remove": "移除",
  "act.restore": "還原",
  "act.restoreAll": "整批還原",
  "act.purge": "清理過期",
  "act.scanning": "掃描中…",
  "act.saving": "寫入中…",

};

const en: Dict = {
  "app.name": "Music Shelf",
  "nav.library": "Library",
  "nav.review": "Review queue",
  "nav.match": "Album match",
  "nav.encoding": "Encoding fix",
  "nav.organize": "Organize",
  "nav.import": "Import",
  "nav.export": "Export",
  "nav.locks": "Locks",
  "nav.duplicates": "Duplicates",
  "nav.trash": "Trash",
  "act.scan": "Scan",
  "act.match": "Match",
  "act.write": "Write",
  "act.pause": "Pause",
  "act.retry": "Retry failed only",
  "state.ready": "Ready",
  "state.offline": "Offline",
  "lib.offline.readonly": "Offline — read-only browsing",  "nav.lib": "Libraries",
  "nav.smart": "Smart lists",
  "nav.allTracks": "All tracks",
  "nav.recent": "Recently added",
  "nav.unmatched": "Unmatched",
  "nav.pending": "Pending",
  "nav.conflict": "Conflicts",
  "nav.dupGroups": "Duplicates",
  "nav.artists": "Artists",
  "nav.jobs": "Jobs",
  "nav.history": "History",
  "nav.settings": "Settings",
  "nav.offline": "Offline",
  "title.library": "Library",
  "title.track": "Track editor",
  "title.match": "Album match",
  "title.review": "Review",
  "title.encoding": "Encoding fix",
  "title.organize": "Organize",
  "title.jobs": "Jobs",
  "title.import": "Import",
  "title.export": "Export",
  "title.locks": "Locks",
  "title.duplicates": "Duplicates",
  "title.trash": "Trash",
  "title.history": "History",
  "sett.title": "Settings",
  "sett.general": "General",
  "sett.automation": "Automation",
  "sett.sources": "Sources",
  "sett.library": "Libraries",
  "sett.importExport": "Import / Export",
  "h2.appearance": "Appearance",
  "h2.language": "Language",
  "h2.startup": "Startup",
  "h2.update": "Updates",
  "h2.data": "Data",
  "h2.about": "About",
  "h2.level": "Automation level",
  "h2.threshold": "Thresholds",
  "h2.fuse": "Circuit breaker",
  "h2.runtime": "Runtime",
  "h2.enabledSources": "Enabled sources",
  "h2.libraries": "Libraries",
  "h2.strategy": "Library policy",
  "h2.import": "Import / Export",

  "lib.rootsSuffix": " roots",  "act.save": "Save changes",
  "act.discard": "Discard",
  "act.changeCover": "Change cover",
  "act.embedCover": "Write into file",
  "act.remove": "Remove",
  "act.restore": "Restore",
  "act.restoreAll": "Restore all",
  "act.purge": "Purge expired",
  "act.scanning": "Scanning…",
  "act.saving": "Saving…",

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

import { useEffect, useState } from "react";

/** 订阅语言变化：切换语言后组件重新渲染。 */
export function useLang(): Lang {
  const [lang, setLangState] = useState<Lang>(() => getLang());
  useEffect(() => {
    const h = (e: Event) => setLangState((e as CustomEvent<Lang>).detail);
    window.addEventListener("mt-lang", h);
    return () => window.removeEventListener("mt-lang", h);
  }, []);
  return lang;
}
