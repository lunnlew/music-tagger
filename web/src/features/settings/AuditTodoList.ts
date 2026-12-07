import { createElement } from "react";
import type { Translate } from "./PrecisionBreakdown";

/**
 * 设置页「抽检待办」的条目列表（#9 AC2 / #736 R2）。
 *
 * 熔断期间机器只出建议、**不写盘**（PR #735）。这类样本没有版本号，界面上原本只剩
 * 歌名与路径：用户判「对了/错了」时既不知道机器到底建议了什么，也不知道机器
 * **没有**写盘 ⇒ 这里给它们加「建议待判」徽标，并把提案的目标字段值带出来。
 *
 * 为什么是 `.ts` + `createElement` 而不是 `.tsx`：node 的类型剥离不认识 JSX，
 * 而这个视图必须能在 `web/scripts/audit-todo.test.mjs` 里用 `renderToStaticMarkup`
 * 断言渲染结果——「待办真的分得出建议与写入」才有可跑的对应物，不是只能靠肉眼看。
 * 与 `PrecisionBreakdown.ts`、`review/ConflictAlternatives.ts` 同一做法。
 */

export type { Translate };

export interface AuditTodoItem {
  track_id: number;
  version_id: number | null;
  origin: string | null;
  created_at: number;
  title: string;
  artist: string;
  album: string;
  rel_path: string;
  /** 熔断期间只出了建议、没写盘（后端 `pending_audit` 的 `suggestion`）。 */
  suggestion?: boolean;
  /** 机器建议改成什么（`field` → 目标值）；读不到时是空数组。 */
  suggested?: { field: string; to: string }[];
}

/**
 * 提案里的字段键 → 界面文案。
 *
 * 提案维度名（`routes::scrape` 的 `proposals[].field`）是机器码，直接铺给用户
 * 是缺陷（见 `PrecisionBreakdown` 的同款口径）。没见过的键原样返回：后端加维度
 * 时界面显示原始键，也不至于留空。
 */
export function fieldLabel(field: string, t: Translate): string {
  switch (field) {
    case "title":
      return t("标题");
    case "artist":
      return t("艺术家");
    case "album":
      return t("专辑");
    case "year":
      return t("年份");
    case "track":
      return t("曲目");
    case "genre":
      return t("流派");
    default:
      return field;
  }
}

/** 建议样本的徽标文案（抽检待办里区分「建议」与「写入」）。 */
export const SUGGESTION_BADGE = "建议待判";

export function AuditTodoList({
  items,
  judging,
  onJudge,
  t,
}: {
  items: readonly AuditTodoItem[];
  /** 正在判定的曲目 id（禁用它的两个按钮，避免重复提交）。 */
  judging: number | null;
  onJudge: (trackId: number, correct: boolean) => void;
  /** 翻译函数由页面注入（本模块不直接依赖 i18n，测试才能用 identity 断言） */
  t: Translate;
}) {
  return createElement(
    "div",
    null,
    items.map((it) => {
      const suggestion = it.suggestion === true;
      const suggested = it.suggested ?? [];
      return createElement(
        "div",
        {
          key: it.track_id,
          className: "row",
          "data-testid": "audit-todo-item",
          "data-kind": suggestion ? "suggestion" : "write",
        },
        createElement(
          "span",
          { className: "label" },
          it.title || t("（无标题）"),
          it.artist ? " · " + it.artist : "",
          suggestion
            ? createElement(
                "span",
                { className: "badge wait", "data-testid": "audit-suggestion-badge" },
                t(SUGGESTION_BADGE),
              )
            : null,
        ),
        suggestion && suggested.length > 0
          ? createElement(
              "span",
              { className: "side-note", "data-testid": "audit-suggestion-values" },
              t("建议值"),
              "：",
              suggested.map((s) => `${fieldLabel(s.field, t)} → ${s.to}`).join("；"),
            )
          : null,
        createElement(
          "div",
          { className: "ctl", style: { display: "flex", gap: 6 } },
          createElement(
            "button",
            {
              key: "ok",
              className: "btn btn-ghost",
              disabled: judging === it.track_id,
              onClick: () => onJudge(it.track_id, true),
            },
            t("对了"),
          ),
          createElement(
            "button",
            {
              key: "ng",
              className: "btn btn-ghost",
              disabled: judging === it.track_id,
              onClick: () => onJudge(it.track_id, false),
            },
            t("错了"),
          ),
        ),
      );
    }),
  );
}
