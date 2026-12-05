/**
 * 锁管理台的纯逻辑（#492）。
 *
 * 症状（2026-12-03 产品体验评审）：后端 `/api/locks` 早就有完整列表，
 * `LocksDrawer.tsx` 也写好了，但**没有任何页面 import 它**——用户只看到
 * 曲库筛选里一个「已锁定 N」，看不到锁列表、不知道锁在哪一层、也没有地方解锁。
 * e2e 里那句「已知缺口：当前应用没有把 LocksDrawer 挂到任何页面上」就是这条。
 *
 * 这个文件只放**不渲染 DOM 也能跑**的部分（筛选、计数、行标题、时间格式），
 * 组件负责画；用例因此不必挂 React，直接断言行为。
 */

/** ADR-0002 的作用范围，从宽到窄：父级锁子级全部继承。 */
export const LOCK_SCOPE_ORDER = ["library", "dir", "album", "track", "field"] as const;

export type LockScopeName = (typeof LOCK_SCOPE_ORDER)[number];
export type ScopeFilter = "all" | LockScopeName;

/** 列表行里本模块真正用到的字段（其余字段原样透传，不在这里重复声明）。 */
export interface LockLike {
  id: number;
  kind: string;
  /** 后端给的是小写字符串；未知值不该让整行消失 */
  scope: string;
  effect: string;
  target_key: string | null;
  owner?: string;
  /** 毫秒还是秒由后端决定；本模块只按秒解释（与 `job.created_at` 同口径） */
  acquired_at?: number | null;
  track_id?: number | null;
  track_title?: string | null;
}

/** 按范围筛选：`all` 不过滤；未知 scope 在「全部」下仍显示（不静默丢行）。 */
export function filterByScope<T extends LockLike>(items: readonly T[], scope: ScopeFilter): T[] {
  if (scope === "all") return items.slice();
  return items.filter((l) => l.scope === scope);
}

/** 每个范围各有多少条；五档都给出数字（0 也要有，界面才不会显示空白）。 */
export function countByScope(items: readonly LockLike[]): Record<LockScopeName, number> {
  const out: Record<LockScopeName, number> = {
    library: 0,
    dir: 0,
    album: 0,
    track: 0,
    field: 0,
  };
  for (const l of items) {
    const scope = l.scope as LockScopeName;
    if (scope in out) out[scope] += 1;
  }
  return out;
}

/** 范围的中文名（i18n key，调用方传 t）。 */
export function scopeLabel(scope: string, t: (k: string) => string): string {
  if (scope === "library") return t("库");
  if (scope === "dir") return t("目录");
  if (scope === "album") return t("专辑");
  if (scope === "track") return t("曲目");
  if (scope === "field") return t("字段");
  return t("未知范围");
}

/** 谁持有（ADR-0002 维度一）。 */
export function kindLabel(kind: string, t: (k: string) => string): string {
  if (kind === "business") return t("业务锁");
  if (kind === "engine") return t("引擎锁");
  if (kind === "selfprotect") return t("自保护锁");
  return t("未知类型");
}

/** 禁止什么（ADR-0002 维度二）。 */
export function effectLabel(effect: string, t: (k: string) => string): string {
  if (effect === "nooverwrite") return t("禁覆盖");
  if (effect === "nomove") return t("禁移动");
  if (effect === "nosidecar") return t("禁侧车");
  if (effect === "readonly") return t("只读");
  return t("未知效果");
}

/**
 * 行标题：库 →「整个库 #7」；目录/专辑 → 键本身；曲目/字段 → 曲目标题。
 *
 * 字段锁的 `target_key` 是 `<曲目id>:<字段>`，标题里只显示字段名——
 * 曲目 id 已经在同一行由 `lockTargetLink` 决定跳转，重复显示只会挤掉字段名。
 */
export function targetLabel(lock: LockLike, t: (k: string) => string): string {
  if (lock.scope === "library") return `${t("整个库")} #${lock.target_key ?? "?"}`;
  if (lock.scope === "dir" || lock.scope === "album") return lock.target_key ?? "?";
  const title = lock.track_title || `${t("曲目")} #${lock.track_id ?? lock.target_key ?? "?"}`;
  if (lock.scope === "field") {
    const field = (lock.target_key ?? "").split(":").slice(1).join(":") || "?";
    return `${title} · ${field}`;
  }
  return title;
}

/** 这一行点进去应该看哪首曲目（库/目录/专辑锁没有曲目可跳，返回 null）。 */
export function targetTrackId(lock: LockLike): number | null {
  if (lock.track_id) return lock.track_id;
  if (lock.scope === "track" && lock.target_key) {
    const n = Number.parseInt(lock.target_key, 10);
    return Number.isFinite(n) ? n : null;
  }
  if (lock.scope === "field" && lock.target_key) {
    const n = Number.parseInt(lock.target_key.split(":")[0] ?? "", 10);
    return Number.isFinite(n) ? n : null;
  }
  return null;
}

/**
 * 加锁时间：后端 `acquired_at` 是 unix **秒**（表默认 `unixepoch()`）。
 *
 * 显示本机墙上时间 `YYYY-MM-DD HH:mm`，不走 `toLocaleString()`——
 * 那个跟着系统语言变，三语界面上会出现三种格式，也让断言无从下手。
 */
export function formatAcquiredAt(sec: number | null | undefined): string {
  if (sec === null || sec === undefined || !Number.isFinite(sec) || sec <= 0) return "—";
  const d = new Date(sec * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

/**
 * 到期：没有 TTL 就是「永久」；有 TTL 显示墙钟时间。
 *
 * ⚠️ **单位还不一样**：同一张 `lock` 表里 `acquired_at` 是**秒**
 * （列默认值 `unixepoch()`），`expires_at` 是**毫秒**
 * （`locks::acquire_with_effect` 写 `now_ms() + ttl_ms`）。
 * 直接把毫秒丢给 `formatAcquiredAt`（它按秒 ×1000）会算出 5 万年后，
 * 用户看到的是 `58897-04-16` —— 这是本函数存在的唯一理由，别把换算删掉。
 */
export function formatExpiresAt(ms: number | null | undefined, t: (k: string) => string): string {
  if (ms === null || ms === undefined) return t("永久");
  if (!Number.isFinite(ms) || ms <= 0) return t("永久");
  const at = formatAcquiredAt(Math.floor(ms / 1000));
  return at === "—" ? t("永久") : at;
}

/**
 * 继承链说明（#492 验收 1 的「继承规则」）：
 * 父级加锁后子级全部继承，子级只能加更严的锁，解锁必须回到加锁的那一层。
 */
export function inheritanceNote(t: (k: string) => string): string {
  return t("库 → 目录 → 专辑 → 曲目 → 字段：父级加锁后子级全部继承，子级只能加更严的锁；解锁要回到加锁的那一层。");
}
