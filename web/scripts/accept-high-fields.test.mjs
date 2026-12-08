import test from "node:test";
import assert from "node:assert/strict";

// #854 / 父单 #1 故事 18：曲目详情页「只接受高置信度字段」必须按**逐字段**
// 置信度筛，而不是拿整条建议的 score 一把梭。名字空间导入是刻意的：
// base 上没有这个导出时，调用会得到「不是函数」的行为失败（强证据），
// 而不是整文件模块缺失（弱证据）。
import * as targets from "../src/features/review/acceptTargets.ts";

const proposals = [
  { field: "title", from: "舊", to: "新" },
  { field: "artist", from: "舊", to: "新" },
  { field: "album", from: "舊", to: "新" },
  { field: "year", from: null, to: "2003" },
];

test("逐字段置信度筛选：整条建议 0.92 也只接受 ≥90% 的字段", () => {
  const picked = targets.selectHighConfidenceFields(
    proposals,
    { title: 0.98, artist: 0.97, album: 0.42, year: null },
    0.92,
  );
  assert.deepEqual(
    picked.map((p) => p.field),
    ["title", "artist"],
    "专辑 0.42 / 年份未知都不该被写进去",
  );
});

test("track_no 映射到引擎的 track 维度，未知维度不猜分", () => {
  const picked = targets.selectHighConfidenceFields(
    [
      { field: "track_no", from: "1", to: "2" },
      { field: "disc_no", from: "1", to: "2" },
    ],
    { track: 0.95 },
    0.99,
  );
  assert.deepEqual(picked.map((p) => p.field), ["track_no"]);
});

test("没有逐字段置信度时退回整条 score（旧 payload 不回归）", () => {
  assert.equal(
    targets.selectHighConfidenceFields(proposals, null, 0.9).length,
    proposals.length,
    "整条 score 达标且没有字段级数据 → 全部可接受",
  );
  assert.equal(
    targets.selectHighConfidenceFields(proposals, undefined, 0.89).length,
    0,
    "整条 score 不达标 → 一条也不接受",
  );
});

test("null 表示未知，不当成 0.5 也不当成达标", () => {
  const picked = targets.selectHighConfidenceFields(
    [{ field: "genre", from: null, to: "Rock" }],
    { genre: null },
    0.99,
  );
  assert.deepEqual(picked, []);
});
