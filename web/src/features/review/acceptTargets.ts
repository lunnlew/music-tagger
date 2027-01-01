import type { ScrapeProposalItem } from "../../api/client";

/**
 * 复核页的纯决策函数：**哪些条目可以接受**（行内 / 批量 / 整专辑）与
 * **一次按键该做哪件事**（#216 缺口 1 的键盘流）。
 *
 * 两者放在一起是因为它们回答同一个问题——「这条建议现在能不能被接受 / 跳过」，
 * 页面只负责执行，不自己再散一份条件判断。
 */

/**
 * 「接受建议」的可接受项：由调用方判定是否有实质字段变更，且本次会话尚未处理。
 * 置信度为空的文本兜底建议同样出现在可接受项里——交互式接受与全部接受走**同一道**
 * 写入门控，置信度不足 / 未带置信度由后端拦下，结果留在复核队列并给出原因
 * （迭代 11 / P1-2）。前端不再另写一份置信度门槛，避免界面禁用而后端放行
 * 或界面放行而后端直接写掉的两档口径。
 */
export function selectAcceptable(
  items: readonly ScrapeProposalItem[],
  handled: ReadonlySet<number>,
  hasRealChanges: (p: ScrapeProposalItem) => boolean,
): ScrapeProposalItem[] {
  return items.filter((p) => hasRealChanges(p) && !handled.has(p.track_id));
}

/** 写入侧产出的门控码（与后端 `patches::is_gate_code` 同一口径）：被它拦下的字段要留在复核队列。 */
export function isGateReason(reason: string): boolean {
  return reason.startsWith("policy:") || reason === "low_confidence" || reason === "no_confidence";
}

/**
 * 写入结果是否算「已接受」（可以继续 `mark-accepted`）。
 *
 * - `outcome === "skipped"`：所有字段都被拦下（锁 / 分级 / 置信度 …）——
 *   **不能**继续 `mark-accepted`，否则建议会从队列消失，而一个字节都没写。
 * - `outcome === "written"` 但 `skipped` 里带着门控码：部分写入时，被分级 /
 *   置信度拦下的字段还在库里待确认（后端已把已生效字段从 payload 剔除），
 *   同样不能标 accepted，否则剩下的字段会被一起抹掉。
 * - 纯字段锁跳过的部分写入（`locked:*`）与「全部接受」同一口径，仍按已接受处理
 *   （字段锁是「不要改这个字段」，不产生复核提案）。
 * - `null` 表示这次没有发写入请求（没有实质字段改动），按成功处理。
 */
export function acceptSucceeded(
  result:
    | {
        outcome?: string | null;
        skipped?: readonly { field: string; reason: string }[];
      }
    | null
    | undefined,
): boolean {
  if (result == null) return true;
  if (result.outcome === "skipped") return false;
  return !(result.skipped ?? []).some((s) => isGateReason(s.reason));
}

/**
 * 行内单条「接受」按钮是否可用。**不再按 flags.readOnly 门闩**（ADR-0003）：
 * 只读挂载只拦「改音频文件」的写入，而接受建议只写数据库（ADR-0001），
 * 所以只读挂载下「接受」照样可用——放开的是按钮，后端那条路同步放行（#574）。
 * 可写时只看忙碌 / 本会话已处理 / 有无实质字段改动，**不在前端按置信度禁用**——传入
 * score===null 的文本兜底建议同样返回可用，点了之后由后端统一写入门控判定并回报原因，
 * 与抽屉按钮、批量入口口径一致。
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
  return !flags.busy && !flags.resolved && flags.hasRealChanges(p);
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

/**
 * 曲目详情页「只接受高置信度字段」的**字段级**选择器（#854 / 父单 #1 故事 18）。
 *
 * 复核页的 `selectHighConfidence` 只能按**整条建议**筛（它接受的是整首），
 * 而曲目详情页接受的是**逐字段**改动，所以必须看 `field_confidence`：
 * 一条 `score=0.92` 的建议里，专辑字段可能只有 0.42，拿整条分放行就是
 * 「按钮说只接受高置信度字段，实际把低置信字段也写了」。
 *
 * 口径（与复核页一致）：阈值 0.9，未知维（`null`）不算高置信度。
 * 旧 payload / 手动查询结果没有 `field_confidence` 时退回原行为——整条
 * `score ≥ 阈值` 才可接受，避免老数据在界面上突然一个字段都点不了。
 */
