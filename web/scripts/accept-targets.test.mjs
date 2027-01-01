import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  selectAcceptable,
  canAcceptInline,
  selectHighConfidence,
} from "../src/features/review/acceptTargets.ts";

/** 最小条目：选择器只用到 track_id / score / proposals。 */
const item = (track_id, score, changes = 1) => ({
  track_id,
  score,
  proposals: Array.from({ length: changes }, (_, i) => ({
    field: `f${i}`,
    from: "old",
    to: "new",
    script_only: false,
  })),
});

const hasChanges = (p) => p.proposals.length > 0;

test("group accept includes suggestions without confidence just like accept-all", () => {
  const items = [item(1, null), item(2, 0.95)];
  assert.deepEqual(
    selectAcceptable(items, new Set(), hasChanges).map((p) => p.track_id),
    [1, 2],
    "可接受项不按置信度在前端静默剔除；置信度由后端统一写入门控判定并留在复核队列",
  );
});

test("handled rows and rows without real changes are excluded from both accept paths", () => {
  const items = [item(1, 0.9), item(2, 0.4), item(3, 0.99, 0)];
  assert.deepEqual(
    selectAcceptable(items, new Set([2]), hasChanges).map((p) => p.track_id),
    [1],
    "已处理项与无实质改动项不重复接受",
  );
});

test("selector keeps the incoming global risk order", () => {
  const items = [item(7, 0.8), item(3, 0.99), item(9, 0.5)];
  assert.deepEqual(
    selectAcceptable(items, new Set(), hasChanges).map((p) => p.track_id),
    [7, 3, 9],
  );
});

// R46-F127-1：行内单条「接受」按钮曾额外按 score === null 禁用，
// 与抽屉按钮 / 批量入口口径不一致——文本兜底建议（置信度为空）同样可手动接受。
// 把带 score:null 的真实条目喂给 canAcceptInline：一旦有人重新加回置信度门闩，
// 这条断言就会失败，不再只是间接证明。
test("inline single accept stays enabled for suggestions without confidence", () => {
  const flags = { busy: false, resolved: false, hasRealChanges: hasChanges, readOnly: false };
  assert.equal(
    canAcceptInline(item(1, null), flags),
    true,
    "置信度为空但有实质改动的行内项，单条接受按钮必须可用",
  );
  assert.equal(
    canAcceptInline(item(2, 0.95), flags),
    true,
    "高置信度行内项照常可用",
  );
  assert.equal(
    canAcceptInline(item(3, 0.9, 0), flags),
    false,
    "无实质改动仍不可用",
  );
  assert.equal(
    canAcceptInline(item(4, 0.99), { ...flags, busy: true }),
    false,
    "忙碌时不可用",
  );
  assert.equal(
    canAcceptInline(item(5, 0.99), { ...flags, resolved: true }),
    false,
    "本会话已处理项不可用",
  );
});

// #574 / ADR-0003：行内单条「接受」**不再**按只读挂载禁用。
// 接受建议只写数据库（ADR-0001），只读闸门只拦「改音频文件」的写入
// （ADR-0003），所以只读挂载下行内接受照样可用——否则后端放行、界面禁用，
// 又是同一语义分两档。
test("inline single accept is not gated by read-only mode", () => {
  const flags = { busy: false, resolved: false, hasRealChanges: hasChanges, readOnly: false };
  assert.equal(
    canAcceptInline(item(1, null), { ...flags, readOnly: true }),
    true,
    "只读挂载下文本兜底建议的行内接受必须可用（只写库，不写文件）",
  );
  assert.equal(
    canAcceptInline(item(2, 0.95), { ...flags, readOnly: true }),
    true,
    "只读挂载下高置信度项的行内接受同样可用",
  );
  assert.equal(
    canAcceptInline(item(3, 0.9, 0), { ...flags, readOnly: true }),
    false,
    "无实质改动仍不可用（与只读无关）",
  );
  assert.equal(
    canAcceptInline(item(4, 0.95), { ...flags, readOnly: true, busy: true }),
    false,
    "忙碌时仍不可用",
  );
  assert.equal(
    canAcceptInline(item(5, 0.99), { ...flags, readOnly: true, resolved: true }),
    false,
    "本会话已处理项不可用",
  );
});

// 结构性守卫：ReviewRow 的行内接受按钮 disabled 必须走 canAcceptInline，
// 不得再出现 `|| score === null`（防止直接改回 ReviewPage.tsx 绕过纯函数测试）。
// 通过稳定的 data-accept-inline 标记定位按钮，与 tooltip 文案 / 属性顺序解耦
// （R47-F129-3）：改中文提示词或重排属性不再造成假告警。
test("inline accept button delegates disabled state to canAcceptInline, not a score gate", () => {
  const src = readFileSync(
    new URL("../src/features/review/ReviewPage.tsx", import.meta.url),
    "utf8",
  );
  const markerIdx = src.indexOf("data-accept-inline");
  assert.ok(markerIdx >= 0, "行内单条接受按钮必须带稳定标记 data-accept-inline");
  // 从标记所在的 <button> 开标签到 </button> 取整段，兼容属性任意排序。
  const tagStart = src.lastIndexOf("<button", markerIdx);
  assert.ok(tagStart >= 0, "data-accept-inline 必须标注在某个 <button> 上");
  const closeIdx = src.indexOf("</button>", markerIdx);
  const btn = src.slice(tagStart, closeIdx >= 0 ? closeIdx : markerIdx + 200);
  const disabled = btn.match(/\bdisabled=\{([^}]*)\}/);
  assert.ok(disabled, "行内接受按钮必须带 disabled={...} 表达式");
  assert.match(disabled[1], /canAccept/, "disabled 应由 canAcceptInline 派生的 canAccept 决定");
  assert.doesNotMatch(disabled[1], /score/, "disabled 不得再按置信度拦截");
  // readOnly 仍由调用点传入：口径统一由 canAcceptInline 决定（ADR-0003），
  // 调用点若自己另写一套 `|| readOnly`，就会重新制造「同一语义两档」。
  const callArgs = src.match(/canAcceptInline\(\s*p,\s*\{([\s\S]*?)\}\s*\)/);
  assert.ok(callArgs, "找到 ReviewPage 中 canAcceptInline(p, { ... }) 的调用点");
  assert.match(
    callArgs[1],
    /readOnly/,
    "调用点必须把 readOnly 传进 flags：是否放行由 canAcceptInline 统一决定",
  );
});

// R46-F127-2：acceptHigh 曾自建过滤，未排除已处理项与无实质改动项。
test("high-confidence accept reuses the unified selector and excludes handled/no-change rows", () => {
  const pct = (s) => (s === null || s === undefined ? null : Math.round(s * 100));
  const items = [item(1, 0.99), item(2, 0.95), item(3, 0.96, 0)];
  assert.deepEqual(
    selectHighConfidence(items, new Set([2]), hasChanges, pct).map((p) => p.track_id),
    [1],
    "已处理项与无实质改动项不得进入高置信度批量接受",
  );
});
