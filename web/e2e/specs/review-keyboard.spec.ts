/**
 * #216 缺口 1/2：复核页键盘流（[OL-13:keyboard-flow]）与移动端动作栏（[OL-30]）。
 *
 * 这两条以前在 operation-lines.mjs 里是 annotation-only（产品缺口），
 * 现在源码补了 J/K/A/R/S 与 `.mbar`，所以这里改成硬断言。
 *
 * 安全约束：只动本 spec 用 MUSIC_DIR 建的一次性库；不写真实音频文件。
 * 服务端对 cookie 写请求做 Origin 校验（APIRequestContext 不带 Origin），
 * 所以 arrange 统一走 TestApi 的浏览器内 fetch（见 helpers/api.ts）。
 */
import { test, expect, MUSIC_DIR } from "../fixtures";
import type { TestApi } from "../helpers/api";
import { tid } from "../helpers/selectors";

type TrackRow = { id: number; title: string | null };
type Proposals = { total: number };
type PatchResult = {
  outcome: string;
  skipped: { field: string; reason: string }[];
};

async function scanLibrary(api: TestApi, count: number) {
  const name = `e2e-keyboard-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
  const lib = await api.request<{ id: number }>("/api/libraries", "POST", { name, base_dir: MUSIC_DIR });
  const scan = await api.request<{ job_id?: number }>("/api/scan", "POST", { library_id: lib.id });
  expect(scan.job_id, "扫描应返回 job_id").toBeTruthy();
  await expect
    .poll(async () => (await api.job(scan.job_id!)).status, { timeout: 60_000, intervals: [300, 600, 1000] })
    .toBe("done");
  const list = await api.get<{ items: TrackRow[]; total: number }>(
    `/api/tracks?library_id=${lib.id}&limit=${count}`,
  );
  expect(list.items.length, "一次性库应有夹具曲目").toBeGreaterThanOrEqual(count);
  return { libId: lib.id, tracks: list.items.slice(0, count) };
}

async function dropLibrary(api: TestApi, id: number) {
  await api.request<unknown>(`/api/libraries/${id}`, "DELETE").catch(() => undefined);
}

/** 低置信度 Policy 写：不落库，字段进复核队列（不依赖外部源）。 */
async function queueProposal(api: TestApi, track: TrackRow, to: string) {
  const cfg = await api.get<{ level: number }>("/api/automation/config");
  if (cfg.level === 0) {
    await api.request<{ ok: boolean }>("/api/automation/config", "PUT", { level: 1 });
  }
  const r = await api.request<PatchResult>("/api/patches", "POST", {
    track_id: track.id,
    changes: [{ field: "title", from: track.title, to }],
    source: { kind: "Policy", level: 1 },
    confidence: 0.5,
    request_id: `e2e-kb-${track.id}-${Date.now()}`,
  });
  expect(r.outcome).toBe("skipped");
  await expect
    .poll(async () => (await api.get<Proposals>(`/api/scrape/proposals?track_id=${track.id}`)).total)
    .toBe(1);
}

const pending = async (api: TestApi, ids: number[]) => {
  let n = 0;
  for (const id of ids) n += (await api.get<Proposals>(`/api/scrape/proposals?track_id=${id}`)).total;
  return n;
};

test("[OL-13:keyboard-flow] J 打开抽屉、A 接受、S 跳过，写操作仍走既有门控", async ({ page, api }) => {
  const { libId, tracks } = await scanLibrary(api, 2);
  try {
    await queueProposal(api, tracks[0], "E2E Keyboard One");
    await queueProposal(api, tracks[1], "E2E Keyboard Two");
    const ids = tracks.map((x) => x.id);
    await expect.poll(async () => pending(api, ids)).toBe(2);

    await page.goto("/review");
    await expect(tid(page, `review-row-${tracks[0].id}`)).toBeVisible();

    // 焦点留在页面主体：window keydown 才收得到（输入框里让位是另一条已单测的规则）
    await page.locator("body").click();
    await page.keyboard.press("j");
    await expect(tid(page, "review-drawer"), "J 应移动选中并打开抽屉").toBeVisible();

    await page.keyboard.press("a");
    await expect.poll(async () => pending(api, ids), { message: "A 应接受当前一条" }).toBe(1);
    await expect(tid(page, "review-drawer"), "接受后抽屉应停在下一条").toBeVisible();

    await page.keyboard.press("s");
    await expect.poll(async () => pending(api, ids), { message: "S 应跳过当前一条" }).toBe(0);
  } finally {
    await dropLibrary(api, libId);
  }
});

test("[OL-30:mobile-action-bar] 复核页动作栏 390 可见、1280 隐藏", async ({ page, api }) => {
  const { libId } = await scanLibrary(api, 1);
  try {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto("/review");
    await expect(tid(page, "app-shell")).toBeVisible();
    await expect(tid(page, "mobile-action-bar"), "≤900px 应渲染固定动作栏").toBeVisible();
    await expect(tid(page, "mbar-accept"), "动作栏要能接受当前一条").toBeVisible();

    await page.setViewportSize({ width: 1280, height: 800 });
    await expect(tid(page, "mobile-action-bar"), "桌面档应隐藏动作栏").toBeHidden();
  } finally {
    await dropLibrary(api, libId);
  }
});
