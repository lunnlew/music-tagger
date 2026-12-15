import { createElement as h } from "react";

/**
 * 一个根目录 = 一个可编辑输入框（#496 验收 1）。
 *
 * 以前同一行里既有只读的路径文字（`.lib-root-path`）又有内容相同的输入框，
 * 看上去像「两个根」；「改路径」按钮也不清楚作用在哪个值上。
 * 现在只保留一个可编辑表示：平时就是当前路径，改了才出现「保存 / 撤销」。
 *
 * 用 `createElement` 而不是 JSX 写，是为了让 `node --test` 能直接导入它做行为断言
 * （仓库里 `PrecisionBreakdown.ts` / `ConflictAlternatives.ts` 是同样的写法）。
 */

export type Translate = (key: string) => string;

export interface RootRowProps {
  /** 已保存的根目录路径（保存成功后会变成新的 root，输入框随之复位）。 */
  root: string;
  /** 未保存的草稿；undefined 表示没改过。 */
  draft?: string;
  /** 保存中：保存/撤销按钮不可重复点。 */
  busy?: boolean;
  onChange: (next: string) => void;
  /** 打开系统目录选择器（#1042）；不传则不渲染「浏览…」按钮。 */
  onBrowse?: () => void;
  onSave: () => void;
  onRevert: () => void;
  onRemove: () => void;
  t: Translate;
}

/** 草稿是否真的和已保存路径不同（只改空白不算改动）。 */
export function isDirty(root: string, draft: string | undefined): boolean {
  return draft !== undefined && draft.trim() !== root;
}

export function RootRow(props: RootRowProps) {
  const { root, draft, busy, onChange, onBrowse, onSave, onRevert, onRemove, t } = props;
  const value = draft ?? root;
  const dirty = isDirty(root, draft);
  return h(
    "div",
    { className: "lib-root", "data-testid": "settings-lib-root" },
    h("input", {
      className: "dlg-input lib-root-input",
      "data-testid": "settings-lib-root-input",
      "aria-label": t("根目录路径"),
      title: t("直接改路径，改完点「保存」"),
      value,
      spellCheck: false,
      onChange: (e: { target: { value: string } }) => onChange(e.target.value),
    }),
    onBrowse &&
      h(
        "button",
        {
          className: "btn btn-subtle",
          "data-testid": "settings-lib-root-browse",
          disabled: Boolean(busy),
          onClick: onBrowse,
        },
        t("浏览…"),
      ),
    dirty &&
      h(
        "button",
        {
          className: "btn btn-subtle",
          "data-testid": "settings-lib-root-save",
          disabled: Boolean(busy),
          onClick: onSave,
        },
        t("保存"),
      ),
    dirty &&
      h(
        "button",
        {
          className: "btn btn-ghost",
          "data-testid": "settings-lib-root-revert",
          disabled: Boolean(busy),
          onClick: onRevert,
        },
        t("撤销"),
      ),
    h(
      "button",
      {
        className: "btn btn-subtle",
        "data-testid": "settings-lib-root-remove",
        onClick: onRemove,
      },
      t("移除"),
    ),
  );
}
