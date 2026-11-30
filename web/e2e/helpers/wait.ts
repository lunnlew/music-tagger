/**
 * 轮询助手：替代散点脚本里满天飞的 waitForTimeout 固定 sleep。
 * 所有「等异步终态」用 expect.poll，条件成立即返回，超时才失败。
 */
import { expect } from "playwright/test";
import type { APIRequestContext } from "playwright";

/** 轮询 JSON 接口直到 predicate 成立。 */
export async function pollJson<T>(
  request: APIRequestContext,
  path: string,
  predicate: (body: T) => boolean,
  opts: { timeout?: number; intervals?: number[] } = {},
): Promise<T> {
  let last: T | undefined;
  await expect
    .poll(
      async () => {
        const res = await request.get(path);
        if (!res.ok()) return false;
        last = (await res.json()) as T;
        return predicate(last);
      },
      {
        timeout: opts.timeout ?? 30_000,
        intervals: opts.intervals ?? [200, 400, 800, 1000],
        message: `轮询 ${path} 超时；最后一次：${JSON.stringify(last)?.slice(0, 300)}`,
      },
    )
    .toBe(true);
  return last as T;
}

/** 轮询 UI 元素文本包含某串（counts 之类）。 */
export async function pollText(
  locator: import("playwright/test").Locator,
  predicate: (text: string) => boolean,
  opts: { timeout?: number } = {},
): Promise<string> {
  let text = "";
  await expect
    .poll(
      async () => {
        text = (await locator.innerText().catch(() => "")) ?? "";
        return predicate(text);
      },
      { timeout: opts.timeout ?? 30_000, message: `文本轮询超时；最后：${text.slice(0, 200)}` },
    )
    .toBe(true);
  return text;
}
