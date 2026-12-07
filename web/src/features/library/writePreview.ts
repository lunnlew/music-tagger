import { FIELD_LABEL } from "./fieldLabels";

/**
 * 写盘 / 批量动作的**预览文案**（#661 R1）。
 *
 * 两处弹窗（`BatchBar` 的批量动作预览与「写入文件」预览）本来各自拼
 * `` `${ch.field}: …` ``，直接把 `title` / `album` 这些内部 key 摆给用户看。
 * 这里收成一处纯函数，界面上显示的永远是字段标签，**同时**由
 * `web/scripts/write-preview-label.test.mjs` 钉住「不出现裸 key」。
 *
 * 纯函数、不 import React，所以 node 能直接编译跑（同 `ReviewWhy.ts` 的做法）。
 */

export type FieldChange = {
  field: string;
  from?: string | null;
  to?: string | null;
};

/** 翻译函数：只接受一个中文源串（`lang` 由调用方在 `t` 内部闭包）。 */
export type Translate = (text: string) => string;

/** 「标题: 旧值 → 新值」。占位符 `—` 表示这一侧没有值。 */
export function changeLine(ch: FieldChange, t: Translate): string {
  const label = t(FIELD_LABEL[ch.field] ?? ch.field);
  return `${label}: ${ch.from ?? "—"} → ${ch.to ?? "—"}`;
}

/** 一首曲目（或一条批量样例）的改动行，缩进由调用方拼。 */
export function changeLines(changes: readonly FieldChange[], t: Translate): string[] {
  return changes.map((ch) => changeLine(ch, t));
}
