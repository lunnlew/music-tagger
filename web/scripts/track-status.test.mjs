import test from "node:test";
import assert from "node:assert/strict";
import { rowStatus } from "../src/features/library/trackStatus.ts";

const t = (scrape_status, title = "晚风", artist = "顾云舟") => ({
  scrape_status,
  title,
  artist,
});

test("real scrape status wins over title/artist inference", () => {
  assert.equal(rowStatus(t("pending")), "pending");
  assert.equal(rowStatus(t("applying")), "pending");
  assert.equal(rowStatus(t("failed")), "failed");
  assert.equal(rowStatus(t("accepted")), "matched");
  assert.equal(rowStatus(t("noop")), "matched");
});

test("no proposal falls back to title/artist inference", () => {
  assert.equal(rowStatus(t(null)), "matched");
  assert.equal(rowStatus(t(null, null, null)), "none");
  assert.equal(rowStatus(t(undefined, "晚风", null)), "none");
});

test("dismissed is not reported as matched without labels", () => {
  assert.equal(rowStatus(t("dismissed", null, null)), "none");
  assert.equal(rowStatus(t("dismissed")), "matched");
});
