import type { ScrapeProposalItem } from "../../api/client";

/**
 * 复核页的纯决策函数：**哪些条目可以接受**（行内 / 批量 / 整专辑）与
 * **一次按键该做哪件事**（#216 缺口 1 的键盘流）。
 *
 * 两者放在一起是因为它们回答同一个问题——「这条建议现在能不能被接受 / 跳过」，
 * 页面只负责执行，不自己再散一份条件判断。
 */

/**
 * 手动「接受建议」的可接受项：由调用方判定是否有实质字段变更，且本次会话尚未处理。
 * 置信度为空的文本兜底建议同样可手动接受——`acceptOne` 不按置信度拦截，
 * 批量接受与「接受整张专辑」必须口径一致，不能让整组按钮静默少处理。
 */
export function selectAcceptable(
  items: readonly ScrapeProposalItem[],
  handled: ReadonlySet<number>,
  hasRealChanges: (p: ScrapeProposalItem) => boolean,
): ScrapeProposalItem[] {
  return items.filter((p) => hasRealChanges(p) && !handled.has(p.track_id));
}

/**
 * 行内单条「接受」按钮是否可用。本函数自己按 flags.readOnly 门闩：只读时写接口
 * （tracksApi.patch）会被后端 403 拒绝，行内按钮必须与抽屉 / 批量入口一样禁用。
 * 可写时只看忙碌 / 本会话已处理 / 有无实质字段改动，**不看置信度**——传入
 * score===null 的文本兜底建议同样返回可用，与抽屉按钮、批量入口口径一致。
 */
export function canAcceptInline(
  p: ScrapeProposalItem,
  flags: {
    readOnly: boolean;
    busy: boolean;
    resolved: boolean;
    hasRealChanges: (p: ScrapeProposalItem) => boolean;
  },
): boolean {
  return !flags.readOnly && !flags.busy && !flags.resolved && flags.hasRealChanges(p);
}

/**
 *「只接受高置信度（≥90%）」的入口：先走统一可接受集合（排除已处理 /
 * 无实质改动项），再按置信度筛，避免对已 handled 的项重复调用 acceptOne。
 * pct 由调用方注入，便于纯函数测试。
 */
export function selectHighConfidence(
  items: readonly ScrapeProposalItem[],
  handled: ReadonlySet<number>,
  hasRealChanges: (p: ScrapeProposalItem) => boolean,
  pct: (s: number | null | undefined) => number | null,
): ScrapeProposalItem[] {
  return selectAcceptable(items, handled, hasRealChanges).filter((p) => {
    const score = pct(p.score);
    return score !== null && score >= 90;
  });
}

/* ---------- 多源冲突（#99）：同字段不同值才算冲突，同值是「一致证据」 ---------- */

/**
 * 值比较口径：去首尾空白 + 大小写不敏感。
 *
 * 多源融合会用同一套归一化把「大小写 / 空白」差异合并成一组（`mt_core::score::normalize`
 * 还管简繁，但前端拿不到那套词表）；这里只做保守比较——**只有确实不同的值才算冲突**，
 * 宁可漏标一个纯大小写差异（本来也不影响用户判断），也不要把「两个源都说 Abbey Road」
 * 标成冲突。
 */
const normValue = (v: string | null | undefined): string => (v ?? "").trim().toLowerCase();

/**
 * 同字段的其它来源候选（抽屉里要看「另一个源说是什么」）。
 *
 * 后端 `merge_by_field` / `collect_multi_source_evidence` 把落选值放在
 * `alternatives` 里；**同值的 alternatives 是一致证据**（两个源同意），不列出来，
 * 否则每个字段下面都会重复一遍同样的值。
 */
export interface FieldAlternative {
  source: string;
  value: string;
}

/** 某字段的备选值：与顶层建议值确实不同的那些来源。 */
export function conflictingAlternatives(
  p: Pick<ScrapeProposalItem, "proposals">,
  field: string,
): FieldAlternative[] {
  const top = p.proposals.find((x) => x.field === field);
  if (!top) return [];
  const chosen = normValue(top.to);
  const out: FieldAlternative[] = [];
  for (const alt of top.alternatives ?? []) {
    const value = (alt.to ?? "").trim();
    // 空备选没有信息量；与顶层同值是「同意」，不是冲突。
    if (value === "" || normValue(value) === chosen) continue;
    out.push({ source: alt.source || "?", value });
  }
  return out;
}

