import test from "node:test";
import assert from "node:assert/strict";
import {
  BRAND,
  pageNameForPath,
  titleForPath,
} from "../src/lib/titleForPath.ts";

/**
 * #486 验收 3：document.title 随路由变化。
 *
 * 断言来源是设计稿 <title> 的格式（design/music-shelf-ui/library.html:
 * 「曲库 · 音橱 Music Shelf」）与 routes.tsx 的页面名，不是「跑一遍看输出」。
 */

const KNOWN = [
  ["/", "曲库"],
  ["/login", "登录"],
  ["/onboarding", "添加音乐库"],
  ["/library", "曲库"],
  ["/match", "匹配"],
  ["/review", "复核"],
  ["/encoding", "编码修复"],
  ["/organize", "整理归档"],
  ["/history", "历史版本"],
  ["/jobs", "任务中心"],
  ["/import", "导入"],
  ["/import/map", "列映射"],
  ["/export", "导出"],
  ["/locks", "锁管理"],
  ["/duplicates", "重复文件"],
  ["/trash", "回收区"],
  ["/settings", "通用设置"],
  ["/settings-automation", "自动化设置"],
  ["/settings-sources", "数据源设置"],
  ["/settings-library", "库与根"],
  ["/settings-tuning", "调优设置"],
  ["/logs", "日志"],
  ["/gaps", "缺口"],
];

test("静态路由映射到页面名与设计稿一致的 title", () => {
  for (const [path, name] of KNOWN) {
    assert.equal(pageNameForPath(path), name, `${path} 的页面名`);
    assert.equal(titleForPath(path), `${name} · ${BRAND}`, `${path} 的 document.title`);
  }
});

test("动态路由：/track/:id 与旧 /plugins/:id 重定向也有页面名", () => {
  assert.equal(pageNameForPath("/track/42"), "编辑曲目");
  assert.equal(titleForPath("/track/42"), `编辑曲目 · ${BRAND}`);
  assert.equal(pageNameForPath("/plugins/musicbrainz"), "插件");
  assert.equal(titleForPath("/plugins/musicbrainz"), `插件 · ${BRAND}`);
});

test("尾斜杠与查询串不影响映射", () => {
  assert.equal(titleForPath("/library/"), `曲库 · ${BRAND}`);
  assert.equal(titleForPath("/jobs?status=running"), `任务中心 · ${BRAND}`);
  assert.equal(titleForPath("/settings-sources#top"), `数据源设置 · ${BRAND}`);
  assert.equal(titleForPath("/"), `曲库 · ${BRAND}`);
});

test("未知路由回落到品牌名，且不拼出空标题", () => {
  assert.equal(titleForPath("/not-a-page"), BRAND);
  assert.equal(titleForPath("/track/1/extra"), BRAND);
  assert.equal(titleForPath(""), `曲库 · ${BRAND}`);
  assert.ok(BRAND.trim().length > 0);
});

test("调用方可以注入翻译函数（英文界面）", () => {
  const en = (key) => ({ 曲库: "Library", 任务中心: "Jobs" })[key] ?? key;
  assert.equal(titleForPath("/library", en), `Library · ${BRAND}`);
  assert.equal(titleForPath("/jobs", en), `Jobs · ${BRAND}`);
  // 未翻译的页面名保持原文，不出现 undefined / 空段
  assert.equal(titleForPath("/logs", en), `日志 · ${BRAND}`);
});

test("已知路由的标题互不相同（document.title 真的随页面变化）", () => {
  // "/" 会重定向到 /library，两者同名是预期；其余页面标题必须互不相同。
  const paths = KNOWN.map(([path]) => path).filter((path) => path !== "/");
  const titles = paths.map((path) => titleForPath(path));
  assert.equal(new Set(titles).size, paths.length, `标题重复：${titles.join(" / ")}`);
  for (const [path, name] of KNOWN) {
    assert.ok(titleForPath(path).includes(name), `${path} 的标题应包含「${name}」`);
  }
});
