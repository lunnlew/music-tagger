import type { Lang } from "../../i18n";

/**
 * 重复文件控制台的纯逻辑（#491）。
 *
 * 症状（2026-12-03 产品体验评审）：后端 `/api/duplicates` 早就有三档分组
 * （疑似 / 确定 / 同一录音），`duplicatesApi` 也在 client 里定义好了，但**没有任何
 * 组件引用它**——`/duplicates` 直接重定向到 `/library?smart=duplicate`，用户看到的
 * 只是「指纹相同的扁平列表」：不知道哪几首是一组、差在哪、该留哪个。
 *
 * 这个文件只放**不渲染 DOM 也能跑**的部分（分档、建议保留、体积格式化、差异对比），
 * 组件负责画；用例因此不必挂 React，直接断言行为。
 */

/** 三档口径从强到弱：判断依据不同，界面必须分开说，不能混成一个「重复」。 */
export const DUP_KIND_ORDER = ["exact", "acoustic", "meta"] as const;

export type DupKind = (typeof DUP_KIND_ORDER)[number];

export interface DupMember {
  track_id: number;
  rel_path: string;
  file_size: number;
  title: string;
  artist: string;
  /** 扩展名推出来的格式标签，未知为空串 */
  format: string;
  lossless: boolean;
}

/** 三个分组结构一致（后端 `DuplicateGroup` / `ExactGroup`），这里只声明用到的字段。 */
export interface DupGroupLike {
  key: string;
  count: number;
  total_bytes: number;
  paths: string[];
  track_ids: number[];
  members: DupMember[];
  suggested_keep_track_id?: number | null;
  title?: string;
  artist?: string;
  /** 仅 exact / acoustic 有 */
  fp?: string;
  /** 指纹的展示串（`fp` 截断后的形态，见 `shortFingerprint`）；无指纹时为空串 */
  fpDisplay?: string;
  /** 截断前的完整指纹，界面放进 `title` 供核对 */
  fpFull?: string;
}

/**
 * 指纹的展示串（#665 选项 1：把「组内对照（指纹）」摆到界面上）。
 *
 * 后端三种形态：`c:<16 hex>`（内容指纹）、`a:<16 hex>`（文件自带 AcoustID）、
 * `cp:<很长的 Chromaprint>`。前两种本来就短，原样显示；Chromaprint 有几百个字符，
 * 整串塞进界面上会把排版冲散，所以只保留前 16 个字符并以 `…` 结尾——
 * 完整值由调用方放进 `title`，需要核对时鼠标悬停即可。
 */
export function shortFingerprint(fp: string | null | undefined): string {
  const s = (fp ?? "").trim();
  if (!s) return "";
  const colon = s.indexOf(":");
  const prefix = colon >= 0 ? s.slice(0, colon + 1) : "";
  const body = colon >= 0 ? s.slice(colon + 1) : s;
  if (body.length <= 16) return prefix + body;
  return `${prefix}${body.slice(0, 16)}…`;
}

/** 一屏里的一档：kind + 该档的组（顺序保持后端给的顺序，界面不重排）。 */
export interface DupBucket<K extends DupKind = DupKind> {
  kind: K;
  groups: DupGroupLike[];
  /** 该档涉及的曲目总数（不是组数） */
  tracks: number;
  /** 该档合计可回收字节（每组减去建议保留那条） */
  reclaimable: number;
}

/** 小组标签：优先标题·艺术家，退化到第一个文件名。 */
export function groupLabel(g: DupGroupLike): string {
  const t = (g.title ?? "").trim();
  const a = (g.artist ?? "").trim();
  if (t && a) return `${t} · ${a}`;
  if (t) return t;
  return baseName((g.paths ?? [])[0] ?? "");
}

export function baseName(p: string): string {
  const parts = p.split(/[\\/]/);
  return parts[parts.length - 1] ?? p;
}

/**
 * 组内成员（#746）。
 *
 * 接口约定里 `members` 一定在，但这**不是一份可以无条件信任的前提**：桌面端把
 * `web/dist` 与 `mt-server.exe` 分两次构建，版本错位时服务端可能根本不发
 * `members`（#570 之前的服务端就没有这个字段，2026-12-08 的 e2e 实测正撞上
 * 12-04 的旧二进制）。那时 `g.members[0]` 抛
 * `Cannot read properties of undefined (reading '0')`，整个「重复文件」页白屏——
 * 一条缺失的字段不该让整页打不开。
 *
 * 因此所有读成员的地方都从这里取：缺字段等价于「这一组没有成员明细」。
 */
export function groupMembers(g: DupGroupLike): DupMember[] {
  return Array.isArray(g.members) ? g.members : [];
}

/** 建议保留的那条；后端没给时退回第一条（不猜，界面也不崩）。 */
export function keepMember(g: DupGroupLike): DupMember | undefined {
  const members = groupMembers(g);
  const keepId = g.suggested_keep_track_id;
  if (keepId != null) {
    const hit = members.find((m) => m.track_id === keepId);
    if (hit) return hit;
  }
  return members[0];
}

