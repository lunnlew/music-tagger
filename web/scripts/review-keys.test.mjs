import test from "node:test";
import assert from "node:assert/strict";
import * as acceptTargets from "../src/features/review/acceptTargets.ts";

// 用命名空间导入再解构，而不是 `import { planReviewKey } from ...`：
// 模块层面的命名导入在「还没有这个 export」的父提交上会变成链接期 SyntaxError，
// 那样父提交红只能证明「模块/导出缺失」；解构后失败发生在调用时，证明的是行为缺失。
const { planReviewKey, isTypingTarget, runReviewPlan } = acceptTargets;

/**
 * #216 缺口 1：复核页键盘流（J/K/A/R/S）。
 *
 * 这里断言的是**行为**：按什么键、在什么状态下，页面该做哪件事（移动选中 / 接受 / 跳过），
 * 以及哪些键必须不归复核页管。不断言源码文本或 AST 形状（docs/automation/testing.md §1）。
 */

const key = (k, extra = {}) => ({ key: k, ...extra });

/** 默认状态：三条待复核、无选中、可写、不忙、选中项还没有结论 */
const state = (over = {}) => ({
  ids: [11, 22, 33],
  selectedId: null,
  busy: false,
  readOnly: false,
  resolvedSelected: false,
  canAcceptSelected: true,
  ...over,
});

test("J/K 按视图顺序移动并打开抽屉", () => {
  assert.deepEqual(
    planReviewKey(key("j"), state()),
    { kind: "move", selectId: 11 },
    "未选中时 J 从第一条开始",
  );
  assert.deepEqual(
    planReviewKey(key("j"), state({ selectedId: 11 })),
    { kind: "move", selectId: 22 },
  );
  assert.deepEqual(
    planReviewKey(key("k"), state({ selectedId: 22 })),
    { kind: "move", selectId: 11 },
  );
  // 未选中时 K 也从第一条开始：两个方向都必须能起手，不需要先用鼠标点一行
  assert.deepEqual(planReviewKey(key("k"), state()), { kind: "move", selectId: 11 });
});

test("J/K 在首尾停住，不绕回另一端", () => {
  assert.deepEqual(
    planReviewKey(key("j"), state({ selectedId: 33 })),
    { kind: "move", selectId: 33 },
    "最后一条再按 J 必须停在原地——绕回队首会让长按 J 把整队刷一遍",
  );
  assert.deepEqual(
    planReviewKey(key("k"), state({ selectedId: 11 })),
    { kind: "move", selectId: 11 },
  );
});

test("大写与小写同义（不按 Shift 也生效）", () => {
  assert.deepEqual(planReviewKey(key("J"), state()), { kind: "move", selectId: 11 });
  assert.deepEqual(
    planReviewKey(key("A"), state({ selectedId: 22 })),
    { kind: "act", action: "accept", trackId: 22, nextId: 33 },
  );
});

test("A 接受当前条，并把抽屉移到下一条；最后一条之后收起", () => {
  assert.deepEqual(planReviewKey(key("a"), state({ selectedId: 11 })), {
    kind: "act",
    action: "accept",
    trackId: 11,
    nextId: 22,
  });
  assert.deepEqual(planReviewKey(key("a"), state({ selectedId: 33 })), {
    kind: "act",
    action: "accept",
    trackId: 33,
    nextId: null,
  });
});

test("S 跳过、R 拒绝都落在 dismiss 上，只是动作名不同", () => {
  assert.deepEqual(planReviewKey(key("s"), state({ selectedId: 22 })), {
    kind: "act",
    action: "skip",
    trackId: 22,
    nextId: 33,
  });
  assert.deepEqual(planReviewKey(key("r"), state({ selectedId: 22 })), {
    kind: "act",
    action: "reject",
    trackId: 22,
    nextId: 33,
  });
});

