import test from "node:test";
import assert from "node:assert/strict";

import {
  DUP_KIND_ORDER,
  buildBuckets,
  canRestoreIgnored,
  diffMembers,
  filterGroups,
  formatBytes,
  groupLabel,
  ignoredEntryVisible,
  keepMember,
  keysToIgnore,
  parseIgnoredKey,
  reclaimableBytes,
  shortFingerprint,
} from "../src/features/library/duplicates.ts";

/**
 * #491 验收 1/2：重复文件控制台。
 *
 * 症状是「重复页只是个扁平列表」：`/api/duplicates` 早就返回三档分组与组内成员，
 * 但 `/duplicates` 直接重定向到 `/library?smart=duplicate`，用户看不出
 * 哪几首是一组、差在哪、该留哪个，也没有地方标记「这两首不是重复」。
 *
 * 这些用例钉的是**用户能看到的四件事**：分档、建议保留、可回收体积、组内差异。
 * 断言走纯函数，不挂 React（仓库没有组件测试框架）。
 */

const m = (over = {}) => ({
  track_id: 1,
  rel_path: "a/b.flac",
  file_size: 1024,
  title: "晴天",
  artist: "周杰伦",
  format: "flac",
  lossless: true,
  ...over,
});

const g = (over = {}) => ({
  key: "exact:1,2",
  count: 2,
  total_bytes: 3 * 1024 * 1024,
  paths: ["lossless/晴天.flac", "mp3/晴天.mp3"],
  track_ids: [1, 2],
  members: [
    m({ track_id: 1, rel_path: "lossless/晴天.flac", file_size: 3 * 1024 * 1024 }),
    m({
      track_id: 2,
      rel_path: "mp3/晴天.mp3",
      file_size: 1024 * 1024,
      format: "mp3",
      lossless: false,
    }),
  ],
  suggested_keep_track_id: 1,
  title: "晴天",
  artist: "周杰伦",
  ...over,
});

test("#491 三档口径固定从强到弱：确定重复 → 同一录音 → 疑似重复", () => {
  assert.deepEqual([...DUP_KIND_ORDER], ["exact", "acoustic", "meta"]);

  const buckets = buildBuckets({
    exact: [g({ key: "exact:1,2" })],
    acoustic: [],
    groups: [g({ key: "meta:3,4", count: 2, members: [], track_ids: [3, 4], paths: [] })],
  });
  assert.deepEqual(
    buckets.map((b) => b.kind),
    ["exact", "acoustic", "meta"],
    "档位顺序是契约：弱档不能排在强档前面",
  );
  assert.deepEqual(
    buckets.map((b) => b.groups.length),
    [1, 0, 1],
    "空档也要返回，界面才能说「这一档没有」",
  );
});

test("#491 每档的曲目数与可回收体积按组累加，不是简单求和 total_bytes", () => {
  const buckets = buildBuckets({
    exact: [g({ key: "exact:1,2" })],
    acoustic: [g({ key: "acoustic:5,6", count: 2 })],
    groups: null,
  });
  const exact = buckets.find((b) => b.kind === "exact");
  assert.equal(exact.tracks, 2);
  assert.equal(
    exact.reclaimable,
    1024 * 1024,
    "可回收 = 除建议保留那条以外的体积；不是 total_bytes（3 MB）",
  );
});

test("#491 建议保留取后端给的 suggested_keep_track_id，缺什么都不崩", () => {
  const keep = keepMember(g());
  assert.equal(keep?.track_id, 1);
  assert.equal(keep?.lossless, true, "建议保留的是无损那条");

  // 后端没给建议：退回第一条（不猜），也不能返回 undefined 让界面崩
  const noSuggestion = g({ suggested_keep_track_id: null });
  assert.equal(keepMember(noSuggestion)?.track_id, 1);

  // 建议指向一个不在成员里的 id（数据陈旧）：同样退回第一条
  const stale = g({ suggested_keep_track_id: 999 });
  assert.equal(keepMember(stale)?.track_id, 1);

  assert.equal(keepMember(g({ members: [] })), undefined, "空组没有可保留项");

  assert.equal(reclaimableBytes(g({ members: [] })), 0, "空组可回收为 0");
});

