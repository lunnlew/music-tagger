/**
 * 「识别时间」的展示口径（#842）。
 *
 * 后端 `/api/scrape/proposals` 的 `updated_at` 是 epoch 秒（与「已处理」页签的
 * `resolved_at` 同一个 `scrape_proposal.updated_at` 列）。界面按 `MM-DD HH:mm`
 * 本地时间展示，与任务中心的时间口径一致——列表里比 ISO 串好扫。
 *
 * 缺值/坏值的处理是这条函数的职责：`null` / `undefined` / 非有限数 / 非正数
 * 一律返回 `null`，由调用方继续显示 `—`。**不要**把 0 渲染成 1970 年，
 * 也不要让界面出现 `Invalid Date`（旧后端没有这个字段是正常情况）。
 */
export function recognizedAtText(sec: number | null | undefined): string | null {
  if (sec == null || !Number.isFinite(sec) || sec <= 0) return null;
  const d = new Date(sec * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}