// #574 / ADR-0003：只读挂载**不再**拦写键。
// 接受建议与跳过都只写数据库（ADR-0001），只读闸门只拦「改音频文件」的写入；
// 再拦一次就是「后端放行、界面禁用」的同一语义两档。
test("只读挂载下写键照常接（接受 / 跳过只写库）", () => {
  const ro = state({ selectedId: 11, readOnly: true });
  assert.deepEqual(
    planReviewKey(key("a"), ro),
    { kind: "act", action: "accept", trackId: 11, nextId: 22 },
    "只读挂载下 A 仍然接：接受建议只写库，不碰音频文件",
  );
  assert.deepEqual(
    planReviewKey(key("s"), ro),
    { kind: "act", action: "skip", trackId: 11, nextId: 22 },
    "只读挂载下 S 仍然接：跳过只翻建议行状态",
  );
  assert.deepEqual(planReviewKey(key("j"), ro), { kind: "move", selectId: 22 }, "只读仍可翻看");
});

test("忙碌时写键全不接，避免连按重复提交", () => {
  const busy = state({ selectedId: 11, busy: true });
  for (const k of ["a", "r", "s"]) {
    assert.equal(planReviewKey(key(k), busy), null);
  }
  assert.deepEqual(planReviewKey(key("j"), busy), { kind: "move", selectId: 22 });
});

test("当前条没有可接受字段（无实质改动）时 A 不接，R/S 仍可", () => {
  const noAccept = state({ selectedId: 11, canAcceptSelected: false });
  assert.equal(planReviewKey(key("a"), noAccept), null, "没有可接受字段时 A 不能凭空写标签");
  assert.deepEqual(planReviewKey(key("s"), noAccept), {
    kind: "act",
    action: "skip",
    trackId: 11,
    nextId: 22,
  });
});

test("已有结论的项（已接受 / 已写盘 / 已忽略）S/R 也不接，J/K 仍可翻看", () => {
  // #549 R4：dismiss 会把「已接受」改写成「已忽略」，恢复回队列后就是一条过期 diff。
  const resolved = state({ selectedId: 11, resolvedSelected: true, canAcceptSelected: false });
  for (const k of ["a", "r", "s"]) {
    assert.equal(
      planReviewKey(key(k), resolved),
      null,
      `已有结论的项按 ${k} 不能改写结论——出口是行内「恢复 / 去回退」`,
    );
  }
  assert.deepEqual(planReviewKey(key("j"), resolved), { kind: "move", selectId: 22 });
});

test("没有选中项时写键不接（不许对「看不见的那条」动手）", () => {
  for (const k of ["a", "r", "s"]) {
    assert.equal(planReviewKey(key(k), state()), null);
  }
});

test("空队列时所有键都不接", () => {
  const empty = state({ ids: [] });
  for (const k of ["j", "k", "a", "r", "s"]) {
    assert.equal(planReviewKey(key(k), empty), null);
  }
});

test("带修饰键的组合不接管，留给浏览器与全局快捷键", () => {
  for (const mod of ["ctrlKey", "metaKey", "altKey"]) {
    assert.equal(planReviewKey(key("a", { [mod]: true }), state({ selectedId: 11 })), null);
    assert.equal(planReviewKey(key("j", { [mod]: true }), state()), null);
  }
});

test("长按重复事件：移动可以连发，写操作不连发", () => {
  assert.deepEqual(planReviewKey(key("j", { repeat: true }), state()), {
    kind: "move",
    selectId: 11,
  });
  assert.equal(
    planReviewKey(key("a", { repeat: true }), state({ selectedId: 11 })),
    null,
    "长按 A 一次只接受一条——连发会把整页建议批量写掉",
  );
});

test("焦点在文本框/下拉/可编辑区时让位，在勾选框上照常接管", () => {
  const inText = state({ selectedId: 11 });
  assert.equal(
    planReviewKey(key("a", { target: { tagName: "INPUT", type: "text" } }), inText),
    null,
    "搜索框里打 a 不能变成接受",
  );
  assert.equal(planReviewKey(key("j", { target: { tagName: "TEXTAREA" } }), state()), null);
  assert.equal(planReviewKey(key("j", { target: { tagName: "SELECT" } }), state()), null);
  assert.equal(
    planReviewKey(key("j", { target: { tagName: "DIV", isContentEditable: true } }), state()),
    null,
  );
  // 勾选框不是文本输入：用户点完复选框后仍要能继续用键盘过队列
  assert.deepEqual(
    planReviewKey(key("j", { target: { tagName: "INPUT", type: "checkbox" } }), state()),
    { kind: "move", selectId: 11 },
  );
  assert.deepEqual(
    planReviewKey(key("a", { target: { tagName: "INPUT", type: "checkbox" } }), inText),
    { kind: "act", action: "accept", trackId: 11, nextId: 22 },
  );
});

