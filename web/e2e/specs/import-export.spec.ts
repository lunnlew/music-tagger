/**
 * Iter 2 · 导入向导（OL-20）与导出字段选择（OL-21）。
 *
 * OL-20 只走到「预演/校验」：非法文件与列不匹配两条分支都断言没有发生写入，
 * 绝不点「执行导入」（destructive apply 归 Iter 3）。
 * OL-21 只走预览，不点下载之外的写动作；空选择是声明分支。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid } from "../helpers/selectors";
import { driveInputCase } from "../helpers/input-matrix";
import type { Page } from "playwright/test";

void MUSIC_DIR;

const INVALID_CSV = "not-a-csv-file\n";
const MISMATCH_CSV = "foo,bar,baz\n1,2,3\n";

async function openImport(page: Page): Promise<void> {
  await page.goto("/import");
  await expect(page).toHaveURL(/\/import$/);
  await tid(page, "app-shell").waitFor({ state: "visible" });
}

async function openExport(page: Page): Promise<void> {
  await page.goto("/export");
  await expect(page).toHaveURL(/\/export$/);
  await tid(page, "app-shell").waitFor({ state: "visible" });
}

test.describe("Iter 2 导入导出 [OL-20][OL-21]", () => {
  test("[OL-20:invalid-file] 非法文件预演失败，停在预览且没有写入", async ({ page, api }) => {
    const before = await api.listLibraries();

    await page.route("**/api/import/plan", async (route) => {
      await route.fulfill({
        status: 400,
        contentType: "application/json",
        body: '{"error":"invalid csv"}',
      });
    });

    await openImport(page);
    await tid(page, "import-file-csv").setInputFiles({
      name: "broken.csv",
      mimeType: "text/csv",
      buffer: Buffer.from(INVALID_CSV, "utf8"),
    });

    // 0 行数据：文件被读进来了，但不是可导入的 CSV
    await expect(tid(page, "import-parsed")).toHaveText("0");
    await tid(page, "import-step-4").click();

    await expect(tid(page, "import-msg")).toBeVisible();
    await expect(tid(page, "import-plan-row")).toHaveCount(0);
    await expect(tid(page, "import-apply")).toBeDisabled();

    // API 双断言：失败预演没有新建/改动任何库
    const after = await api.listLibraries();
    expect(after.length, "非法文件不应写入任何库").toBe(before.length);
  });

  test("[OL-20:column-mismatch] 列名全部无法识别时映射为跳过，预演没有更新行", async ({ page, api }) => {
    await openImport(page);
    await driveInputCase(tid(page, "import-paste"), "textarea", {
      branch: "valid",
      value: MISMATCH_CSV,
    });
    await tid(page, "import-step-3").click();
    await expect(tid(page, "import-map-select-0")).toBeVisible();

    // 三列都是未知表头：下拉全部落到 __skip（输入矩阵 invalid 分支）
    for (let i = 0; i < 3; i += 1) {
      await driveInputCase(tid(page, `import-map-select-${i}`), "select", {
        branch: "invalid",
        value: "__skip",
      });
    }
    await expect(tid(page, "import-preview-row")).toHaveCount(1);

    await tid(page, "import-step-4").click();
    // 所有列都跳过 → 没有任何会产生变化的预演行（这是 skip 分支的期望）
    await expect(tid(page, "import-plan-row")).toHaveCount(0);
    // 只到预演为止：执行导入是 Iter 3 的 destructive 线
    await expect(tid(page, "import-apply")).toBeEnabled();

    const plan = await api.post<{ update: number; create: number; skip: number; rows: unknown[] }>(
      "/api/import/plan",
      {
        content: MISMATCH_CSV,
        column_map: { foo: "__skip", bar: "__skip", baz: "__skip" },
        conflict: "fill",
        root_remap: null,
      },
    );
    expect(plan.update, "没有映射任何字段时不应更新已有曲目").toBe(0);
    expect(plan.create, "没有映射任何字段时不应新建曲目").toBe(0);

    // textarea clear 分支：回到第 1 步清空内容后，前进按钮被禁用
    await tid(page, "import-step-1").click();
    await driveInputCase(tid(page, "import-paste"), "textarea", {
      branch: "clear",
      value: "",
    });
    await expect(tid(page, "import-next")).toBeDisabled();
  });

  test("[OL-21:empty-selection] 字段清空后仍可预览，导出请求可读且不落盘写操作", async ({ page }) => {
    await openExport(page);

    // 只点「仍选中」的 chip：避免把已取消的又切回来（列表会重渲染）
    const chips = page.locator('[data-testid^="export-field-"]');
    expect(await chips.count(), "导出字段 chip 应存在").toBeGreaterThan(0);
    for (let round = 0; round < 3; round += 1) {
      for (let i = 0; i < (await chips.count()); i += 1) {
        const chip = chips.nth(i);
        if ((await chip.getAttribute("class"))?.includes("active")) await chip.click();
      }
    }
    await expect(tid(page, "export-picked")).toHaveText(/\b0\s*\/\s*\d+\b/);

    await tid(page, "export-format-JSON").click();
    await tid(page, "export-preview").click();
    await expect(tid(page, "export-msg")).toBeVisible();

    // API 双断言：导出接口可读；没有点「导出」下载按钮
    const res = await page.request.post("/api/export", {
      data: { format: "json" },
      headers: { Origin: new URL(page.url()).origin },
    });
    expect(res.ok(), `导出接口 HTTP ${res.status()}`).toBe(true);
    await expect(tid(page, "export-download")).toBeVisible();
  });
});