test("#491 体积格式化：B 不带小数，KB/MB/GB 保留一位", () => {
  assert.equal(formatBytes(0), "0 B");
  assert.equal(formatBytes(-5), "0 B", "负数不该显示成负体积");
  assert.equal(formatBytes(Number.NaN), "0 B");
  assert.equal(formatBytes(512), "512 B");
  assert.equal(formatBytes(1024), "1.0 KB");
  assert.equal(formatBytes(3 * 1024 * 1024), "3.0 MB");
  assert.equal(formatBytes(1024 * 1024 * 1024 * 2.5), "2.5 GB");
});

test("#491 组标签优先「标题 · 艺术家」，退化到文件名", () => {
  assert.equal(groupLabel(g()), "晴天 · 周杰伦");
  assert.equal(groupLabel(g({ artist: "" })), "晴天");
  assert.equal(
    groupLabel(g({ title: "", artist: "", paths: ["x/以父之名.flac"] })),
    "以父之名.flac",
    "没有标签时要退回文件名，不能显示空标题",
  );
});

test("#491 组内差异只列真的不同的项（相同值不上屏）", () => {
  const rows = diffMembers(g().members[0], g().members[1]);
  const labels = rows.map((r) => r.label);
  assert.ok(labels.includes("格式") && labels.includes("大小"), `应列出格式与大小：${labels}`);
  assert.equal(
    labels.includes("标题"),
    false,
    "标题相同就不该出现（否则整屏都是重复信息）",
  );
  assert.equal(labels.includes("艺术家"), false);

  const fmt = rows.find((r) => r.label === "格式");
  assert.equal(fmt.a, "FLAC");
  assert.equal(fmt.b, "MP3");

  // 完全一致的两个人：差异为空，界面要说「除文件本身外无差异」
  assert.deepEqual(diffMembers(m(), m()), []);
});

test("#491 搜索按组标签或任一成员路径命中，不区分大小写", () => {
  const groups = [
    g({ key: "a", title: "晴天", paths: ["lossless/晴天.flac", "mp3/晴天.mp3"] }),
    g({
      key: "b",
      title: "夜曲",
      paths: ["other/夜曲.flac"],
      members: [m({ rel_path: "other/夜曲.flac", title: "夜曲" })],
    }),
  ];
  assert.deepEqual(filterGroups(groups, "夜曲").map((x) => x.key), ["b"]);
  assert.deepEqual(filterGroups(groups, "MP3").map((x) => x.key), ["a"], "应按成员路径匹配");
  assert.deepEqual(filterGroups(groups, "  ").map((x) => x.key), ["a", "b"], "空词不过滤");
  assert.deepEqual(filterGroups(groups, "不存在"), []);
});

test("#491 标记不重复提交的是组键，且过滤掉空键", () => {
  assert.deepEqual(keysToIgnore([g(), g({ key: "" }), g({ key: "meta:3,4" })]), [
    "exact:1,2",
    "meta:3,4",
  ]);
});

test("#571 「已忽略 N 组」入口只在真的有忽略项时出现", () => {
  assert.equal(ignoredEntryVisible(0), false, "0 组没有东西可恢复，入口不该占地方");
  assert.equal(ignoredEntryVisible(null), false, "未知 ≠ 0：接口失败时不显示入口");
  assert.equal(ignoredEntryVisible(undefined), false);
  assert.equal(ignoredEntryVisible(-1), false, "负数不是有效计数");
  assert.equal(ignoredEntryVisible(Number.NaN), false);
  assert.equal(ignoredEntryVisible(3), true, "标过 3 组就要说出来并给回头路");
});