/**
 * 可回收体积 = 组内除「建议保留」以外的体积合计。
 * 这是用户按组合并时真正能省下的空间，比 `total_bytes` 有意义。
 */
export function reclaimableBytes(g: DupGroupLike): number {
  const keep = keepMember(g);
  if (!keep) return 0;
  return groupMembers(g).reduce((n, m) => n + (m.track_id === keep.track_id ? 0 : m.file_size), 0);
}

/**
 * 指纹那一行的译者签名（与 `i18n` 的 `t(key, vars, lang)` 同形，第三个参数强制语言）。
 *
 * **注入而不是直接 import `t`**：本文件被 `web/scripts/*.test.mjs` 用 node 直接加载，
 * 而 `i18n/index.ts` 用的是无扩展名相对导入（`./dict.en`），node 的 ESM 解析器
 * 解析不到 —— 一旦在这里 `import { t } from "../../i18n"`，`duplicates-console`
 * / `duplicates-fingerprint` / `duplicates-same-path` 三个既有用例会全部
 * `ERR_MODULE_NOT_FOUND`。注入同时让三语都能在 `node:test` 里被真的断言。
 *
 * 语言标识用 `import type` 取 `Lang`：类型导入在编译/擦除后不产生 `require`，
 * 所以 node 直接加载本文件时不受影响，值域又不必手抄一份。
 */
export type FingerprintTranslate = (
  key: string,
  vars: Record<string, string | number>,
  lang: Lang,
) => string;

/**
 * 指纹那一行到底显示什么（#734 / 父单 #665）。
 *
 * 这段文案原先内联在 `DuplicatesPage.tsx` 的 JSX 里，于是**最终渲染串零覆盖**：
 * 验证轮 2 的两个反例都存活 —— 把指纹块改成永不渲染、或把 `size` 传成原始字节
 * （界面显示「合计 3145728」），14 条既有断言全绿。抽成函数后，三语输出、
 * 「不含 `MB MB`」「不含未替换的 `{fp}` / `{size}`」「`size` 走 `formatBytes`」
 * 都能在同一层钉住，组件只负责 `<div>` 外壳。
 *
 * 返回空串 = 这一组没有可展示的指纹（疑似重复档），组件据此**不渲染**那一行；
 * 保留空串而不是让组件自己判空，是为了让「不渲染」这个行为可被断言。
 */
export function fingerprintLine(
  kind: DupKind,
  g: DupGroupLike,
  lang: Lang,
  t: FingerprintTranslate,
): string {
  const fp = g.fpDisplay ?? shortFingerprint(g.fp);
  if (!fp) return "";
  // 只有 exact 档是「指纹完全相同（确定重复）」；acoustic 档是「同一录音」。
  // meta 档没有指纹（`fp` 缺省），上面那行 `if (!fp)` 已经返回空串。
  if (kind === "exact") {
    return t(
      "指纹完全相同（确定重复）· 指纹 {fp} · 合计 {size}",
      { fp, size: formatBytes(g.total_bytes) },
      lang,
    );
  }
  return t("指纹 {fp} · 同一录音", { fp }, lang);
}

/** 人类可读的体积：B / KB / MB / GB，保留一位小数（0 字节显示 `0 B`）。 */
export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = n;
  let u = 0;
  while (v >= 1024 && u < units.length - 1) {
    v /= 1024;
    u += 1;
  }
  // 字节数不带小数位：`1,024 B` 比 `1.0 KB` 更不误导
  if (u === 0) return `${Math.round(v)} B`;
  return `${v.toFixed(1)} ${units[u]}`;
}

/** 把三个数组装成三档，并算好每档的曲目数与可回收体积。 */
export function buildBuckets(input: {
  exact?: DupGroupLike[] | null;
  acoustic?: DupGroupLike[] | null;
  groups?: DupGroupLike[] | null;
}): DupBucket[] {
  const raw: Record<DupKind, DupGroupLike[]> = {
    exact: input.exact ?? [],
    acoustic: input.acoustic ?? [],
    meta: input.groups ?? [],
  };
  return DUP_KIND_ORDER.map((kind) => {
    // 指纹只在这里过一道：展示串与完整值同时挂上，组件因此不重复实现截断规则。
    const groups = raw[kind].map((g) => ({
      ...g,
      fpDisplay: shortFingerprint(g.fp),
      fpFull: (g.fp ?? "").trim(),
    }));
    return {
      kind,
      groups,
      tracks: groups.reduce((n, g) => n + g.count, 0),
      reclaimable: groups.reduce((n, g) => n + reclaimableBytes(g), 0),
    };
  });
}

/**
 * 组内两条成员的差异（只列**真的不同**的项，界面因此不会用一整屏相同的值）。
 *
 * 返回空数组 = 除了路径以外完全一致（此时唯一的差别是文件本身）。
 */
