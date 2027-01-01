/**
 * #864（父单 #1 用户故事 27 / spec §9）：专辑聚合的组头要一次给出
 * 「N 首 / M 条建议 / 最高风险」，用户不必逐行扫完就能决定要不要一次接受整张。
 *
 * oracle 是**组头文案**：M = 组内建议字段条数之和；风险取组内最大（不是平均）；
 * 全组都没有 `risk`（旧 payload）⇒ 不渲染风险，也不留「最高风险 —」占位。
 * 队列数据打桩（本机没有外部源，真实 proposals 要靠 MB 源才会生成）。
 */
import { test, expect } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";

type QueueItem = {
  track_id: number;
  score: number | null;
  ambiguous: boolean;
  top_score: number | null;
  second_score: number | null;
  risk?: number;
  priority: string;
  album_key: string | null;
  reason: string | null;
  current: { title: string; artist: string; album: string };
  proposals: { field: string; from: string | null; to: string; source?: string; script_only?: boolean }[];
};

/** 一条待复核建议；`risk` 不传 = 旧 payload 里没有这个键。 */
const item = (trackId: number, albumKey: string, album: string, risk?: number): QueueItem => ({
  track_id: trackId,
  score: 62,
  ambiguous: false,
  top_score: 68,
  second_score: 60,
  ...(risk === undefined ? {} : { risk }),
  priority: "P2",
  album_key: albumKey,
  reason: null,
  current: { title: `Old ${trackId}`, artist: "E2E Artist", album },
  proposals: [{ field: "title", from: null, to: `New ${trackId}`, source: "MusicBrainz", script_only: false }],
});

test("[OL-11:review-group-headline] 专辑组头显示建议条数与组内最高风险；旧 payload 不显示风险", async ({
  page,
}) => {
  // 第一组三首：风险 0.20 / 0.62 / 0.35 ⇒ 组头必须报 62（最大值，不是平均 39）
  // 第二组两首：都没有 risk 键 ⇒ 只显示「2 条建议」，没有风险段
  const items = [
    item(911, "k-a", "旧时光", 0.2),
    item(912, "k-a", "旧时光", 0.62),
    item(913, "k-a", "旧时光", 0.35),
    item(921, "k-b", "九月桂"),
    item(922, "k-b", "九月桂"),
  ];
  await page.route("**/api/scrape/proposals*", (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ items, total: items.length, limit: 500, offset: 0, has_more: false }),
    }),
  );

  await page.goto("/review");
  await expectShell(page);
  await expect(tid(page, "review-row-911")).toBeVisible();

  // 整段文本，不留子串余地：单条建议 3 首 ⇒ 3 条建议；最高风险取 0.62 的整数百分比
  await expect(tid(page, "review-group-headline-911")).toHaveText("3 条建议 · 最高风险 62");
  // 旧 payload：有建议条数，但没有风险段（既不能显示 0，也不能显示占位）
  await expect(tid(page, "review-group-headline-921")).toHaveText("2 条建议");
  await expect(tid(page, "review-group-headline-921")).not.toContainText("最高风险");
});
