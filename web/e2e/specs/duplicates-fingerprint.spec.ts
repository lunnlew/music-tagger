/**
 * #734（父单 #665 / #658 R5）：重复页**真的把指纹画出来**。
 *
 * 为什么单测不够：`web/scripts/duplicates-fingerprint-line.test.mjs` 钉的是
 * `fingerprintLine()` 的返回值，但验证轮 2 的反例 1 是「**组件永不渲染那一块**」——
 * 实测把 `DuplicatesPage.tsx` 的 `{fpLine && …}` 改成 `{false && …}` 后，
 * 514 条 npm test **全绿**（本文件写之前实测过）。函数对、界面没有，用户看不到指纹。
 *
 * 所以这里断言的是**页面上找不到 / 找得到**：
 *   - exact 档：`dup-detail-fp` 存在，且文案含指纹与 `3.0 MB`（不是原始字节）；
 *   - meta 档（无指纹）：`dup-detail-fp` **不存在**，不是画一个空 div；
 *   - 同一份数据切档后仍然正确（证明它读的是当前组，不是某一档的硬编码）。
 *
 * 全部走 `page.route` 打桩，不依赖本机有没有真实重复文件。
 */
import { test, expect } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";

/** 一组确定重复：两条成员、指纹完全相同、合计 3 MiB。 */
const exactGroup = {
  key: "exact:1,2",
  count: 2,
  total_bytes: 3 * 1024 * 1024,
  paths: ["lossless/e2e-dup.flac", "mp3/e2e-dup.mp3"],
  track_ids: [9001, 9002],
  fp: "c:0123456789abcdef",
  title: "E2E Dup",
  artist: "E2E Artist",
  suggested_keep_track_id: 9001,
  members: [
    {
      track_id: 9001,
      rel_path: "lossless/e2e-dup.flac",
      file_size: 2 * 1024 * 1024,
      title: "E2E Dup",
      artist: "E2E Artist",
      format: "flac",
      lossless: true,
    },
    {
      track_id: 9002,
      rel_path: "mp3/e2e-dup.mp3",
      file_size: 1024 * 1024,
      title: "E2E Dup",
      artist: "E2E Artist",
      format: "mp3",
      lossless: false,
    },
  ],
};

/** 一组疑似重复：**没有指纹**（`fp` 缺省），界面不该画出指纹那一行。 */
const metaGroup = {
  key: "meta:3,4",
  count: 2,
  total_bytes: 2 * 1024 * 1024,
  paths: ["lossless/e2e-meta2.flac", "lossless/e2e-meta2.mp3"],
  track_ids: [9003, 9004],
  title: "E2E Meta",
  artist: "E2E Artist",
  members: [],
};

test.describe("#734 [OL-23] 重复页指纹行", () => {
  test("[OL-23:fingerprint-line] 确定重复档画出指纹与合计体积，疑似重复档不画空行", async ({ page }) => {
    await page.route("**/api/duplicates*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ exact: [exactGroup], acoustic: [], groups: [metaGroup] }),
      }),
    );
    // 「已忽略 N 组」入口不该干扰本次断言：给 0，让它不出现。
    await page.route("**/api/duplicates/ignored*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ total: 0, keys: [] }),
      }),
    );

    await page.goto("/duplicates");
    await expectShell(page);
    await expect(tid(page, "duplicates-console")).toBeVisible();

    // --- exact 档：指纹那一行必须真的画出来（反例 1 的正面） ---
    const fp = tid(page, "dup-detail-fp");
    await expect(fp, "确定重复组必须把指纹画到页面上").toBeVisible();
    await expect(fp).toContainText("c:0123456789abcdef");
    // 反例 2：`size` 传原始字节时这里红（页面会显示「合计 3145728」）。
    await expect(fp).toContainText("3.0 MB");
    await expect(fp).not.toContainText(String(3 * 1024 * 1024));
    // 第 1 轮真实出过的 bug：词条自带 MB 又传了 formatBytes 结果 ⇒「3.0 MB MB」。
    await expect(fp).not.toContainText("MB MB");

    // --- 切到「疑似重复」档：没有指纹就不该有那一行 ---
    // 档位按钮由共用的 `Segmented` 渲染，没有 per-option testid；顺序就是
    // `DUP_KIND_ORDER = ["exact", "acoustic", "meta"]`，所以 meta 是第 3 个（index 2）。
    // 不用中文文案定位：`check-e2e-contract.mjs` 明令禁止，且三语一改就全红。
    const kindButtons = page.locator(".dup-toolbar .seg button");
    await expect(kindButtons).toHaveCount(3);
    await kindButtons.nth(2).click();
    await expect(tid(page, "dup-detail")).toBeVisible();
    await expect(
      tid(page, "dup-detail-fp"),
      "疑似重复组没有指纹，不能画一个空的指纹行",
    ).toHaveCount(0);

    // --- 切回 exact 档：指纹行回来（证明它读的是当前组，不是启动时的一次性结果）---
    await kindButtons.nth(0).click();
    await expect(tid(page, "dup-detail-fp")).toContainText("c:0123456789abcdef");
  });
});
