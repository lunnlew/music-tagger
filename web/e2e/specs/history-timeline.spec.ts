/**
 * #875 全库写入时间线（父单 #1 切片）。
 *
 * 历史页没有 `?track=` 时，设计稿是「共 198 条记录」的全库时间线；实现前这一屏只有空状态。
 * 这里验两件事：
 *   1. 默认视图列出全库最近写入，点一条进入该曲目的版本链（不是死链，也不是只换 URL）；
 *   2. 时间线请求失败时给错误态 + 重试，不把「没拿到」显示成「没有记录」。
 *
 * 数据用 `page.route` 打桩：本机的 e2e server 是 release 二进制，覆盖不到本切片新加的
 * `GET /api/versions`（后端行为由 `crates/mt-server/src/routes/history.rs` 的用例钉住）。
 * 断言只用 testid + 用户动作 + 响应里的数值，不读源码文本（testing.md §1）。
 */
import { test, expect } from "../fixtures";
import { expectShell, tid } from "../helpers/selectors";

const VERSION_ID = 901;
const TRACK_ID = 77;
const CREATED_AT = Math.floor(Date.now() / 1000);

const timelinePayload = {
  items: [
    {
      version_id: VERSION_ID,
      track_id: TRACK_ID,
      created_at: CREATED_AT,
      title: "晚风",
      artist: "顾云舟",
      actor: "scrape",
      reason: "api-patch",
    },
  ],
  // 设计稿的「共 198 条」：总数来自接口的 total，不是当前页条数。
  total: 198,
  limit: 50,
  offset: 0,
};

const versionChainPayload = {
  items: [
    {
      id: VERSION_ID,
      commit_id: 1,
      tags_hash: "h",
      tags: { title: "晚风", artist: "顾云舟" },
      created_at: CREATED_AT,
      decision: { origin: "scrape" },
    },
  ],
};

test.describe("#875 全库写入时间线 [OL-38]", () => {
  test("[OL-38:history-timeline] 无曲目参数时列出全库最近写入，点一条进该曲目版本链", async ({ page }) => {
    await page.route("**/api/versions*", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(timelinePayload) }),
    );
    await page.route(`**/api/tracks/${TRACK_ID}/versions`, (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(versionChainPayload) }),
    );

    await page.goto("/history");
    await expectShell(page);

    // 默认视图 = 全库时间线（不是空状态），计数来自 /api/versions 的 total。
    await expect(tid(page, "history-timeline"), "历史页默认应显示全库写入时间线").toBeVisible();
    await expect(tid(page, "history-timeline-count"), "计数应取接口 total，不是当前页条数").toHaveText("198");

    // 这一条必须是真的：标题来自接口，行 id 就是版本 id。
    const row = tid(page, `history-timeline-row-${VERSION_ID}`);
    await expect(row, "接口里的版本应出现在时间线里").toBeVisible();
    await expect(row).toContainText("晚风");

    // 计数是全库总数、列表只取最近一页（后端上限 200）：对不上时必须明说。
    await expect(tid(page, "history-timeline-truncated"), "总数大于本页时要注明只显示最近几条").toBeVisible();
    await expect(tid(page, "history-timeline-truncated")).toContainText("198");

    // 点一条 → 进入该曲目的版本链（有版本行，不是只换了 URL）。
    await row.click();
    await expect(page, "点时间线一条应进该曲目的版本链").toHaveURL(
      new RegExp(`/history\\?track=${TRACK_ID}`),
    );
    await expect(tid(page, `history-version-${VERSION_ID}`), "版本链里应有这条记录").toBeVisible();
    await expect(tid(page, "history-count")).toHaveText("1");
  });

  test("[OL-38:history-timeline-error] 时间线请求失败时给错误态与重试；重试后恢复，不显示成空状态", async ({ page }) => {
    // 只打桩时间线接口：默认视图请求失败，页面必须说「没拿到」，而不是「没有记录」。
    let fail = true;
    await page.route("**/api/versions*", (route) =>
      route.fulfill(
        fail
          ? { status: 503, contentType: "application/json", body: JSON.stringify({ error: "down" }) }
          : { status: 200, contentType: "application/json", body: JSON.stringify(timelinePayload) },
      ),
    );
    await page.goto("/history");
    await expectShell(page);

    await expect(tid(page, "history-timeline-error"), "失败时应显示错误态").toBeVisible();
    await expect(tid(page, "history-timeline-error-retry"), "错误态要有重试出口").toBeVisible();
    await expect(tid(page, "history-empty"), "失败不能显示成「还没有版本记录」").toHaveCount(0);

    // 重试必须真的再发请求并恢复列表（反例：把 onRetry 换成空函数时这条会红）。
    fail = false;
    await tid(page, "history-timeline-error-retry").click();
    await expect(tid(page, "history-timeline"), "点重试后应恢复时间线").toBeVisible();
    await expect(tid(page, `history-timeline-row-${VERSION_ID}`)).toBeVisible();
    await expect(tid(page, "history-timeline-error")).toHaveCount(0);
  });
});
