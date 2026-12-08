import test from "node:test";
import assert from "node:assert/strict";
import { recognizedAtText } from "../src/features/track/recognizedAt.ts";

/**
 * #842：曲目详情页「识别时间」的展示口径。
 *
 * 这里只钉「格式与缺值」两件事——时间戳来自后端 `scrape_proposal.updated_at`，
 * 换算成本地时间后按 `MM-DD HH:mm` 输出；缺值必须返回 null（界面继续显示 —），
 * 不能渲染成 1970 年或 `Invalid Date`。
 */
test("epoch seconds render as zero-padded MM-DD HH:mm in local time", () => {
  const sec = 1_760_000_000;
  const d = new Date(sec * 1000);
  const pad = (n) => String(n).padStart(2, "0");
  const expected = `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  assert.equal(recognizedAtText(sec), expected);
  assert.match(recognizedAtText(sec), /^\d{2}-\d{2} \d{2}:\d{2}$/);
});

test("missing or unusable timestamps return null instead of a fake date", () => {
  assert.equal(recognizedAtText(null), null);
  assert.equal(recognizedAtText(undefined), null);
  assert.equal(recognizedAtText(0), null);
  assert.equal(recognizedAtText(-1), null);
  assert.equal(recognizedAtText(Number.NaN), null);
  assert.equal(recognizedAtText(Number.POSITIVE_INFINITY), null);
});
