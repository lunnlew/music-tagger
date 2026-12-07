import { createElement } from "react";
import type { ReactElement } from "react";

/**
 * 复核抽屉的「为什么是它」（#655 / 父单 #7 AC3）。
 *
 * 存在的理由：抽屉顶上只给一个百分比，用户看不出那个 0.5 是「中性缺值」还是
 * 「真的一半像」（#1 User Story 16）。这里把生产路径上**已经有的**两个信号摆出来：
 *
 * - `margin` —— 第一名领先第二名多少（分差越小越该人工确认）；
 * - `known`   —— 七维掩码，`false` = 这一维两边不齐、没有可比信息。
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
  sourceCount,
  conflictCount,
  t,
}: {
  /** 第一二名分差；旧记录没有 → null。 */
  margin: number | null;
  /** 七维 known 掩码；旧记录没有这个键 → null（不等于七维全 false）。 */
  known: Record<string, boolean> | null;
  /** 参与本次建议的来源数（含冲突备选的源，见 `signalSummary`）。 */
  sourceCount: number;
  /** 有几个字段存在其它来源的不同值。 */
  conflictCount: number;
  t: ReviewWhyTranslate;
}) {
  // 两样都没有：整块不出现。显示一堆「未知」会让用户以为系统坏了。
  if (margin === null && known === null) return null;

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

  if (known !== null) {
    parts.push(
      createElement(
        "div",
        { style: { padding: "0 12px" }, key: "dims" },
        KNOWN_DIMS.map(({ key, label }) => {
          const unknown = known[key] === false;
          return createElement(
            "div",
            { className: "kv", "data-testid": `review-known-${key}`, key },
            createElement("span", null, t(label)),
            createElement(
              "b",
              { style: { opacity: unknown ? 0.45 : 1 } },
              unknown ? t("没有可比信息") : t("有可比信息"),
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
