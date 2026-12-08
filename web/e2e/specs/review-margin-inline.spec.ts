/**
 * #850（父单 #1 用户故事 17）：待确认行要能看见「第一名比第二名强多少」。
 *
 * oracle 是**行内文案**：`margin` 有数值 ⇒ 状态行出现「分差 0.12」；
 * `null` 或旧 payload 里干脆没有这个键 ⇒ 不渲染、也不留「分差 —」占位。
 * 队列数据打桩（本机没有外部源，真实 proposals 要靠 MB 源才会生成）。
 */
import { test, expect } from "../fixtures";
import { tid, expectShell } from "../helpers/selectors";

type QueueItem = {
  track_id: number;
  score: number | null;
  margin?: number | null;
  ambiguous: boolean;
  top_score: number | null;
  second_score: number | null;
  risk: number;
  priority: string;
  album_key: string | null;
  reason: string | null;
  current: { title: string; artist: string; album: string };
  proposals: { field: string; from: string | null; to: string; source?: string; script_only?: boolean }[];
};

/** 一条待复核建议；`margin` 传 null / 不传都用来代表「不知道分差」。 */
const item = (trackId: number, margin?: number | null): QueueItem => ({
  track_id: trackId,
  score: 62,
  ...(margin === undefined ? {} : { margin }),
  ambiguous: false,
  top_score: margin === undefined ? null : 68,
  second_score: margin === undefined || margin === null ? null : 68 - margin,
  risk: 20,
  priority: "P2",
  album_key: null,
  reason: null,
  current: { title: `Old ${trackId}`, artist: "E2E Artist", album: "E2E Album" },
  proposals: [{ field: "title", from: null, to: `New ${trackId}`, source: "MusicBrainz", script_only: false }],
});

test("[OL-13:review-margin-inline] 待确认行显示候选分差（两位小数）；null/旧 payload 不显示", async ({
  page,
}) => {
  // 911：正常分差（0.12 ⇒ 两位小数原样）；914：同分（margin=0 是合法数值，不能当「没有分差」）；
  // 912：null；913：旧 payload 没有 margin 键
  const items = [item(911, 0.12), item(914, 0), item(912, null), item(913)];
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

  const badge = tid(page, "review-row-911").getByTestId("rv-margin-value");
  // 整段文本，不留子串余地：toContainText("分差 0.12") 连 "分差 0.120" 也会绿。
  await expect(badge).toHaveText(" · 分差 0.12");
  // 挂点挂在行内（抽屉不打开也能看见）：有值的两行各一个，null / 缺键的行没有
  await expect(tid(page, "rv-margin-value")).toHaveCount(2);
  // margin=0（同分）是合法数值 ⇒ 必须显示 0.00，不能把它当「没有分差」吞掉
  await expect(tid(page, "review-row-914")).toContainText("分差 0.00");

  // 不知道分差时不渲染：既没有占位，也没有空徽标
  await expect(tid(page, "review-row-912")).not.toContainText("分差");
  await expect(tid(page, "review-row-913")).not.toContainText("分差");
});
