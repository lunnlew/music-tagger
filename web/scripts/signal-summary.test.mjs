import test from "node:test";
import assert from "node:assert/strict";
import { signalSummary } from "../src/features/review/acceptTargets.ts";

/**
 * #655 验证轮 1 的阻塞项：来源/冲突口径不能只数顶层 `proposals[].source`。
 *
 * 融合规则把**选中源**的值放进顶层提案，其它源的异值只留在 `conflict_alternatives`。
 * 只数顶层时，一个真实的两源冲突条目会被判成「单来源」，界面于是说出
 * 「没有独立来源信号」——那是替用户下了个错结论。
 */

/** 与后端 `nfo_vs_network_conflict_keeps_alternatives_and_review_mark` 同形状的条目。 */
const conflictItem = {
  proposals: [
    {
      field: "year",
      from: "2003",
      to: "1999",
      source: "nfo",
      script_only: false,
      conflict_alternatives: [{ source: "qq", value: "1999" }],
    },
  ],
};

test("顶层只有一个来源、但冲突备选里有第二个来源 → 数到 2 个来源、1 个冲突字段", () => {
  assert.deepEqual(signalSummary(conflictItem), { sourceCount: 2, conflictCount: 1 });
});

/**
 * 第 2 轮验证的阻塞项回归：融合规则把**同值**候选记进 `alternatives`（一致证据），
 * 只有异值才进 `conflict_alternatives`。只读后者时，「两个源都说是晴天」会被判成
 * 单来源、界面说出「没有独立来源信号」——与第 1 轮同类错误。
 *
 * 形状对照后端 `merge_agreement_keeps_consensus_evidence`（tests.rs:539）：
 * 顶层提案来自 musicbrainz，`alternatives` 里是 qq 的同值候选。
 */
test("两源同值（一致证据在 alternatives 里）→ 2 个来源、0 个冲突", () => {
  const agreementItem = {
    proposals: [
      {
        field: "title",
        from: "晴天 (Live)",
        to: "晴天",
        source: "musicbrainz",
        script_only: false,
        alternatives: [{ source: "qq", to: "晴天" }],
        conflict_alternatives: [],
      },
    ],
  };
  assert.deepEqual(signalSummary(agreementItem), { sourceCount: 2, conflictCount: 0 });
});

test("真单来源（没有冲突备选）→ 1 个来源、0 个冲突", () => {
  const item = {
    proposals: [{ field: "title", from: "晴天", to: "晴天 (Live)", source: "nfo", script_only: false }],
  };
  assert.deepEqual(signalSummary(item), { sourceCount: 1, conflictCount: 0 });
});

test("同名字段有多个冲突字段时按字段数计，不按备选条数计", () => {
  const item = {
    proposals: [
      {
        field: "title",
        from: "A",
        to: "B",
        source: "nfo",
        script_only: false,
        conflict_alternatives: [
          { source: "qq", value: "C" },
          { source: "discogs", value: "D" },
        ],
      },
      {
        field: "year",
        from: "2003",
        to: "1999",
        source: "nfo",
        script_only: false,
        conflict_alternatives: [{ source: "qq", value: "1998" }],
      },
    ],
  };
  const out = signalSummary(item);
  assert.equal(out.conflictCount, 2, "两个字段有分歧 → 2");
  assert.equal(out.sourceCount, 3, "nfo / qq / discogs 三个来源");
});

test("简繁差异（script_only）不算来源也不算冲突：它本来就不进实质建议", () => {
  const item = {
    proposals: [
      {
        field: "artist",
        from: "周杰倫",
        to: "周杰伦",
        source: "mb",
        script_only: true,
        conflict_alternatives: [{ source: "qq", value: "周杰倫" }],
      },
    ],
  };
  assert.deepEqual(signalSummary(item), { sourceCount: 0, conflictCount: 0 });
});

test("旧记录缺 conflict_alternatives 键时按「没有冲突」处理，不崩", () => {
  const item = {
    proposals: [{ field: "album", from: "叶惠美", to: "葉惠美", source: "mb" }],
  };
  assert.deepEqual(signalSummary(item), { sourceCount: 1, conflictCount: 0 });
});
