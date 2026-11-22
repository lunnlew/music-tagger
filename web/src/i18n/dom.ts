import { getLang, type Lang } from "./index";
import { EN_PHRASES } from "./phrases.en";

/**
 * DOM 文本翻译层：把页面里未走 t() 的中文文本节点，按短语词典替换成英文。
 * 只处理文本节点与 placeholder/title/aria-label 属性；切回中文时还原原文。
 */

const originals = new WeakMap<Text, string>();
const origAttrs = new WeakMap<Element, Map<string, string>>();
let observer: MutationObserver | null = null;

const ATTRS = ["placeholder", "title", "aria-label"];

function norm(s: string): string {
  return s.replace(/\s+/g, " ").trim();
}


/** 带数字/变量、无法整串匹配的模板文本：正则 + 替换（$1 保留变量）。 */
const PATTERNS: [RegExp, string][] = [
  [/^(\d+) 个字段疑似编码错误$/, "$1 fields look mis-encoded"],
  [/^(\d+) 个任务进行中$/, "$1 jobs running"],
  [/^全部 (\d+) 个文件$/, "All $1 files"],
  [/^库 ID (\d+) · 来自 \/api\/tracks$/, "Library ID $1 · from /api/tracks"],
  [/^(\d+) 条版本历史$/, "$1 versions"],
  [/^(\d+) 个文件 · 合计 ([\d.]+) MB$/, "$1 files · $2 MB total"],
  [/^(\d+) 个锁$/, "$1 locks"],
  [/^全部 (\d+)$/, "All $1"],
  [/^第 (\d+) \/ (\d+) 张 · 待处理 (\d+)$/, "Item $1 / $2 · $3 open"],
  [/^(\d+) 个候选$/, "$1 candidates"],
  [/^导出 (\d+) 首$/, "Export $1 tracks"],
  [/^导入 (\d+) 行$/, "Import $1 rows"],
  [/^当前 v(.+)$/, "Current v$1"],
  [/^(\d+) 份 · ([\d.]+) MB · 最新 (.+)$/, "$1 copies · $2 MB · latest $3"],
  [/^创建 · (\w+) · (\d+)\/(\d+)$/, "Created · $1 · $2/$3"],
  [/^(.+) · 12 首$/, "$1 · 12 tracks"],
  [/^(\d+) 处改动$/, "$1 changes"],
  [/^曲目 #(\d+)$/, "Track #$1"],
  [/^已体检 (\d+) 首 · 命中 (\d+)$/, "Scanned $1 · $2 hits"],
  [/^(\d+) 组 · 只报告，不自动删$/, "$1 groups · report only, never auto-delete"],
  [/^开始扫描 (.+) →$/, "Scan $1 →"],
  [/^v(.+) · 只读$/, "v$1 · read-only"],
  [/^owner (.+) · 永久$/, "owner $1 · permanent"],
  [/^(\d+) 个根 · ([\d,]+) 首$/, "$1 roots · $2 tracks"],
  [/^(\d+) 个根 · ([\d,]+) 首 · (.*)$/, "$1 roots · $2 tracks · $3"],
  [/^真实版本链：(\d+) 个版本（点击选中后可回退）$/, "Version chain: $1 versions (select one to revert)"],
  [/^选中版本：V-(\d+) · (.+)（(\d+) 个字段与当前不同）$/, "Selected: V-$1 · $2 ($3 fields differ)"],
  [/^(\d+) 个任务$/, "$1 jobs"],
  [/^行（暂不落库）$/, "rows (not written yet)"],
  [/^任务总数 (\d+)$/, "Total jobs $1"],
  [/^(.+) 创建 · (\w+) · (\d+)\/(\d+)$/, "$1 · $2 · $3/$4"],
  [/^(\d+) 个字段$/, "$1 fields"],
  [/^(\d+) 个根 ·$/, "$1 roots ·"],
];
function translateTextNode(node: Text) {
  const raw = node.nodeValue;
  if (!raw) return;
  const key = norm(raw);
  if (!key) return;
  let en = EN_PHRASES[key];
  if (!en) {
    for (const [re, rep] of PATTERNS) {
      if (re.test(key)) {
        en = key.replace(re, rep);
        break;
      }
    }
  }
  if (!en) return;
  if (!originals.has(node)) originals.set(node, raw);
  const lead = raw.match(/^\s*/)?.[0] ?? "";
  const tail = raw.match(/\s*$/)?.[0] ?? "";
  const next = lead + en + tail;
  if (node.nodeValue !== next) node.nodeValue = next;
}

function restoreTextNode(node: Text) {
  const o = originals.get(node);
  if (o !== undefined) {
    if (node.nodeValue !== o) node.nodeValue = o;
    originals.delete(node);
  }
}

function walk(root: Node, lang: Lang) {
  if (root.nodeType === Node.TEXT_NODE) {
    if (lang === "en") translateTextNode(root as Text);
    else restoreTextNode(root as Text);
    return;
  }
  if (!(root instanceof Element) && root.nodeType !== Node.DOCUMENT_NODE) return;
  if (root instanceof Element) {
    if (root.tagName === "SCRIPT" || root.tagName === "STYLE") return;
    const saved = origAttrs.get(root);
    for (const attr of ATTRS) {
      const val = root.getAttribute(attr);
      if (!val) continue;
      const key = norm(val);
      if (lang === "en") {
        const en = EN_PHRASES[key];
        if (!en) continue;
        const map = saved ?? new Map<string, string>();
        if (!map.has(attr)) map.set(attr, val);
        origAttrs.set(root, map);
        root.setAttribute(attr, en);
      } else if (saved?.has(attr)) {
        root.setAttribute(attr, saved.get(attr)!);
      }
    }
  }
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let n: Node | null = walker.nextNode();
  while (n) {
    if (lang === "en") translateTextNode(n as Text);
    else restoreTextNode(n as Text);
    n = walker.nextNode();
  }
}

export function applyDomI18n() {
  if (typeof document === "undefined") return;
  const lang = getLang();
  walk(document.body, lang);

  if (!observer) {
    observer = new MutationObserver((muts) => {
      if (getLang() !== "en") return;
      for (const m of muts) {
        if (m.type === "childList") {
          m.addedNodes.forEach((n) => walk(n, "en"));
        } else if (m.type === "characterData") {
          translateTextNode(m.target as Text);
        }
      }
    });
    observer.observe(document.body, {
      subtree: true,
      childList: true,
      characterData: true,
    });
  }
}

export function coverage(): { translated: number; total: number } {
  let translated = 0;
  let total = 0;
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  let n: Node | null = walker.nextNode();
  while (n) {
    const t = norm(n.nodeValue ?? "");
    if (/[\u4e00-\u9fa5]/.test(t)) {
      total += 1;
      if (!/[\u4e00-\u9fa5]/.test(t) || EN_PHRASES[t]) translated += 1;
    }
    n = walker.nextNode();
  }
  return { translated, total };
}