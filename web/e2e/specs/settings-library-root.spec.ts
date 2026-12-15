/**
 * #496：设置页「库与根」——根目录只有一个可编辑表示；高风险档位先确认。
 *
 * 选择器只用 data-testid / role（三语切换时不会因为文案而红），
 * 「有没有落盘」的真值一律从 /api/libraries 读，不看界面样式。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";
import type { TestApi } from "../helpers/api";
import type { Page } from "playwright/test";

/** 库当前的自动化级别（"" = 跟随全局）。 */
async function levelOf(api: TestApi, id: number): Promise<string | undefined> {
  const libs = await api.get<Array<{ id: number; level: string }>>("/api/libraries");
  return libs.find((l) => l.id === id)?.level;
}

async function openLibraryPage(page: Page, id: number): Promise<void> {
  await page.goto("/settings-library");
  await expectShell(page);
  await tid(page, `settings-lib-item-${id}`).click();
}

test.describe("#496 库与根设置", () => {
  test("[OL-28:single-root] 根目录只渲染一个可编辑输入框，改动后才出现保存/撤销", async ({
    page,
    fixtureLibrary,
  }) => {
    await openLibraryPage(page, fixtureLibrary.id);

    const row = tid(page, "settings-lib-root").first();
    const input = tid(page, "settings-lib-root-input").first();
    await expect(input).toHaveValue(MUSIC_DIR);
    // 同一行里不能再有第二份「只读路径文字」——那正是「像两个根」的来源
    await expect(row.locator("input")).toHaveCount(1);
    await expect(row).not.toContainText(MUSIC_DIR);

    // 没改之前不出现保存/撤销，避免同一个动作两个入口
    await expect(tid(page, "settings-lib-root-save")).toHaveCount(0);
    await expect(tid(page, "settings-lib-root-revert")).toHaveCount(0);

    await input.fill(`${MUSIC_DIR}-renamed`);
    await expect(tid(page, "settings-lib-root-save")).toHaveCount(1);
    await expect(tid(page, "settings-lib-root-revert")).toHaveCount(1);

    // 撤销回到已保存的路径，不产生任何请求
    await tid(page, "settings-lib-root-revert").click();
    await expect(input).toHaveValue(MUSIC_DIR);
    await expect(tid(page, "settings-lib-root-save")).toHaveCount(0);
  });

  test("[OL-28:l3-confirm] 切到会覆盖已有值的档位先确认：取消不落盘，确认才持久化", async ({
    page,
    api,
    fixtureLibrary,
  }) => {
    await openLibraryPage(page, fixtureLibrary.id);

    // 起点不是 L3（fixture 建库默认跟随全局）
    expect(await levelOf(api, fixtureLibrary.id)).not.toBe("L3");

    // 取消：不允许直接落盘。L2 / L3 都会覆盖已有标签，两档都要拦。
    for (const lv of ["L2", "L3"]) {
      await tid(page, `settings-lib-level-${lv}`).click();
      const dlg = page.getByRole("dialog");
      await expect(dlg).toBeVisible();
      await expect(dlg.locator(".dlg-body")).toContainText("覆盖");
      await tid(page, "dlg-cancel").click();
      await expect(dlg).toHaveCount(0);
      expect(await levelOf(api, fixtureLibrary.id), `${lv} 取消后不应落盘`).not.toBe(lv);
    }

    // 确认：才真正持久化
    await tid(page, "settings-lib-level-L3").click();
    const dlg = page.getByRole("dialog");
    await expect(dlg).toBeVisible();
    await tid(page, "dlg-confirm").click();
    await expect.poll(() => levelOf(api, fixtureLibrary.id)).toBe("L3");
  });

  test("[OL-28:dir-picker-settings] 设置页新建库/根行/根目录对话框的浏览按钮回填并调 dialog open", async ({
    page,
    fixtureLibrary,
  }) => {
    await page.addInitScript(() => {
      const w = window as unknown as {
        __MT_BASE__?: string;
        __mtPicks?: string[];
        __mtCalls?: { cmd: string; args?: Record<string, unknown> }[];
        __TAURI_INTERNALS__?: {
          invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
        };
      };
      w.__MT_BASE__ = window.location.origin;
      w.__mtPicks = ["/picked/row", "/picked/new", "/picked/dialog"];
      w.__mtCalls = [];
      w.__TAURI_INTERNALS__ = {
        invoke: async (cmd, args) => {
          w.__mtCalls!.push({ cmd, args });
          if (cmd === "plugin:dialog|open") return w.__mtPicks!.shift() ?? null;
          return null;
        },
      };
    });

    await page.goto("/#/settings-library");
    await expectShell(page);
    await tid(page, `settings-lib-item-${fixtureLibrary.id}`).click();

    // 1) 现有根行的「浏览…」
    await tid(page, "settings-lib-root-browse").first().click();
    await expect(tid(page, "settings-lib-root-input").first()).toHaveValue("/picked/row");

    // 2) 新建库表单的「浏览…」
    await tid(page, "settings-lib-create-toggle").click();
    await tid(page, "settings-lib-dir-browse").click();
    await expect(tid(page, "settings-lib-dir")).toHaveValue("/picked/new");

    // 3) 根目录对话框的「浏览…」并添加根
    await tid(page, "settings-lib-roots-add").click();
    const dlg = page.getByRole("dialog");
    await expect(dlg).toBeVisible();
    await tid(page, "roots-dialog-browse").click();
    await expect(tid(page, "roots-dialog-path")).toHaveValue("/picked/dialog");
    await tid(page, "roots-dialog-add").click();
    await expect(dlg).toContainText("/picked/dialog");

    const calls = await page.evaluate(
      () =>
        (window as unknown as { __mtCalls?: { cmd: string; args?: Record<string, unknown> }[] })
          .__mtCalls ?? [],
    );
    const dialogs = calls.filter((c) => c.cmd === "plugin:dialog|open");
    expect(dialogs, "三个入口应各调一次 dialog open").toHaveLength(3);
    for (const call of dialogs) {
      const options = (call.args as { options?: { directory?: boolean; multiple?: boolean } })
        ?.options;
      expect(options?.directory, "必须是目录选择").toBe(true);
      expect(options?.multiple, "必须单选").toBe(false);
    }
  });

  test("[OL-28:dir-picker-settings-browser] 网页版设置页浏览给出降级提示且不覆盖输入", async ({
    page,
    fixtureLibrary,
  }) => {
    await openLibraryPage(page, fixtureLibrary.id);
    await tid(page, "settings-lib-create-toggle").click();
    await tid(page, "settings-lib-dir").fill("E:\\Music");
    await tid(page, "settings-lib-dir-browse").click();
    await expect(tid(page, "settings-lib-notice")).toBeVisible();
    await expect(tid(page, "settings-lib-dir")).toHaveValue("E:\\Music");
  });
});
