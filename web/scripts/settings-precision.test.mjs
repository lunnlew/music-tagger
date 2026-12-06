import test from "node:test";
import assert from "node:assert/strict";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import {
  PrecisionBreakdown,
  bandLabel,
  formatLowerBound,
  kindLabel,
  precisionRows,
} from "../src/features/settings/PrecisionBreakdown.ts";

/**
 * #10 AC3：设置页要能回答「哪个源、哪一档在失准」。
 *
 * 后端 `GET /api/automation/state` 回两个数组：`breakdown`（全量分档）和
 * `degraded`（服务端判定的已降级档）。这里断言的是**页面渲染出来的东西**：
 * 一档一行、降级档有徽标与汇总、阈值不在客户端复算（客户端只认 `degraded`）。
 */

const bucket = (source, band, file_kind, samples, correct, lb) => ({
  source,
  band,
  file_kind,
  samples,
  correct,
  lb,
});

/** identity t + `{n}` 插值：中文是源语言，断言看到的 key 就是渲染文案。 */
const t = (key, vars) => {
  let out = key;
  if (vars) for (const [k, v] of Object.entries(vars)) out = out.split(`{${k}}`).join(String(v));
  return out;
};

const render = (rows) => renderToStaticMarkup(createElement(PrecisionBreakdown, { rows, t }));

test("已降级按 (源, 档, 类型) 整体匹配，同一源的其它档不受影响", () => {
  const breakdown = [
    bucket("musicbrainz", "lt0.90", "flac", 40, 10, 0.14),
    bucket("musicbrainz", "ge0.99", "flac", 900, 899, 0.994),
  ];
  const degraded = [bucket("musicbrainz", "lt0.90", "flac", 40, 10, 0.14)];
  const rows = precisionRows(breakdown, degraded);
  assert.deepEqual(
    rows.map((r) => [r.key, r.degraded]),
    [
      ["musicbrainz|lt0.90|flac", true],
      ["musicbrainz|ge0.99|flac", false],
    ],
    "只有失准的那一档被标成已降级；同源的健康档仍是正常",
  );
  assert.deepEqual(rows.map((r) => [r.samples, r.correct, r.lb]), [
    [40, 10, 0.14],
    [900, 899, 0.994],
  ]);
});

test("降级档即使不在 breakdown 里也要显示（不能因为缺明细就消失）", () => {
  const rows = precisionRows(
    [bucket("qq", "ge0.99", "mp3", 100, 99, 0.97)],
    [bucket("discogs", "0.95-0.99", "other", 35, 20, 0.4)],
  );
  assert.deepEqual(
    rows.map((r) => r.key),
    ["discogs|0.95-0.99|other", "qq|ge0.99|mp3"],
    "降级档排最前面，且没有因为 breakdown 缺它而被丢掉",
  );
  assert.equal(rows[0].degraded, true);
});

test("排序：已降级优先，其次样本多的在前，最后按源/档/类型稳定", () => {
  const rows = precisionRows(
    [
      bucket("b", "ge0.99", "mp3", 5, 5, 1),
      bucket("a", "ge0.99", "mp3", 5, 5, 1),
      bucket("c", "lt0.90", "flac", 30, 3, 0.2),
      bucket("d", "ge0.99", "flac", 300, 299, 0.99),
    ],
    [bucket("c", "lt0.90", "flac", 30, 3, 0.2)],
  );
  assert.deepEqual(
    rows.map((r) => r.key),
    ["c|lt0.90|flac", "d|ge0.99|flac", "a|ge0.99|mp3", "b|ge0.99|mp3"],
  );
});

test("渲染：一档一行，带上源/档/类型/样本/正确数/下界", () => {
  const html = render(
    precisionRows([bucket("musicbrainz", "lt0.90", "flac", 40, 12, 0.187)], []),
  );
  assert.match(html, /data-testid="precision-row"/, "每档一行");
  assert.match(html, /data-stratum="musicbrainz\|lt0\.90\|flac"/, "行上有可定位的分档键");
  assert.match(html, /musicbrainz/);
  assert.match(html, /&lt; 90%/, "置信度档显示成人读得懂的区间，而不是 lt0.90");
  assert.match(html, /FLAC/, "文件类型显示成大写扩展名");
  assert.match(html, />40</, "样本数");
  assert.match(html, />12\/40</, "正确数/样本数");
  assert.match(html, />0\.19</, "Wilson 下界保留两位小数");
  assert.doesNotMatch(html, /<td>lt0\.90<\/td>/, "不要把后端机器码当文案铺给用户");
});

test("渲染：已降级档带徽标，并有「已降级 N 档」汇总", () => {
  const html = render(
    precisionRows(
      [bucket("musicbrainz", "lt0.90", "flac", 40, 10, 0.14), bucket("qq", "ge0.99", "mp3", 200, 199, 0.97)],
      [bucket("musicbrainz", "lt0.90", "flac", 40, 10, 0.14)],
    ),
  );
  assert.match(html, /data-state="degraded"/);
  assert.match(html, /data-testid="precision-degraded-badge"[^>]*>已降级</);
  assert.match(html, /data-testid="precision-degraded-summary"/);
  assert.match(html, /已降级 1 档：这些档的自动写入已改为待复核建议/, "汇总要说清降级的后果，且用正名「待复核」（#494）");
  assert.equal((html.match(/data-state="degraded"/g) ?? []).length, 1, "只有一档被降级");
});

test("没有任何档降级时不渲染降级汇总（避免每次都吓人一跳）", () => {
  const html = render(precisionRows([bucket("qq", "ge0.99", "mp3", 200, 199, 0.97)], []));
  assert.doesNotMatch(html, /precision-degraded-summary/);
  assert.match(html, />正常</, "健康档的状态列写「正常」");
});

test("没有分档样本时给一句空态说明，不渲染空表", () => {
  const html = render(precisionRows([], []));
  assert.match(html, /data-testid="precision-empty"/);
  assert.match(html, /还没有分档样本/);
  assert.doesNotMatch(html, /<table/);
});

test("下界缺失显示破折号，不显示 0（0 会被读成「精度为零」）", () => {
  assert.equal(formatLowerBound(null), "—");
  assert.equal(formatLowerBound(0.0945), "0.09");
  assert.equal(formatLowerBound(0.817), "0.82");
  const html = render(precisionRows([bucket("discogs", "0.90-0.95", "other", 0, 0, null)], []));
  assert.match(html, /<td>—<\/td>/);
});

test("未知的档位/文件类型代码原样显示（后端加档不该让界面留空）", () => {
  assert.equal(bandLabel("ge0.995"), "ge0.995");
  assert.equal(kindLabel("aiff"), "aiff");
  assert.equal(bandLabel("0.95-0.99"), "95%–99%");
  assert.equal(kindLabel("mp3"), "MP3");
});
