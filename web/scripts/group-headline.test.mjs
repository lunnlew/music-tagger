import test from "node:test";
import assert from "node:assert/strict";
import { groupHeadline } from "../src/features/review/groupHeadline.ts";

/**
 * 复核页专辑组头的「M 条建议 / 最高风险」（#864 / 父单 #1 故事 27、spec §9）。
 *
 * 只测外部行为：给一组待复核条目，得到组头要显示的两个数。
 */

/** 最小可用条目：`proposals` 条数决定「建议条数」，`risk` 缺省表示旧 payload。 */
const item = (proposals, risk) => ({
  track_id: 1,
  score: 60,
  current: { title: "t", artist: "a", album: "al" },
  proposals,
  ...(risk === undefined ? {} : { risk }),
});

test("建议条数 = 组内每条 proposals 数之和", () => {
  const h = groupHeadline([
    item([{ field: "title", to: "x" }, { field: "album", to: "y" }], 0.2),
    item([{ field: "artist", to: "z" }], 0.2),
  ]);
  assert.equal(h.fields, 3);
});

test("最高风险取组内最大值，不是平均值", () => {
  // 平均值 0.3 会低估「有一条 0.9 很危险」，组头必须报 0.9
  const h = groupHeadline([item([], 0.2), item([], 0.9), item([], 0.1)]);
  assert.equal(h.topRisk, 0.9);
});

test("部分条目缺 risk 时按有值的取最大", () => {
  const h = groupHeadline([item([], undefined), item([], 0.35), item([], undefined)]);
  assert.equal(h.topRisk, 0.35);
});

test("全组都没有 risk ⇒ topRisk 为 null（不能当 0）", () => {
  const h = groupHeadline([item([], undefined), item([], undefined)]);
  assert.equal(h.topRisk, null);
});

test("null / 非有限 risk 不参与取最大，也不会把有值的挤掉", () => {
  const h = groupHeadline([item([], null), item([], Number.NaN), item([], Number.POSITIVE_INFINITY), item([], 0.4)]);
  assert.equal(h.topRisk, 0.4);
});

test("risk 为 0 是合法数值（最不危险），必须保留而不是当成缺值", () => {
  const h = groupHeadline([item([], 0)]);
  assert.equal(h.topRisk, 0);
});

test("缺 proposals 的旧条目按 0 条计，不抛", () => {
  const h = groupHeadline([{ track_id: 1, score: null, current: { title: "", artist: "", album: "" } }, item([], 0.1)]);
  assert.equal(h.fields, 0);
  assert.equal(h.topRisk, 0.1);
});
