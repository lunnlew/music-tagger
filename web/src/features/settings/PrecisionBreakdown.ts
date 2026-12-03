import { createElement } from "react";
import type { PrecisionBucket } from "../../api/client";

/**
 * 设置页「分源 / 分档精度」表（#10 AC3）：一档一行，已降级的档带徽标。
 *
 * 数据全部来自 `GET /api/automation/state` 的两个数组：`breakdown`（全量分档）
 * 与 `degraded`（服务端已判定失准、自动写入降级为建议的档）。**阈值不在客户端复算**——
 * 「样本够 + Wilson 下界跌破 0.95」只在 `automation::degraded_strata` 里定义一次，
 * 页面只负责把服务端结论显示出来，避免两处口径漂移。
 *
 * 为什么是 `.ts` + `createElement` 而不是 `.tsx`：node 的类型剥离不认识 JSX，
 * 而这个视图必须能在 `web/scripts/settings-precision.test.mjs` 里用
 * `renderToStaticMarkup` 断言渲染结果——「设置页真的把失准档显示出来了」才有
 * 可跑的对应物，不是只能靠肉眼看。与 `review/ConflictAlternatives.ts`、
 * `components/MobileActionBar.ts` 同一做法。
 */

export type Translate = (key: string, vars?: Record<string, string | number>) => string;

/** 置信度档代码 → 展示名（后端 `policy::confidence_band` 的四种取值）。 */
const BAND_LABEL: Record<string, string> = {
  "ge0.99": "≥ 99%",
  "0.95-0.99": "95%–99%",
  "0.90-0.95": "90%–95%",
  "lt0.90": "< 90%",
};

/** 文件类型代码 → 展示名（后端 `policy::file_kind`）。 */
const KIND_LABEL: Record<string, string> = {
  flac: "FLAC",
  mp3: "MP3",
  other: "其它",
};

/** 未知代码原样透传：后端新增档位时界面显示原始代码，而不是留空。 */
export function bandLabel(band: string): string {
  return BAND_LABEL[band] ?? band;
}

export function kindLabel(kind: string): string {
  return KIND_LABEL[kind] ?? kind;
}

export interface PrecisionRow {
  /** 分档键 `<源>|<档>|<类型>`，用作 React key 与 e2e 定位。 */
  key: string;
  source: string;
  band: string;
  fileKind: string;
  samples: number;
  correct: number;
  /** Wilson 95% 下界；null = 无样本 / 后端未给。 */
  lb: number | null;
  /** 服务端判定这一档失准、自动写入已降级为建议（`automation/state.degraded`）。 */
  degraded: boolean;
}

const keyOf = (b: PrecisionBucket): string => `${b.source}|${b.band}|${b.file_kind}`;

/**
 * `breakdown`（全量分档）与 `degraded`（已降级档）合并成表格行。
 *
 * 已降级的档即使不在 `breakdown` 里（老后端 / 明细被截断）也要显示：
 * 「这一档被降级了」比「这一档的样本数」重要，不能因为缺明细就整行消失。
 * 排序：已降级优先，其次样本多的在前，最后按 (源, 档, 类型) 稳定排序。
 */
export function precisionRows(
  breakdown: readonly PrecisionBucket[] | undefined,
  degraded: readonly PrecisionBucket[] | undefined,
): PrecisionRow[] {
  const down = new Set((degraded ?? []).map(keyOf));
  const rows = new Map<string, PrecisionRow>();
  for (const b of [...(breakdown ?? []), ...(degraded ?? [])]) {
    const key = keyOf(b);
    if (rows.has(key)) continue;
    rows.set(key, {
      key,
      source: b.source,
      band: b.band,
      fileKind: b.file_kind,
      samples: b.samples,
      correct: b.correct,
      lb: b.lb ?? null,
      degraded: down.has(key),
    });
  }
  return [...rows.values()].sort(
    (a, b) =>
      Number(b.degraded) - Number(a.degraded) ||
      b.samples - a.samples ||
      a.source.localeCompare(b.source) ||
      a.band.localeCompare(b.band) ||
      a.fileKind.localeCompare(b.fileKind),
  );
}

/** 下界显示两位小数；没有下界显示破折号（不是 0——不能让人读成「精度为零」）。 */
export function formatLowerBound(lb: number | null): string {
  return lb === null ? "—" : lb.toFixed(2);
}

const HEADER_KEYS = ["数据源", "置信度档", "文件类型", "样本", "正确", "下界", "状态"] as const;

export function PrecisionBreakdown({
  rows,
  t,
}: {
  rows: readonly PrecisionRow[];
  /** 翻译函数由页面注入（本模块不直接依赖 i18n，测试才能用 identity 断言） */
  t: Translate;
}) {
  if (rows.length === 0) {
    return createElement(
      "div",
      { className: "side-note", "data-testid": "precision-empty" },
      t("还没有分档样本"),
    );
  }
  const degradedCount = rows.filter((r) => r.degraded).length;
  return createElement(
    "div",
    { className: "prec-wrap", "data-testid": "precision-breakdown" },
    degradedCount > 0
      ? createElement(
          "div",
          { className: "side-note", "data-testid": "precision-degraded-summary" },
          t("已降级 {n} 档：这些档的自动写入已改为待确认建议", { n: degradedCount }),
        )
      : null,
    createElement(
      "table",
      { className: "prec-table" },
      createElement(
        "thead",
        null,
        createElement(
          "tr",
          null,
          HEADER_KEYS.map((k) => createElement("th", { key: k }, t(k))),
        ),
      ),
      createElement(
        "tbody",
        null,
        rows.map((r) =>
          createElement(
            "tr",
            {
              key: r.key,
              "data-testid": "precision-row",
              "data-state": r.degraded ? "degraded" : "ok",
              "data-stratum": r.key,
            },
            createElement("td", null, r.source),
            createElement("td", null, bandLabel(r.band)),
            createElement("td", null, kindLabel(r.fileKind)),
            createElement("td", null, String(r.samples)),
            createElement("td", null, `${r.correct}/${r.samples}`),
            createElement("td", null, formatLowerBound(r.lb)),
            createElement(
              "td",
              null,
              r.degraded
                ? createElement(
                    "span",
                    { className: "badge wait", "data-testid": "precision-degraded-badge" },
                    t("已降级"),
                  )
                : t("正常"),
            ),
          ),
        ),
      ),
    ),
  );
}
