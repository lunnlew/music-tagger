import test from "node:test";
import assert from "node:assert/strict";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { AuditTodoList, fieldLabel } from "../src/features/settings/AuditTodoList.ts";

/**
 * #9 AC2 / #736 R2：熔断期间机器只出建议、**没有写盘**（PR #735）。
 *
 * 抽检待办里，用户判「对了 / 错了」时必须看得出两件事：
 * ① 这一条只是建议、机器没写盘（徽标）；
 * ② 机器到底建议改成什么（建议值）。
 *
 * 断言的是**页面渲染出来的东西**：徽标在不在、建议值在不在、写盘样本有没有被
 * 误标成建议。没有这层断言，「建议和写入分得清」就只是肉眼看的事。
 */

/** identity t + `{n}` 插值：中文是源语言，断言看到的 key 就是渲染文案。 */
const t = (key, vars) => {
  let out = key;
  if (vars) for (const [k, v] of Object.entries(vars)) out = out.split(`{${k}}`).join(String(v));
  return out;
};

const item = (over = {}) => ({
  track_id: 1,
  version_id: 9,
  origin: "policy|musicbrainz|ge0.99|mp3",
  created_at: 0,
  title: "旧标题",
  artist: "歌手",
  album: "碟",
  rel_path: "a.mp3",
  suggestion: false,
  suggested: [],
  ...over,
});

const render = (items) =>
  renderToStaticMarkup(
    createElement(AuditTodoList, { items, judging: null, onJudge: () => {}, t }),
  );

test("写盘样本不带「建议待判」徽标（真的写进库里了，不是建议）", () => {
  const html = render([item()]);
  assert.match(html, /data-testid="audit-todo-item"/);
  assert.match(html, /data-kind="write"/);
  assert.doesNotMatch(html, /audit-suggestion-badge/);
  assert.doesNotMatch(html, /建议待判/);
});

test("建议样本带「建议待判」徽标，并标成 suggestion", () => {
  const html = render([
    item({ version_id: null, origin: "suggest|musicbrainz|ge0.99|mp3", suggestion: true }),
  ]);
  assert.match(html, /data-kind="suggestion"/);
  assert.match(
    html,
    /data-testid="audit-suggestion-badge"[^>]*>建议待判</,
    "用户必须一眼看出这一条只是建议、机器没写盘",
  );
});

test("建议样本带上机器建议改成什么（字段名用人话，不铺机器码）", () => {
  const html = render([
    item({
      version_id: null,
      suggestion: true,
      suggested: [
        { field: "title", to: "新标题" },
        { field: "album", to: "新碟" },
      ],
    }),
  ]);
  assert.match(html, /data-testid="audit-suggestion-values"/);
  assert.match(html, /标题 → 新标题/, "标题要显示成「标题」而不是 title");
  assert.match(html, /专辑 → 新碟/);
  assert.doesNotMatch(html, /title → 新标题/, "不要把提案的机器字段名铺给用户");
});

test("读不到建议值时不渲染建议值行，但徽标还在（不知道就说不知道）", () => {
  const html = render([item({ version_id: null, suggestion: true, suggested: [] })]);
  assert.doesNotMatch(html, /audit-suggestion-values/);
  assert.match(html, /audit-suggestion-badge/, "徽标只说「这是建议」，不编建议值");
});

test("写盘样本即使带着建议值也不渲染建议值行", () => {
  const html = render([item({ suggested: [{ field: "title", to: "新标题" }] })]);
  assert.doesNotMatch(html, /audit-suggestion-values/);
});

test("判定按钮照旧在（对了 / 错了）", () => {
  const html = render([item()]);
  assert.match(html, />对了</);
  assert.match(html, />错了</);
});

test("未知字段名原样显示（后端加维度时界面不留空）", () => {
  assert.equal(fieldLabel("title", t), "标题");
  assert.equal(fieldLabel("artist", t), "艺术家");
  assert.equal(fieldLabel("album", t), "专辑");
  assert.equal(fieldLabel("year", t), "年份");
  assert.equal(fieldLabel("track", t), "曲目");
  assert.equal(fieldLabel("genre", t), "流派");
  assert.equal(fieldLabel("whatever", t), "whatever");
});
