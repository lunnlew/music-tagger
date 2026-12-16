/**
 * #1046 系统桌面通知。
 *
 * - 浏览器设置页：默认关闭，点击开启时申请 Web Notification 权限，授权后写入偏好；
 * - 桌面壳（模拟 Tauri IPC）：首次加载历史未读不补弹；新出现的未读通知
 *   （扫描完成）触发 `plugin:notification|notify`，标题来自通知表。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import { tid } from "../helpers/selectors";

type NotifyWindow = {
  __MT_BASE__?: string;
  __TAURI_INTERNALS__?: {
    invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
  };
  __mtNotifyCalls?: Array<{ options?: { title?: string; body?: string } }>;
  __mtPermAsked?: number;
  Notification?: unknown;
};

type NotificationRow = {
  id: number;
  title: string;
  body: string | null;
  read_at: number | null;
};

test.describe("系统桌面通知 [#1046]", () => {
  test("[OL-28:desktop-notify-toggle] 浏览器设置页默认关闭，开启时申请权限并写入偏好", async ({ page }) => {
    await page.addInitScript(() => {
      const w = window as unknown as NotifyWindow;
      class FakeNotification {
        static permission = "default";
        static async requestPermission() {
          w.__mtPermAsked = (w.__mtPermAsked ?? 0) + 1;
          FakeNotification.permission = "granted";
          w.Notification = FakeNotification;
          return "granted";
        }
        constructor(_title: string, _opts?: NotificationOptions) {
          void _title;
          void _opts;
        }
      }
      w.Notification = FakeNotification;
      w.__mtPermAsked = 0;
    });

    await page.goto("/settings");
    await tid(page, "app-shell").waitFor({ state: "visible" });
    const sw = tid(page, "settings-desktop-notify");
    await expect(sw).toHaveAttribute("aria-checked", "false");
    await sw.click();
    await expect(sw).toHaveAttribute("aria-checked", "true");
    expect(await page.evaluate(() => localStorage.getItem("mt.desktopNotify"))).toBe("1");
    expect(
      await page.evaluate(() => (window as unknown as NotifyWindow).__mtPermAsked ?? 0),
    ).toBe(1);
  });

  test("[OL-06:desktop-notify-send] 桌面壳首次加载不补弹历史未读，新的扫描完成通知触发系统通知", async ({
    page,
    api,
  }) => {
    await page.addInitScript(() => {
      const w = window as unknown as NotifyWindow;
      w.__MT_BASE__ = window.location.origin;
      w.__mtNotifyCalls = [];
      w.__TAURI_INTERNALS__ = {
        invoke: async (cmd, args) => {
          if (cmd === "plugin:notification|notify") {
            const options = (args as { options?: { title?: string; body?: string } })?.options;
            w.__mtNotifyCalls!.push({ options });
          }
          return null;
        },
      };
    });

    const lib = await api.createLibrary(`e2e-notify-${Date.now()}`, MUSIC_DIR);
    try {
      // 先跑一次扫描，预置一条历史未读通知——否则首次加载的列表为空，
      // 「不补弹历史未读」会变成空断言（R148）。
      const seedScan = await api.scan(lib.id);
      expect(seedScan.job_id, "种子扫描任务应入队").toBeTruthy();
      await expect
        .poll(async () => (await api.job(seedScan.job_id!)).status, {
          timeout: 30_000,
          intervals: [300, 600, 1000],
        })
        .toBe("done");
      await expect
        .poll(
          async () => {
            const n = await api.get<{ items: Array<{ title: string; read_at: number | null }> }>(
              "/api/notifications",
            );
            return n.items.some((i) => i.title === "扫描完成" && i.read_at === null);
          },
          { timeout: 10_000, intervals: [200, 400, 800] },
        )
        .toBe(true);

      const before = await api.get<{ items: NotificationRow[] }>("/api/notifications");
      const seed = before.items.find((i) => i.title === "扫描完成" && i.read_at === null);
      expect(seed, "应已预置一条未读的历史扫描通知").toBeTruthy();
      const seedMaxId = Math.max(0, ...before.items.map((i) => i.id));
      const seedBody = seed!.body ?? "";

      await page.goto("/#/library");
      await tid(page, "app-shell").waitFor({ state: "visible" });
      await expect(tid(page, "notification-bell")).toBeVisible();
      // 未读角标出现 = 首次通知列表已经渲染；基线 effect 已在该次渲染后建立。
      await expect(tid(page, "notification-bell").locator(".ntf-dot")).toBeVisible();

      const secondScan = await api.scan(lib.id);
      expect(secondScan.job_id, "第二次扫描任务应入队").toBeTruthy();

      let newestBody = "";
      await expect
        .poll(
          async () => {
            const n = await api.get<{ items: NotificationRow[] }>("/api/notifications");
            const newer = n.items
              .filter((i) => i.id > seedMaxId && i.title === "扫描完成")
              .sort((a, b) => b.id - a.id)[0];
            newestBody = newer?.body ?? "";
            return newestBody;
          },
          { timeout: 30_000, intervals: [300, 600, 1000], message: "第二次扫描应写入新的通知" },
        )
        .not.toBe("");
      expect(newestBody, "第二次扫描的正文应与种子通知不同").not.toBe(seedBody);

      await expect
        .poll(
          async () =>
            page.evaluate(() => {
              const calls = (window as unknown as NotifyWindow).__mtNotifyCalls ?? [];
              return calls.some((c) => (c.options?.title ?? "").includes("扫描完成"));
            }),
          { timeout: 40_000, intervals: [500, 1000, 2000], message: "扫描完成后应触发系统通知" },
        )
        .toBe(true);
      const calls = await page.evaluate(
        () => (window as unknown as NotifyWindow).__mtNotifyCalls ?? [],
      );
      expect(
        calls.length,
        "整个会话只应发一次系统通知：历史未读不补弹",
      ).toBe(1);
      expect(calls[0].options).toEqual({ title: "扫描完成", body: newestBody });
    } finally {
      await api.deleteLibrary(lib.id).catch(() => undefined);
    }
  });

  test("[OL-28:desktop-notify-denied] 权限被拒时开关保持关闭并提示", async ({ page }) => {
    await page.addInitScript(() => {
      const w = window as unknown as NotifyWindow;
      class FakeNotification {
        static permission = "default";
        static async requestPermission() {
          w.__mtPermAsked = (w.__mtPermAsked ?? 0) + 1;
          return "denied";
        }
      }
      w.Notification = FakeNotification;
      w.__mtPermAsked = 0;
    });

    await page.goto("/settings");
    await tid(page, "app-shell").waitFor({ state: "visible" });
    const sw = tid(page, "settings-desktop-notify");
    await expect(sw).toHaveAttribute("aria-checked", "false");
    await sw.click();
    await expect(sw).toHaveAttribute("aria-checked", "false");
    await expect(tid(page, "settings-msg")).toContainText("未授权");
    expect(
      await page.evaluate(() => (window as unknown as NotifyWindow).__mtPermAsked ?? 0),
      "开启时应向浏览器申请一次通知权限",
    ).toBe(1);
    expect(await page.evaluate(() => localStorage.getItem("mt.desktopNotify"))).toBeNull();
  });

  test("[OL-28:desktop-notify-tauri-switch] 桌面壳默认开，关闭/重新开启会写偏好", async ({ page }) => {
    await page.addInitScript(() => {
      const w = window as unknown as NotifyWindow;
      w.__MT_BASE__ = window.location.origin;
      w.__TAURI_INTERNALS__ = { invoke: async () => null };
    });

    await page.goto("/#/settings");
    await tid(page, "app-shell").waitFor({ state: "visible" });
    const sw = tid(page, "settings-desktop-notify");
    await expect(sw).toHaveAttribute("aria-checked", "true");
    await sw.click();
    await expect(sw).toHaveAttribute("aria-checked", "false");
    expect(await page.evaluate(() => localStorage.getItem("mt.desktopNotify"))).toBe("0");
    await sw.click();
    await expect(sw).toHaveAttribute("aria-checked", "true");
    expect(await page.evaluate(() => localStorage.getItem("mt.desktopNotify"))).toBe("1");
  });

  test("[OL-28:desktop-notify-background-poll] 桌面通知开启时通知列表按 3s 轮询", async ({ page }) => {
    await page.addInitScript(() => {
      const w = window as unknown as NotifyWindow;
      w.__MT_BASE__ = window.location.origin;
      w.__TAURI_INTERNALS__ = { invoke: async () => null };
    });
    const first = page.waitForResponse(
      (r) => r.url().includes("/api/notifications") && r.request().method() === "GET",
    );
    await page.goto("/#/library");
    await tid(page, "app-shell").waitFor({ state: "visible" });
    await first;
    let polls = 0;
    page.on("request", (req) => {
      if (req.method() === "GET" && req.url().includes("/api/notifications")) polls += 1;
    });
    // 旧配置 15s 时 11s 内不会再有请求；开启桌面通知后 3s 一次，11s 内应至少 2 次。
    await expect.poll(() => polls, { timeout: 11_000, intervals: [250, 500] }).toBeGreaterThanOrEqual(2);
  });
});