test("#665 指纹展示串：短指纹原样，Chromaprint 截断到 16 字符并留省略号", () => {
  assert.equal(shortFingerprint("c:0123456789abcdef"), "c:0123456789abcdef", "内容指纹本来就短");
  assert.equal(shortFingerprint("a:fedcba9876543210"), "a:fedcba9876543210", "AcoustID 同理");
  assert.equal(
    shortFingerprint("cp:ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"),
    "cp:ABCDEFGHIJKLMNOP…",
    "Chromaprint 有几百字符，只留前缀 + 16 个",
  );
  assert.equal(shortFingerprint(""), "", "空串不显示");
  assert.equal(shortFingerprint(undefined), "", "旧后端没这个字段时不能显示成 undefined");
  assert.equal(shortFingerprint("  c:0123456789abcdef  "), "c:0123456789abcdef", "前后空白要吃掉");
  assert.equal(shortFingerprint("0123456789abcdef0123456789"), "0123456789abcdef…", "没有前缀也照样截断");
});

test("#571 「恢复全部」在忙碌/无忽略项时不可点；只读挂载不影响（只动偏好键）", () => {
  const on = { readOnly: false, busy: false };
  assert.equal(canRestoreIgnored(2, on), true);
  // #313 / ADR-0003：只读只拦改音频文件的写入。恢复只动展示偏好键，
  // 所以只读挂载下仍可点——否则「能忽略、不能撤销忽略」是死路。
  assert.equal(
    canRestoreIgnored(2, { ...on, readOnly: true }),
    true,
    "只读挂载下恢复只动偏好键，不得禁用",
  );
  assert.equal(canRestoreIgnored(2, { ...on, busy: true }), false, "写操作在跑时不接第二次");
  assert.equal(canRestoreIgnored(0, on), false, "没有可恢复项时不显示可点按钮");
});

/**
 * #746：服务端不发 `members` 时（桌面端 `web/dist` 与 `mt-server.exe` 分两次构建、
 * 版本错位），「重复文件」页不能整页白屏。
 *
 * 2026-12-08 的 e2e 实测正撞上这件事：`/duplicates` 抛
 * `Cannot read properties of undefined (reading '0')`，根因是 12-04 的旧二进制
 * 还没有 `members` 字段（#570 才加），而前端 `keepMember` 直接取 `g.members[0]`。
 *
 * 口径：缺字段 = 「这一组没有成员明细」，一律降级成 0 / 空，不抛。
 */
test("#746 组里没有 members 字段时降级成空，不抛 TypeError", () => {
  const noMembers = g({ members: undefined });

  assert.equal(keepMember(noMembers), undefined, "没有成员明细就没有「建议保留」");
  assert.equal(reclaimableBytes(noMembers), 0, "算不出可回收体积时按 0 显示");

  assert.deepEqual(
    filterGroups([noMembers], "晴天").map((x) => x.key),
    ["exact:1,2"],
    "搜索仍按标题命中，不能因为缺 members 整组消失",
  );

  const buckets = buildBuckets({ exact: [noMembers] });
  const exact = buckets.find((b) => b.kind === "exact");
  assert.equal(exact.groups.length, 1, "组还在（用户要看得见）");
  assert.equal(exact.reclaimable, 0, "可回收按 0，不能 NaN/undefined");
});

test("#746 组上连 paths 都没有时，标签退化到空串而不是崩", () => {
  const bare = g({ title: "", artist: "", paths: undefined, members: undefined });
  assert.equal(groupLabel(bare), "", "没有标题、没有路径 → 空标签");
});

test("#573 第 3 项：已忽略的组键能拆出档位与成员数（逐组恢复那一行要显示它）", () => {
  assert.deepEqual(parseIgnoredKey("exact:3,7"), { kind: "exact", count: 2 });
  assert.deepEqual(parseIgnoredKey("acoustic:12"), { kind: "acoustic", count: 1 });
  assert.deepEqual(parseIgnoredKey("meta:1,2,3"), { kind: "meta", count: 3 });
  assert.deepEqual(
    parseIgnoredKey("exact: 3, 7"),
    { kind: "exact", count: 2 },
    "成员 id 之间的空格不影响解析（后端原样给的是逗号紧排，但别因空格整行崩）",
  );

  // 解析不出来 → null，调用方回落显示原串：猜一个档位会误导用户以为标的是另一类重复。
  for (const bad of ["", "exact", "exact:", ":1,2", "exact:abc", "exact:,,"]) {
    assert.equal(parseIgnoredKey(bad), null, `${JSON.stringify(bad)} 不该被当成可解析的组键`);
  }
});