test("isTypingTarget：input 未写 type 时按 text 处理（DOM 默认值）", () => {
  assert.equal(isTypingTarget({ tagName: "INPUT" }), true);
  assert.equal(isTypingTarget({ tagName: "INPUT", type: "search" }), true);
  assert.equal(isTypingTarget({ tagName: "INPUT", type: "checkbox" }), false);
  assert.equal(isTypingTarget({ tagName: "INPUT", type: "radio" }), false);
  assert.equal(isTypingTarget({ tagName: "BUTTON" }), false);
  assert.equal(isTypingTarget(null), false);
});

test("不认识的键一律不接管（含 Enter/Escape/方向键）", () => {
  for (const k of ["Enter", "Escape", "ArrowDown", "ArrowUp", "x", " "]) {
    assert.equal(planReviewKey(key(k), state({ selectedId: 11 })), null, `不应接管 ${k}`);
  }
});

/* ---------- 页面执行层（runReviewPlan）：键位 → 页面函数的接线 ---------- */

/**
 * 这一组直接断言「按 A 调的是接受、按 S/R 调的是跳过、动作后选中下一条」。
 * 页面只把 accept / dismiss 两个函数交进来，键位到函数的对应表在 runReviewPlan 里，
 * 所以「A 接到 skip 上」这类接线错误会在这里红，而不是只能靠渲染整页发现。
 */

/** 记录调用顺序的假效果函数 */
const recorder = () => {
  const calls = [];
  const actions = {
    move: (selectId) => calls.push(["move", selectId]),
    accept: (trackId) => calls.push(["accept", trackId]),
    dismiss: (trackId, how) => calls.push(["dismiss", trackId, how]),
    select: (nextId) => calls.push(["select", nextId]),
  };
  return { calls, actions };
};

const run = (k, over = {}) => {
  const { calls, actions } = recorder();
  const handled = runReviewPlan(planReviewKey(key(k), state(over)), actions);
  return { handled, calls };
};

test("runReviewPlan：A 键走接受，不碰跳过", () => {
  assert.deepEqual(run("a", { selectedId: 11 }), {
    handled: true,
    calls: [
      ["accept", 11],
      ["select", 22],
    ],
  });
});

test("runReviewPlan：S 与 R 都是跳过（R 带 reject 语义给提示文案）", () => {
  assert.deepEqual(run("s", { selectedId: 11 }).calls, [
    ["dismiss", 11, "skip"],
    ["select", 22],
  ]);
  assert.deepEqual(run("r", { selectedId: 11 }).calls, [
    ["dismiss", 11, "reject"],
    ["select", 22],
  ]);
});

test("runReviewPlan：J/K 只移动，不产生写操作", () => {
  assert.deepEqual(run("j", { selectedId: 11 }).calls, [["move", 22]]);
  assert.deepEqual(run("k", { selectedId: 22 }).calls, [["move", 11]]);
});

test("runReviewPlan：最后一条动作后收起抽屉（select null）", () => {
  assert.deepEqual(run("a", { selectedId: 33 }).calls, [
    ["accept", 33],
    ["select", null],
  ]);
});

test("runReviewPlan：不接管的键不产生任何副作用", () => {
  assert.deepEqual(run("x", { selectedId: 11 }), { handled: false, calls: [] });
  // 忙碌下按 A：判定层给 null，执行层什么都不做
  assert.deepEqual(run("a", { selectedId: 11, busy: true }), { handled: false, calls: [] });
  assert.deepEqual(run("a", { selectedId: 11, canAcceptSelected: false }), {
    handled: false,
    calls: [],
  });
  // 只读挂载下 A 照常执行（接受建议只写库，ADR-0003）
  assert.deepEqual(run("a", { selectedId: 11, readOnly: true }).calls, [
    ["accept", 11],
    ["select", 22],
  ]);
});
