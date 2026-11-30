/**
 * 唯一合法的 selector 入口。
 *
 * 项目有三语（zh-Hans/zh-Hant/en），可见文案做 selector 一改语言就全红。
 * 这里只暴露 data-testid 与语义 role 两种方式；禁止文案型 selector。
 * 元素缺 testid 时不要绕过这里，给组件补 data-testid（Iter 0 契约）。
 */
import type { Page, Locator } from "playwright/test";

export function tid(page: Page, id: string): Locator {
  return page.getByTestId(id);
}

export function role(
  page: Page,
  name: string,
  opts?: { role?: "button" | "textbox" | "link" | "tab" | "checkbox" | "combobox"; exact?: boolean },
): Locator {
  return page.getByRole(opts?.role ?? "button", { name, exact: opts?.exact ?? false });
}

/** 外壳骨架断言（每个 spec 开屏都调一次）。 */
export async function expectShell(page: Page) {
  await tid(page, "app-shell").waitFor({ state: "visible" });
}