export const HIGH_CONFIDENCE_FIELD_MIN = 0.9;

/** 提案字段名 → `field_confidence` 的维度键：引擎把曲序叫 `track`，提案叫 `track_no`。 */
const FIELD_CONFIDENCE_KEY: Record<string, string> = { track_no: "track" };

export function selectHighConfidenceFields<T extends { field: string }>(
  proposals: readonly T[],
  fieldConfidence: Record<string, number | null> | null | undefined,
  overallScore: number | null | undefined,
  min: number = HIGH_CONFIDENCE_FIELD_MIN,
): T[] {
  if (fieldConfidence == null) {
    return typeof overallScore === "number" && overallScore >= min ? [...proposals] : [];
  }
  return proposals.filter((p) => {
    const key = FIELD_CONFIDENCE_KEY[p.field] ?? p.field;
    const confidence = fieldConfidence[key];
    return typeof confidence === "number" && confidence >= min;
  });
}

/* ---------- 已处理（#493 验收 2）：刷新后可见，且能被恢复回队列 ---------- */

/**
 *「已处理」页签的数据来自 `/api/scrape/resolved`（后端真实记录），
 * 用户还要能把**误点忽略**的建议放回复核队列。判定放在这里，页面只负责执行，
 * 避免「按钮能点但点了没用」。
 *
 * 恢复的边界由后端定（`POST /api/scrape/restore`）：
 * - `dismissed`（忽略）只改过建议行，标签没动过 → 可逆，给「恢复」；
 * - `accepted` / `applied` 的标签已经写进库（`applied` 还写了文件），把建议翻回
 *   待确认只会显示一条过期的 diff（原值已等于新值），真正的回退要走单曲页的
 *   版本回退 —— 所以不给按钮，给出口。
 */
export function canRestore(resolution: string): boolean {
  return resolution === "dismissed";
}

/** 已处理项的状态文案（返回 i18n key；界面不露 accepted / applied 这类后端标识）。 */
export function resolutionLabel(resolution: string): string {
  switch (resolution) {
    case "dismissed":
      return "已忽略";
    case "applied":
      return "已写入文件";
    case "accepted":
      return "已接受（未写盘）";
    default:
      // 后端将来加了别的处置状态：不要假装它是「已接受」
      return "已处理";
  }
}

/** 后端拒绝恢复（409）时给用户看的话：说清为什么，并指出可用的出口。 */
export function restoreRejectKey(payload: unknown): string {
  const reason =
    typeof payload === "object" && payload !== null && "reason" in payload
      ? String((payload as { reason?: unknown }).reason ?? "")
      : "";
  if (reason === "already_resolved") {
    return "这条建议已经写入标签，不能再放回复核队列；要改回去请到单曲页用版本回退";
  }
  return "恢复失败：后端拒绝了这次操作";
}

/**
 * 恢复成功后把这一行从「已处理」列表里去掉（后端已翻回 pending，列表必须跟着变）。
 * 没恢复或失败时原样返回 —— 不能让界面比后端乐观。
 */
export function applyRestored<T extends { track_id: number }>(
  items: readonly T[],
  trackId: number,
  restored: boolean,
): T[] {
  if (!restored) return [...items];
  return items.filter((it) => it.track_id !== trackId);
}

/* ---------- 多源冲突（#99）：后端按唯一归一化判定，前端只读结果 ---------- */

/**
 * 同字段的其它来源候选（抽屉里要看「另一个源说是什么」）。
 *
 * 后端 `annotate_conflicts` 用 `mt_core::score::normalize`（简繁 / 全角 / 标点 /
 * 空白 / 大小写统一）算好 `conflict_alternatives`：**归一化后同值的不在这里**，
 * 那是「两个源同意」的证据，不是冲突。前端不再自己比一遍字符串——
 * 两套归一化会得出两个结论（见 `docs/automation/testing.md` 的同源要求）。
 */
export interface FieldAlternative {
  source: string;
  value: string;
}

/** 某字段的备选值：后端判定为「确实不同」的那些来源。 */
export function conflictingAlternatives(
  p: Pick<ScrapeProposalItem, "proposals">,
  field: string,
): FieldAlternative[] {
  const out: FieldAlternative[] = [];
  for (const x of p.proposals) {
    if (x.field !== field) continue;
    for (const alt of x.conflict_alternatives ?? []) {
      const value = alt.value.trim();
      if (value === "") continue;
      if (out.some((a) => a.source === alt.source && a.value === value)) continue;
      out.push({ source: alt.source || "?", value });
    }
  }
  return out;
}

