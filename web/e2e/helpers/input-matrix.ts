/**
 * 参数化输入矩阵助手（Iter 2 / issue #134）。
 *
 * 一套用例驱动 input / textarea / select / range 四类控件的
 * empty / valid / invalid / boundary / ime / clear 六种分支，供各 spec 复用。
 *
 * 约定：
 * - 只通过 Locator 操作控件，不依赖任何可见文案（站点有 zh-Hans/zh-Hant/en 三语）。
 * - 不 sleep：所有终态用 web-first assertion / expect.poll。
 * - IME 用例在 compositionstart 与 compositionend 之间按 Enter，
 *   用调用方注入的 submitCount 探针断言「没有提前提交」。
 */
import { expect, type Locator } from "playwright/test";

export type ControlKind = "input" | "textarea" | "select" | "range";

export type InputBranch = "empty" | "valid" | "invalid" | "boundary" | "ime" | "clear";

export interface InputCase {
  /** 该用例覆盖的矩阵分支；spec 的 [OL-xx:branch] 标记与此一致。 */
  branch: InputBranch;
  /** 写入控件的原始值。empty/clear 会强制写空串。 */
  value: string;
  /** 期望的最终控件值；range 被浏览器夹紧时传夹紧后的值。不传则等于写入值。 */
  expected?: string;
  /** ime 分支专用：组合中的临时文本与 compositionend 后的最终文本。 */
  composition?: { draft: string; committed: string };
}

export interface InputMatrixOptions {
  /** 提交次数探针：IME 组合期间与结束后都必须保持调用前的值。 */
  submitCount?: () => number | Promise<number>;
  /** 触发提交的键，默认 Enter。 */
  submitKey?: string;
}

/** 由样例值生成一套标准矩阵用例（顺序：empty→valid→invalid→boundary→ime→clear）。 */
export function matrixCases(samples: {
  valid: string;
  invalid?: string;
  boundary?: string;
  boundaryExpected?: string;
  empty?: string;
  ime?: { draft: string; committed: string };
  clear?: string;
}): InputCase[] {
  const cases: InputCase[] = [
    { branch: "empty", value: samples.empty ?? "" },
    { branch: "valid", value: samples.valid },
  ];
  if (samples.invalid !== undefined) cases.push({ branch: "invalid", value: samples.invalid });
  if (samples.boundary !== undefined) {
    cases.push({
      branch: "boundary",
      value: samples.boundary,
      expected: samples.boundaryExpected ?? samples.boundary,
    });
  }
  if (samples.ime) cases.push({ branch: "ime", value: samples.ime.committed, composition: samples.ime });
  cases.push({ branch: "clear", value: samples.clear ?? "" });
  return cases;
}

/**
 * 写一个值到控件。
 * - select 用 selectOption（值必须是真实 option 的 value）。
 * - range 不支持 fill：用原生 setter + input/change 事件，浏览器会按 min/max 夹紧。
 * - input/textarea 用 Playwright fill（真实用户路径）。
 */
export async function setControlValue(control: Locator, kind: ControlKind, value: string): Promise<void> {
  if (kind === "select") {
    await control.selectOption(value);
    return;
  }
  if (kind === "range") {
    await control.evaluate((el, next) => {
      const input = el as HTMLInputElement;
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
      setter?.call(input, next);
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.dispatchEvent(new Event("change", { bubbles: true }));
    }, value);
    return;
  }
  await control.fill(value);
}

/** 读控件当前值（DOM 真值，不经过任何文案翻译）。 */
export async function readControlValue(control: Locator): Promise<string> {
  return control.inputValue();
}

/**
 * 模拟 IME：compositionstart → 组合中按 Enter → compositionend。
 * 前后各采一次 submitCount，断言组合期间的 Enter 没有提前提交表单。
 */
export async function driveImeEnter(
  control: Locator,
  testCase: InputCase,
  options: InputMatrixOptions = {},
): Promise<string> {
  const page = control.page();
  const composition = testCase.composition ?? {
    draft: testCase.value,
    committed: testCase.value,
  };
  const before = options.submitCount ? await options.submitCount() : 0;

  await control.click();
  await control.evaluate((el, draft) => {
    const input = el as HTMLInputElement | HTMLTextAreaElement;
    input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    input.dispatchEvent(new CompositionEvent("compositionupdate", { bubbles: true, data: draft }));
    const proto = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(input, draft);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  }, composition.draft);

  // 组合中的 Enter 属于输入法确认，不能当作表单提交
  await page.keyboard.press(options.submitKey ?? "Enter");
  if (options.submitCount) {
    await expect
      .poll(async () => options.submitCount!(), { message: "IME 组合中的 Enter 提前提交了表单" })
      .toBe(before);
  }

  await control.evaluate((el, committed) => {
    const input = el as HTMLInputElement | HTMLTextAreaElement;
    const proto = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(input, committed);
    input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: committed }));
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
  }, composition.committed);

  if (options.submitCount) {
    await expect
      .poll(async () => options.submitCount!(), { message: "IME 结束后的 Enter 意外提交了表单" })
      .toBe(before);
  }
  await expect(control).toHaveValue(composition.committed);
  return composition.committed;
}

/**
 * 执行一条矩阵用例并断言控件最终值；返回最终值供调用方做 API 双断言。
 */
export async function driveInputCase(
  control: Locator,
  kind: ControlKind,
  testCase: InputCase,
  options: InputMatrixOptions = {},
): Promise<string> {
  if (testCase.branch === "ime") return driveImeEnter(control, testCase, options);

  const toWrite = testCase.branch === "empty" || testCase.branch === "clear" ? "" : testCase.value;
  await setControlValue(control, kind, toWrite);
  const expected = testCase.expected ?? toWrite;
  await expect(control).toHaveValue(expected, { timeout: 10_000 });
  return expected;
}

/** 顺序跑完整矩阵；调用方负责为每个分支拆成独立 test 以获得清晰标记。 */
export async function runInputMatrix(
  control: Locator,
  kind: ControlKind,
  cases: InputCase[],
  options: InputMatrixOptions = {},
): Promise<string[]> {
  const seen: string[] = [];
  for (const testCase of cases) seen.push(await driveInputCase(control, kind, testCase, options));
  return seen;
}