/**
 * 这条建议里**有分歧**的字段。
 *
 * 两种形态都要认：
 * 1. 合并后的提案：顶层一个值 + `alternatives` 里其它来源的**不同**值；
 * 2. 历史 payload：同一字段在 `proposals` 里出现多次、来源不同。
 *
 * 早期实现只看形态 2，而 `merge_by_field` 会把同字段合并成一条，
 * 于是多源冲突永远不会被标出来、复核页的「冲突」筛选恒为空。
 */
export function conflictFields(p: Pick<ScrapeProposalItem, "proposals">): string[] {
  const fields = new Set<string>();
  const sourcesByField = new Map<string, Set<string>>();
  for (const x of p.proposals) {
    const sources = sourcesByField.get(x.field) ?? new Set<string>();
    const source = x.origin ?? x.source ?? "";
    if (source !== "") sources.add(source);
    sourcesByField.set(x.field, sources);
    if (conflictingAlternatives({ proposals: [x] }, x.field).length > 0) {
      fields.add(x.field);
    }
  }
  for (const [field, sources] of sourcesByField) {
    if (sources.size > 1) fields.add(field);
  }
  return [...fields];
}

/* ---------- 键盘流（#216 缺口 1）：J/K 上下移动、A 接受、R 拒绝、S 跳过 ---------- */

/**
 * 键盘流**只算出计划，不产生副作用**：页面拿到 plan 再决定 setSelId / accept / skip。
 * 键位映射、修饰键让位、输入框让位、只读与忙碌门闩、首尾边界都在这里判定，
 * 因此可以按行为断言（`web/scripts/review-keys.test.mjs`），不必渲染 React。
 *
 * 键位语义（#216 只写了「J/K/A/R/S」四个字母，设计稿没有更细的规定）：
 * - J / K：下一条 / 上一条，并打开抽屉（选中态就是抽屉里那一条）；首尾停住，不绕回。
 * - A：接受当前条，复用行内「接受」/ 抽屉「接受」同一条写入门控。
 * - R：拒绝当前条（dismiss）。
 * - S：跳过当前条（dismiss）。
 *
 * 复核建议只有「接受 / 跳过」两种终态，所以 R 与 S 都落在 dismiss 上，
 * 区别只在用户可见提示；后端将来加第三态时，改动点只在这里。
 */

/** 键位 → 动作。大小写同义（按不按 Shift 都生效）。 */
export type ReviewKeyAction = "next" | "prev" | "accept" | "reject" | "skip";

const ACTION_BY_KEY: Readonly<Record<string, ReviewKeyAction>> = {
  j: "next",
  k: "prev",
  a: "accept",
  r: "reject",
  s: "skip",
};

/** `KeyboardEvent` 里本模块关心的字段（测试直接传普通对象）。 */
export interface KeyLike {
  key: string;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  /** 长按产生的重复事件：移动可以连发，写操作不行 */
  repeat?: boolean;
  /**
   * 事件目标。接 `EventTarget` 是因为 `KeyboardEvent.target` 就是这个类型；
   * 判定只读它的结构子集（tagName / type / isContentEditable），见 `isTypingTarget`。
   */
  target?: EventTarget | EventTargetLike | null;
}

/** `KeyboardEvent.target` 的结构子集。 */
export interface EventTargetLike {
  tagName?: string;
  /** contenteditable 元素的 `isContentEditable` */
  isContentEditable?: boolean;
  /** `input` 的 type；缺省按 text 处理（DOM 里 input.type 默认就是 "text"） */
  type?: string;
}

/** 会吞掉按键的文本输入类型；checkbox/radio/button 不在此列（勾选后仍要能用键盘过队列）。 */
const TEXT_INPUT_TYPES: ReadonlySet<string> = new Set([
  "text",
  "search",
  "email",
  "password",
  "url",
  "tel",
  "number",
  "date",
  "datetime-local",
  "month",
  "week",
  "time",
]);

/**
 * 焦点是否在会吃字符的元素里。是的话键位一律不接管，
 * 否则在搜索框里打 `j/a/r/s` 会变成「跳到下一条 / 接受」。
 */
export function isTypingTarget(target: EventTarget | EventTargetLike | null | undefined): boolean {
  if (target === null || target === undefined) return false;
  // 真实事件里 target 是 Element（DOM 元素带 tagName/type/isContentEditable），
  // 这里只读这几个属性；测试传普通对象即可，两者的共同形状就是 EventTargetLike。
  const el = target as EventTargetLike;
  if (el.isContentEditable === true) return true;
  const tag = (el.tagName ?? "").toUpperCase();
  if (tag === "TEXTAREA" || tag === "SELECT") return true;
  if (tag !== "INPUT") return false;
  const type = (el.type ?? "text").toLowerCase();
  return TEXT_INPUT_TYPES.has(type);
}