/**
 * 这条建议里**有分歧**、且用户有东西可看的字段。
 *
 * 两个条件：
 * 1. 后端给了非空的 `conflict_alternatives`（归一化后确实不同值）；
 * 2. 该字段至少有一条非 `script_only` 的提案——否则抽屉的「字段对照」不会
 *    渲染这一行（它只遍历实质改动），列表却标「多源冲突」，
 *    用户点开只能看到「没有需要修改的字段」，备选永远看不到。
 *
 * 早期实现只看「同一字段出现多个来源」——`merge_by_field` 会合并同字段，
 * 于是真冲突永远标不出来；反过来两源同值的历史 payload 会误报。
 */
export function conflictFields(p: Pick<ScrapeProposalItem, "proposals">): string[] {
  const fields = new Set<string>();
  for (const x of p.proposals) {
    if (x.script_only) continue;
    if (fields.has(x.field)) continue;
    if (conflictingAlternatives(p, x.field).length > 0) fields.add(x.field);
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
  /** 只读挂载：不再拦写操作（接受 / 跳过都只写库，ADR-0003），仅保留在状态里供界面判断 */
  readOnly: boolean;
  /** 当前选中项是否已经有结论（本会话已处理 / 后端已处理记录里的项） */
  resolvedSelected: boolean;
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

  // 写操作：忙碌 / 没有选中项 / 当前项已有结论，都不动。
  // **不再因只读挂载而拦**：A（接受）与 R/S（跳过）都只写数据库
  // （ADR-0001 / ADR-0003），只读挂载下同样可用（#574）。
  if (state.busy) return null;
  // 已有结论的项（#549 R4）：A 会被 canAcceptSelected 挡住，但 S/R 是 dismiss，
  // 会把「已接受 / 已写盘」改写成「已忽略」——队列里于是多出一条原值已等于新值的过期 diff。
  // 这类项的出口是行内「恢复 / 去回退」，不是再按一次跳过。
  if (state.resolvedSelected) return null;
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

/* ---------- 「为什么」的来源/冲突口径（#655） ---------- */

/**
 * 「为什么」里来源那一行的数字（#655）。
 *
 * **不能只数顶层 `proposals[].source`。** 融合规则把**选中源**的值放进顶层提案，
 * 其它来源的候选留在两个出口里：`alternatives`（同值 = 一致证据）与
 * `conflict_alternatives`（归一化后异值的那一半）。只数顶层时，一个真实的
 * 两源条目会被判成「单来源」，界面于是说出「没有独立来源信号：高分只说明文字相似」——
 * 而数据里明明有第二个来源。那是替用户下了一个错结论，比不给信号更糟。
 *
 * 放在本文件而不是新模块：这里已有 `conflictingAlternatives` / `conflictFields`，
 * 口径必须同源；且本文件只有 type-only import，`node --test` 能直接加载（见
 * `web/scripts/signal-summary.test.mjs`）。
 */
export type SignalSummary = { sourceCount: number; conflictCount: number };

export function signalSummary(item: Pick<ScrapeProposalItem, "proposals">): SignalSummary {
  const sources = new Set<string>();
  for (const p of item.proposals) {
    // `script_only` 与抽屉里的「实质改动」一致地排除：简繁用字差异默认不改。
    if (p.script_only) continue;
    if (p.source) sources.add(p.source);
    // 两个出口都要读，缺一个就会把真实的多源情况说成单来源：
    // - `alternatives`：其它来源给出的**同值**候选 = 一致证据（`collect_multi_source_evidence`
    //   原话「同值 = 一致证据，只进 alternatives」；后端用例 `merge_agreement_keeps_consensus_evidence`）；
    // - `conflict_alternatives`：`annotate_conflicts` 归一化后**异值**的那一半（是前者的子集口径）。
    // 只读后者时，「两个源都说是晚风」会被判成单来源，界面于是说出
    // 「没有独立来源信号：高分只说明文字相似」——替用户下了错结论。
    for (const alt of p.alternatives ?? []) {
      if (alt.source) sources.add(alt.source);
    }
    for (const alt of p.conflict_alternatives ?? []) {
      if (alt.source) sources.add(alt.source);
    }
  }
  return { sourceCount: sources.size, conflictCount: conflictFields(item).length };
}