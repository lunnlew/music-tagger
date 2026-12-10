import test from "node:test";
import assert from "node:assert/strict";

/**
 * #1008：没有本地记录时默认选中空库，界面像「数据丢了」。
 *
 * 规则钉在这里：有记录且库还在 → 用它；否则选曲目最多的库；全空时退回第一条。
 */
const { pickInitialLibrary } = await import("../src/state/pickLibrary.ts");

const lib = (id, trackCount, name = `lib${id}`) => ({ id, trackCount, name });

test("没有记录时选曲目最多的库，而不是第一条", () => {
  const picked = pickInitialLibrary([lib(1, 0), lib(2, 434)], null);
  assert.equal(picked.id, 2);
});

test("有记录时优先恢复记录", () => {
  const picked = pickInitialLibrary([lib(1, 0), lib(2, 434)], 1);
  assert.equal(picked.id, 1, "用户主动切到空库，也要尊重");
});

test("记录指向已删除的库时退回曲目最多的", () => {
  const picked = pickInitialLibrary([lib(1, 0), lib(2, 434)], 99);
  assert.equal(picked.id, 2);
});

test("多库同分时保持列表顺序（可预测）", () => {
  const picked = pickInitialLibrary([lib(1, 5), lib(2, 5)], null);
  assert.equal(picked.id, 1);
});

test("全部为空库时退回第一条，不返回 null", () => {
  const picked = pickInitialLibrary([lib(1, 0), lib(2, 0)], null);
  assert.equal(picked.id, 1);
});

test("列表为空时返回 null（由调用方用 EMPTY 兜底）", () => {
  assert.equal(pickInitialLibrary([], null), null);
  assert.equal(pickInitialLibrary([], 3), null);
});
