/**
 * #854 / 父单 #1 故事 18：「只接受高置信度字段」必须按**逐字段**置信度筛。
 *
 * 这条 spec 不依赖真实服务端：整页与全部 `/api/**` 都由 page.route 打桩，
 * 只用一次性静态预览（BASE 指向 vite preview）。它钉的是**用户可见行为**——
 * 点击那个按钮后，`POST /api/patches` 里到底带了哪几个字段、有没有把
 * 还没处理的低置信字段从待确认队列里抹掉（mark-accepted）。
 */
import { test, expect } from "playwright/test";
import type { Page } from "playwright";

const TRACK_ID = 7;

type Proposal = {
  field: string;
  from: string | null;
  to: string;
};

function payloadFor(
  proposals: Proposal[],
  fieldConfidence: Record<string, number | null>,
) {
  return {
    items: [
      {
        track_id: TRACK_ID,
        score: 0.92,
        margin: 0.21,
        field_confidence: fieldConfidence,
        current: { title: "晚风", artist: "顾云舟", album: "旧时光" },
        proposals,
      },
    ],
    total: 1,
  };
}

const fourFields: Proposal[] = [
  { field: "title", from: "晚风", to: "晚风 (Live)" },
  { field: "artist", from: "顾云舟", to: "Gu Yunzhou" },
  { field: "album", from: "旧时光", to: "旧时光 (Deluxe)" },
  { field: "year", from: null, to: "2003" },
];

const trackDetail = {
  track: {
    id: TRACK_ID,
    rel_path: "m/晚风.flac",
    html: "",
    duration_sec: 269,
    library_id: 1,
    pending_write: false,
  },
  tags: {
    title: "晚风",
    artist: "顾云舟",
    album: "旧时光",
    album_artist: null,
    year: null,
    track_no: 1,
    disc_no: 1,
    genre: null,
    composer: null,
  },
};

/** 打桩整页需要的接口，返回这次点击写出去的 patch 体与 mark-accepted 次数。 */
async function stub(page: Page, proposals: ReturnType<typeof payloadFor>) {
  const patchBodies: { changes: { field: string }[] }[] = [];
  const state = { markAccepted: 0 };
  await page.route("**/api/**", async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/patches") {
      patchBodies.push(req.postDataJSON());
      return json({ outcome: "written", skipped: [], written: 2 });
    }
    if (path === "/api/scrape/mark-accepted") {
      state.markAccepted += 1;
      return json({ ok: true });
    }
    if (path === "/api/me") return json({ ok: true });
    if (path === "/api/libraries") return json([]);
    if (path === "/api/notifications") return json({ items: [] });
    if (path === "/api/scrape/proposals") return json(proposals);
    if (path === `/api/tracks/${TRACK_ID}`) return json(trackDetail);
    if (path === "/api/locks") return json({ items: [] });
    if (path.endsWith("/field-sources")) return json({ track_id: TRACK_ID, items: [] });
    if (path.endsWith("/ops")) return json({ items: [] });
    return json({ items: [], total: 0 });
  });
  return { patchBodies, state };
}

test("[OL-18:field-conf] #854 只写逐字段置信度 ≥90% 的字段，低置信字段留在待确认", async ({
  browser,
  baseURL,
}) => {
  const ctx = await browser.newContext({
    baseURL,
    locale: "zh-CN",
    viewport: { width: 1280, height: 800 },
  });
  const page = await ctx.newPage();
  try {
    // 一条整分很高、但专辑字段只有 0.42 的建议：正是旧行为会把专辑一起写掉的形状。
    const stubState = await stub(
      page,
      payloadFor(fourFields, { title: 0.98, artist: 0.97, album: 0.42, year: null }),
    );

    await page.goto(`/track/${TRACK_ID}`);
    const acceptHigh = page.getByTestId("track-accept-high");
    await expect(acceptHigh).toBeVisible();
    await expect(acceptHigh).toBeEnabled();
    // 状态提示在手动编辑面板里（track-msg），先摊开再点，才能读到提示文案
    await page.getByTestId("track-edit-toggle").click();

    await acceptHigh.click();

    // 先等提示落地（它的出现晚于 patch 与可能的 mark-accepted），
    // 再断言「部分接受没有标 accepted」才有意义——否则是竞态断言。
    const msg = page.getByTestId("track-msg");
    await expect(msg).toContainText("已接受 2 个高置信度字段");
    await expect(msg).toContainText("其余 2 条置信度不足");
    await expect.poll(() => stubState.patchBodies.length, { timeout: 15_000 }).toBe(1);
    const fields = stubState.patchBodies[0].changes.map((c) => c.field).sort();
    expect(fields, "只有 title/artist 过 90% 门槛").toEqual(["artist", "title"]);
    expect(stubState.state.markAccepted, "部分接受不得标 accepted，否则其余建议会被抹掉").toBe(0);
  } finally {
    await ctx.close();
  }
});

test("[OL-18:field-conf-all] #854 全部字段 ≥90% 时与旧行为一致：全部写入并标记已接受", async ({
  browser,
  baseURL,
}) => {
  const ctx = await browser.newContext({
    baseURL,
    locale: "zh-CN",
    viewport: { width: 1280, height: 800 },
  });
  const page = await ctx.newPage();
  try {
    const stubState = await stub(
      page,
      payloadFor(fourFields, { title: 0.98, artist: 0.97, album: 0.95, year: 0.91 }),
    );

    await page.goto(`/track/${TRACK_ID}`);
    const acceptHigh = page.getByTestId("track-accept-high");
    await expect(acceptHigh).toBeVisible();
    await expect(acceptHigh).toBeEnabled();
    await page.getByTestId("track-edit-toggle").click();

    await acceptHigh.click();

    const msg = page.getByTestId("track-msg");
    await expect(msg).toContainText("已接受 4 个字段");
    await expect.poll(() => stubState.patchBodies.length, { timeout: 15_000 }).toBe(1);
    const fields = stubState.patchBodies[0].changes.map((c) => c.field).sort();
    expect(fields).toEqual(["album", "artist", "title", "year"]);
    expect(stubState.state.markAccepted, "全量接受仍要标记 accepted").toBe(1);
  } finally {
    await ctx.close();
  }
});