export function diffMembers(a: DupMember, b: DupMember): { label: string; a: string; b: string }[] {
  const rows: { label: string; a: string; b: string }[] = [];
  const push = (label: string, av: string, bv: string) => {
    if (av !== bv) rows.push({ label, a: av || "—", b: bv || "—" });
  };
  push("格式", (a.format ?? "").toUpperCase(), (b.format ?? "").toUpperCase());
  push("大小", formatBytes(a.file_size), formatBytes(b.file_size));
  push("标题", a.title, b.title);
  push("艺术家", a.artist, b.artist);
  return rows;
}

/**
 * 组详情里「两版差异」这一块该显示什么（#746）。
 *
 * 三种形态分开，因为它们对用户的含义完全不同：
 *
 * - `insufficient`：成员明细不足两条（老服务端不发 `members`、或组里真的只有一条）。
 *   此时**没有可对照的两版**，整块不出现——不能拿空数组去 `[0]`/`[1]`。
 * - `same-path`：两条记录指向**同一个文件**（同一路径被收进两条曲目记录）。
 *   这不是「两个副本」，说「除文件本身外没有差异」会误导用户去删其中一个，
 *   所以单独一句说明「同一文件，无需比对」。
 * - `diff`：正常的两条不同文件，逐项列出真的不同的地方。
 */
export type PairComparison =
  | { kind: "insufficient"; members: number }
  | { kind: "same-path"; path: string }
  | { kind: "diff"; rows: { label: string; a: string; b: string }[] };

export function pairComparison(g: DupGroupLike): PairComparison {
  const members = groupMembers(g);
  if (members.length < 2) return { kind: "insufficient", members: members.length };
  const [a, b] = members;
  const pathA = (a.rel_path ?? "").trim();
  if (pathA && pathA === (b.rel_path ?? "").trim()) return { kind: "same-path", path: pathA };
  return { kind: "diff", rows: diffMembers(a, b) };
}

/** 筛选/搜索：按组标签与任一成员的路径命中，大小写不敏感。 */
export function filterGroups(groups: readonly DupGroupLike[], term: string): DupGroupLike[] {
  const q = term.trim().toLowerCase();
  if (!q) return groups.slice();
  return groups.filter((g) => {
    if (groupLabel(g).toLowerCase().includes(q)) return true;
    return groupMembers(g).some((m) => (m.rel_path ?? "").toLowerCase().includes(q));
  });
}

/** 「标记为不重复」要提交的组键：一档一组，原样回传后端。 */
export function keysToIgnore(groups: readonly DupGroupLike[]): string[] {
  return groups.map((g) => g.key).filter((k) => typeof k === "string" && k.length > 0);
}

/**
 * 「已忽略 N 组」入口该不该出现（#571 第 6 条）。
 *
 * 忽略过的组被后端过滤掉了，界面如果不主动说一句「N 组已忽略」，用户会以为
 * 数据丢了；反过来，一次都没标过时这个入口不该占地方（0 组没什么可恢复）。
 * 未知（接口失败 / 老后端没这个字段）一律不显示——不要用 0 冒充「没标过」之外的含义。
 */
export function ignoredEntryVisible(total: number | null | undefined): boolean {
  return typeof total === "number" && Number.isFinite(total) && total > 0;
}

/**
 * 「恢复全部」按钮能不能点：没有可恢复项、或已有写在跑时不行。
 *
 * **不看只读挂载**（#313 / ADR-0003）：只读只拦「改音频文件」的写入，而恢复
 * 改的只是一个展示偏好键（不是标签、不是文件）。同一页的「标记为不重复」也不设
 * 只读门闩——否则只读挂载下能忽略、却不能撤销忽略，那才是真正的死路。
 */
export function canRestoreIgnored(
  total: number | null | undefined,
  flags: { readOnly: boolean; busy: boolean },
): boolean {
  return ignoredEntryVisible(total) && !flags.busy;
}

/** 组键拆出来的「档位 + 成员数」（#573 第 3 项）。 */
export interface IgnoredKeyParts {
  /** `exact` / `acoustic` / `meta`；认不出的原样保留 */
  kind: string;
  /** 组里几首（成员 id 的个数）；解析不出来是 0 */
  count: number;
}

/**
 * 把「已忽略」清单里的组键拆成界面能读的档位与成员数。
 *
 * 组键是后端 `group_key` 的原样输出：`<档位>:<成员 id,逗号分隔>`，例如
 * `exact:3,7`。界面只显示档位与「几首」——成员 id 对用户没有意义，
 * 但**逐组恢复**要原样把整串传回后端，所以只解析、不改写。
 *
 * 解析不出来（老后端塞了别的形状）返回 `null`，调用方回落成显示原串：
 * 猜一个档位比显示原始键更糟（会误导用户以为标的是另一类重复）。
 */
export function parseIgnoredKey(key: string): IgnoredKeyParts | null {
  const raw = typeof key === "string" ? key.trim() : "";
  const at = raw.indexOf(":");
  if (at <= 0 || at === raw.length - 1) return null;
  const kind = raw.slice(0, at);
  const ids = raw
    .slice(at + 1)
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s.length > 0 && /^-?\d+$/.test(s));
  if (ids.length === 0) return null;
  return { kind, count: ids.length };
}

