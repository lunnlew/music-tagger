import { createElement } from "react";
import type { ReactElement } from "react";

/**
 * 复核抽屉的「为什么是它」（#655 / 父单 #7 AC3）。
 *
 * 存在的理由：抽屉顶上只给一个百分比，用户看不出那个 0.5 是「中性缺值」还是
 * 「真的一半像」（#1 User Story 16）。这里把生产路径上**已经有的**两个信号摆出来：
 *
 * - `margin` —— 第一名领先第二名多少（分差越小越该人工确认）；
 * - `known`   —— 七维掩码，`false` = 这一维两边不齐、没有可比信息；
 * - `fieldConfidence` —— 七维字面相似度（0–1），回答「有可比信息的那一维到底有多像」。
 *   未知维后端写 `null`，这里必须显示成「没有可比信息」，不能把 null 当 0，
 *   也不能把 `0` 当缺值（0 是真实结论：「完全不像」）。
 *
 * 口径照 `MatchPage` 的「为什么是它」（同一套标签、同样用半透明表示 unknown），
 * 不在这里另算一个分数——打分归引擎，界面只解释。
 *
 * 用 `.ts` + `createElement` 而不是 `.tsx`、并把 `t` 作为参数注入，与
 * `ConflictAlternatives.ts` / `MobileActionBar.ts` 同因：node 的类型剥离不认识
 * `.tsx`，而 i18n 的 `t()` 读 localStorage，在 `node --test` 里跑不起来。
 * 这两条合起来才让「删掉 margin 渲染」这种回归有断言能抓住。
 */

/** 与 `i18n` 的 `t()` 同形；页面注入真实实现，测试注入可断言的实现。 */
export type ReviewWhyTranslate = (
  key: string,
  vars?: Record<string, string | number>,
) => string;

/** 展示顺序与后端 `mt_core::score::ScoreBreakdown::known` 逐位一致（#655）。 */
export const KNOWN_DIMS: { key: string; label: string }[] = [
  { key: "title", label: "标题" },
  { key: "artist", label: "艺术家" },
  { key: "album", label: "专辑" },
  { key: "duration", label: "时长" },
  { key: "track", label: "曲序" },
  { key: "trust", label: "源可信度" },
  { key: "year", label: "年份" },
];

export function ReviewWhy({
  margin,
  known,
  fieldConfidence = null,
  sourceCount,
  conflictCount,
  t,
}: {
  /** 第一二名分差；旧记录没有 → null。 */
  margin: number | null;
  /** 七维 known 掩码；旧记录没有这个键 → null（不等于七维全 false）。 */
  known: Record<string, boolean> | null;
  /** 七维字面相似度（0–1）；未知维是 null，旧记录整个键缺席 → null。 */
  fieldConfidence?: Record<string, number | null> | null;
  /** 参与本次建议的来源数（含冲突备选的源，见 `signalSummary`）。 */
  sourceCount: number;
  /** 有几个字段存在其它来源的不同值。 */
  conflictCount: number;
  t: ReviewWhyTranslate;
}) {
  // 一样都没有：整块不出现。显示一堆「未知」会让用户以为系统坏了。
  if (margin === null && known === null && fieldConfidence === null) return null;

  const parts: ReactElement[] = [
    createElement(
      "div",
      { className: "section-title", style: { margin: "10px 0 2px" }, key: "title" },
      t("为什么是它"),
    ),
  ];

  if (margin !== null) {
    parts.push(
      createElement(
        "div",
        { className: "side-note", "data-testid": "review-drawer-margin", key: "margin" },
        t("第一名领先第二名 {m} 分；分差越小越需要人工确认", { m: margin.toFixed(2) }),
      ),
    );
  }

  if (known !== null || fieldConfidence !== null) {
    // 只要有任意一维拿到数字，就补一句「百分比是什么」——否则用户会把
    // 「标题 87%」读成「这条建议 87% 是对的」（#7 AC3「无信号时不误导」）。
    const hasNumbers = KNOWN_DIMS.some(({ key }) => typeof fieldConfidence?.[key] === "number");
    parts.push(
      createElement(
        "div",
        { style: { padding: "0 12px" }, key: "dims" },
        KNOWN_DIMS.map(({ key, label }) => {
          const raw = fieldConfidence?.[key];
          // `0` 是真实结论（完全不像），不能当缺值；null/undefined/NaN 才是缺值。
          const value = typeof raw === "number" && Number.isFinite(raw) ? raw : null;
          const masked = known?.[key];
          // 未知的两种来源语义相同：掩码说这一维没可比，或压根没有这一维的信号。
          // 只有「掩码 true 但没有数字」（#706 之前的老 payload）才算有可比信息。
          const unknown = masked === false || (value === null && masked !== true);
          return createElement(
            "div",
            { className: "kv", "data-testid": `review-known-${key}`, key },
            createElement("span", null, t(label)),
            createElement(
              "b",
              {
                className: unknown ? undefined : "num",
                style: { opacity: unknown ? 0.45 : 1 },
              },
              unknown
                ? t("没有可比信息")
                : value !== null
                  ? t("相似度 {p}%", { p: Math.round(value * 100) })
                  : t("有可比信息"),
            ),
          );
        }),
      ),
      createElement(
        "div",
        { className: "side-note", "data-testid": "review-drawer-known-note", key: "note" },
        t("半透明 = 这一项没有可比的信息（按中性计，不奖不罚）"),
      ),
    );
    if (hasNumbers) {
      parts.push(
        createElement(
          "div",
          {
            className: "side-note",
            "data-testid": "review-drawer-confidence-note",
            key: "conf-note",
          },
          t("百分比 = 这一维的字面相似度，不是「这条建议对的概率」"),
        ),
      );
    }
  }

  parts.push(
    createElement(
      "div",
      { className: "side-note", "data-testid": "review-drawer-source-signal", key: "src" },
      // 三档，按「证据有多硬」排序：有冲突 → 说冲突；多源且无冲突 → 说一致；
      // 只有一个来源 → 明说高分不等于已证实（不得让用户以为有人替他核对过）。
      conflictCount > 0
        ? t("{c} 处字段有其它来源的不同值（见下方候选 / 来源）", { c: conflictCount })
        : sourceCount >= 2
          ? t("{n} 个来源一致", { n: sourceCount })
          : t("没有独立来源信号：高分只说明文字相似，不能当成已被证实"),
    ),
  );

  return createElement("div", { className: "dr-why", "data-testid": "review-drawer-why" }, parts);
}
