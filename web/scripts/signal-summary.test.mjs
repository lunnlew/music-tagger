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
 * 只有异值才进 `conflict_alternatives`。只读后者时，「两个源都说是晚风」会被判成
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
        from: "晚风 (Live)",
        to: "晚风",
        source: "musicbrainz",
        script_only: false,
        alternatives: [{ source: "qq", to: "晚风" }],
        conflict_alternatives: [],
      },
    ],
  };
  assert.deepEqual(signalSummary(agreementItem), { sourceCount: 2, conflictCount: 0 });
});

test("真单来源（没有冲突备选）→ 1 个来源、0 个冲突", () => {
  const item = {
    proposals: [{ field: "title", from: "晚风", to: "晚风 (Live)", source: "nfo", script_only: false }],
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
        from: "顧雲舟",
        to: "顾云舟",
        source: "mb",
        script_only: true,
        conflict_alternatives: [{ source: "qq", value: "顧雲舟" }],
      },
    ],
  };
  assert.deepEqual(signalSummary(item), { sourceCount: 0, conflictCount: 0 });
});

test("旧记录缺 conflict_alternatives 键时按「没有冲突」处理，不崩", () => {
  const item = {
    proposals: [{ field: "album", from: "旧时光", to: "舊時光", source: "mb" }],
  };
  assert.deepEqual(signalSummary(item), { sourceCount: 1, conflictCount: 0 });
});

/**
 * #688 R2（维护者 2026-12-07 21:10 裁决「非文件元数据就不应该写盘」= 选项 A）：
 * `evidence` 是**来源信号**、不是文件元数据 ⇒ 不进写盘口径 ⇒ 也不进「来源口径」。
 *
 * 后端形状（`crates/mt-server/src/routes/scrape.rs`）：`evidence` 是**提案条目顶层**的
 * 一组 `FieldCandidate`（每个带 `source`），与 `proposals` **平级**；`proposals[]` 的
 * 字段级候选（`musicbrainz::Proposal`）**没有** evidence 字段。写盘口从不读它 ——
 * 后端有刻意守卫 `evidence_reaches_payload_only_and_never_the_write_path`。
 *
 * 钉的是**行为**：把 evidence 摆进条目，报出来的来源数仍只由
 * `proposals[].source` / `alternatives[].source` / `conflict_alternatives[].source` 决定。
 * 若哪天有人把 evidence 并进来源集合（#688 的选项 B），这条必红。
 */
test("evidence 不进来源口径：条目顶层带了别的源，来源数也不变", () => {
  const itemWithEvidence = {
    proposals: [
      {
        field: "title",
        from: "晚风",
        to: "晚风 (Live)",
        source: "musicbrainz",
        script_only: false,
        conflict_alternatives: [],
      },
    ],
    // 与后端 `ProposeOutcome.evidence`（`crates/mt-server/src/routes/scrape.rs`）同形：
    // 提案条目**顶层**的一组候选，各带 source。
    // ⚠️ 今天 `GET /api/scrape/proposals` 显式列键、**不含** evidence，前端
    // `ScrapeProposalItem` 也没有这个字段 ⇒ 这条断言是**契约测试**：钉住
    // 「就算 evidence 真送到前端，也不许被算成来源」。
    evidence: [
      { field: "title", source: "acoustid" },
      { field: "title", source: "qq" },
    ],
  };
  assert.deepEqual(signalSummary(itemWithEvidence), { sourceCount: 1, conflictCount: 0 });
});