export interface ReviewKeyState {
  /** 当前视图里的条目顺序（J/K 按这个顺序走） */
  ids: readonly number[];
  /** 当前选中项；null 表示抽屉还没打开 */
  selectedId: number | null;
  /** 有写操作在跑：A/R/S 一律不接（连按会撞写入门控） */
  busy: boolean;
  /** 只读挂载：任何写操作都不接，与行内按钮的禁用口径一致 */
  readOnly: boolean;
  /** 当前选中项是否可接受（无实质改动 / 本会话已处理时为 false） */
  canAcceptSelected: boolean;
}

/** 页面要执行的计划：移动选中项，或对某一条做动作（并给出动作后该选中哪一条）。 */
export type ReviewKeyPlan =
  | { kind: "move"; selectId: number }
  | {
      kind: "act";
      action: "accept" | "reject" | "skip";
      trackId: number;
      /** 动作后选中的下一条；已经是最后一条时为 null（收起抽屉） */
      nextId: number | null;
    };

const clamp = (n: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, n));

/**
 * 把一次按键翻译成页面要执行的计划；`null` 表示「这个键不归复核页管」，
 * 调用方不要 `preventDefault`，也不要改任何状态。
 */
export function planReviewKey(e: KeyLike, state: ReviewKeyState): ReviewKeyPlan | null {
  const action = ACTION_BY_KEY[e.key.toLowerCase()];
  if (action === undefined) return null;
  if (e.ctrlKey === true || e.metaKey === true || e.altKey === true) return null;
  if (isTypingTarget(e.target)) return null;
  if (state.ids.length === 0) return null;
  // 长按 J/K 连续移动是期望行为；长按 A/R/S 会把整页建议一批批处理掉，不接。
  if (e.repeat === true && action !== "next" && action !== "prev") return null;

  const current = state.selectedId === null ? -1 : state.ids.indexOf(state.selectedId);

  if (action === "next" || action === "prev") {
    // 没有选中项时，J 与 K 都从第一条开始；有选中项时首尾停住，不绕回
    // （避免 J 一下从队尾跳回队首，长按会把整队刷一遍）
    const step = action === "next" ? 1 : -1;
    const base = current < 0 ? (action === "next" ? -1 : 1) : current;
    const index = clamp(base + step, 0, state.ids.length - 1);
    return { kind: "move", selectId: state.ids[index] };
  }

  // 写操作：只读 / 忙碌 / 没有选中项 / 当前项不可接受，都不动
  if (state.readOnly || state.busy) return null;
  if (current < 0) return null;
  if (action === "accept" && !state.canAcceptSelected) return null;

  const trackId = state.ids[current];
  const next = current + 1 < state.ids.length ? state.ids[current + 1] : null;
  return { kind: "act", action, trackId, nextId: next };
}

/**
 * 页面执行计划时提供的三个效果函数。
 *
 * 页面只交出「能做这件事」的函数，**不交出键位判断**：键位 → 动作的对应表
 * 在 `runReviewPlan` 里，因此「按 A 却调了跳过」这类接线错误会落在被测模块上，
 * 而不是散在页面里没有覆盖的那几行。
 */
export interface ReviewPlanActions {
  /** 展开某一条（打开抽屉） */
  move: (selectId: number) => void;
  /** 接受某一条：必须是行内 / 抽屉「接受」用的同一个函数（同一道写入门控） */
  accept: (trackId: number) => void;
  /** 拒绝 / 跳过某一条：两者都是 dismiss，只有用户可见提示不同 */
  dismiss: (trackId: number, how: "reject" | "skip") => void;
  /** 动作之后选中哪一条；null = 收起抽屉（已是最后一条） */
  select: (nextId: number | null) => void;
}

/**
 * 把 `planReviewKey` 算出的计划落到页面上，返回这次按键是否被接管
 * （`false` = 不归复核页管，调用方不要 `preventDefault`）。
 *
 * 这一层存在的唯一理由：让「A 对应 accept、S/R 对应 dismiss、动作后选下一条」
 * 这句接线可断言，而不是只能靠渲染整页来发现。
 */
export function runReviewPlan(
  plan: ReviewKeyPlan | null,
  actions: ReviewPlanActions,
): boolean {
  if (plan === null) return false;
  if (plan.kind === "move") {
    actions.move(plan.selectId);
    return true;
  }
  if (plan.action === "accept") actions.accept(plan.trackId);
  else actions.dismiss(plan.trackId, plan.action);
  actions.select(plan.nextId);
  return true;
}
