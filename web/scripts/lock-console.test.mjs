import test from "node:test";
import assert from "node:assert/strict";

import {
  LOCK_SCOPE_ORDER,
  countByScope,
  effectLabel,
  filterByScope,
  formatAcquiredAt,
  formatExpiresAt,
  inheritanceNote,
  kindLabel,
  scopeLabel,
  targetLabel,
  targetTrackId,
} from "../src/features/library/lockConsole.ts";

/**
 * #492 验收 1：锁管理台可用。
 *
 * 症状是「用户看不到锁」：`/api/locks` 一直返回完整列表，`LocksDrawer.tsx` 也写好了，
 * 但没有任何页面 import 它，所以用户只知道曲库筛选里有个「已锁定 N」，
 * 不知道锁在哪一层、谁持有、什么时候加的，也没有地方解锁。
 *
 * 这些用例钉的是**管理台要展示的四件事**：范围筛选、三个维度各自的可读文案、
 * 行标题、时间。断言走纯函数，不挂 React（仓库没有组件测试框架）。
 */

const identity = (key) => key;

const row = (over = {}) => ({
  id: 1,
  kind: "business",
  scope: "track",
  effect: "readonly",
  target_key: "42",
  owner: "ui",
  acquired_at: 1_760_000_000,
  track_id: 42,
  track_title: "晴天",
  ...over,
});

test("#492 按范围筛选：只留该范围，`all` 原样返回全部", () => {
  const items = [
    row({ id: 1, scope: "library", target_key: "7", track_id: null, track_title: null }),
    row({ id: 2, scope: "dir", target_key: "周杰伦/叶惠美", track_id: null, track_title: null }),
    row({ id: 3, scope: "album", target_key: "周杰伦\u001f叶惠美", track_id: null, track_title: null }),
    row({ id: 4, scope: "track", target_key: "42", track_id: 42 }),
    row({ id: 5, scope: "field", target_key: "42:title", track_id: 42 }),
  ];

  assert.deepEqual(filterByScope(items, "all").map((l) => l.id), [1, 2, 3, 4, 5]);
  assert.deepEqual(filterByScope(items, "library").map((l) => l.id), [1]);
  assert.deepEqual(filterByScope(items, "dir").map((l) => l.id), [2]);
  assert.deepEqual(filterByScope(items, "album").map((l) => l.id), [3]);
  assert.deepEqual(filterByScope(items, "track").map((l) => l.id), [4]);
  assert.deepEqual(filterByScope(items, "field").map((l) => l.id), [5]);
});

test("#492 计数：五档范围都给数字，0 也要有键（界面不显示空白）", () => {
  const counts = countByScope([
    row({ id: 1, scope: "library", track_id: null }),
    row({ id: 2, scope: "dir", track_id: null }),
    row({ id: 3, scope: "dir", track_id: null }),
    row({ id: 4, scope: "field", track_id: 42 }),
  ]);
  assert.deepEqual(counts, { library: 1, dir: 2, album: 0, track: 0, field: 1 });
  // 键集合与继承链的顺序表一致：漏一档就等于那一档永远显示 0
  assert.deepEqual(Object.keys(counts), [...LOCK_SCOPE_ORDER]);
  // 空列表也要给出完整的五个 0
  assert.deepEqual(countByScope([]), { library: 0, dir: 0, album: 0, track: 0, field: 0 });
});

test("#492 未知 scope 不吞行：`all` 下照样显示，只是不计进五档", () => {
  const items = [row({ id: 1, scope: "future-scope" }), row({ id: 2, scope: "track" })];
  assert.deepEqual(filterByScope(items, "all").map((l) => l.id), [1, 2]);
  assert.deepEqual(countByScope(items), { library: 0, dir: 0, album: 0, track: 1, field: 0 });
});

test("#492 三个维度的文案：范围 / 谁持有 / 禁止什么", () => {
  assert.deepEqual(
    ["library", "dir", "album", "track", "field", "mystery"].map((s) => scopeLabel(s, identity)),
    ["库", "目录", "专辑", "曲目", "字段", "未知范围"],
  );
  assert.deepEqual(
    ["business", "engine", "selfprotect", "mystery"].map((k) => kindLabel(k, identity)),
    ["业务锁", "引擎锁", "自保护锁", "未知类型"],
  );
  assert.deepEqual(
    ["readonly", "nooverwrite", "nomove", "nosidecar", "mystery"].map((e) => effectLabel(e, identity)),
    ["只读", "禁覆盖", "禁移动", "禁侧车", "未知效果"],
  );
});

test("#492 行标题：库给编号，目录/专辑给键，曲目/字段给歌名（字段只显示字段名）", () => {
  assert.equal(
    targetLabel(row({ scope: "library", target_key: "7", track_id: null, track_title: null }), identity),
    "整个库 #7",
  );
  assert.equal(
    targetLabel(row({ scope: "dir", target_key: "周杰伦/叶惠美", track_id: null, track_title: null }), identity),
    "周杰伦/叶惠美",
  );
  assert.equal(
    targetLabel(row({ scope: "album", target_key: "周杰伦\u001f叶惠美", track_id: null, track_title: null }), identity),
    "周杰伦\u001f叶惠美",
  );
  assert.equal(targetLabel(row({ scope: "track", track_title: "晴天" }), identity), "晴天");
  // 字段锁：`42:title` → 歌名 + 字段名，不能让曲目 id 把字段名挤掉
  assert.equal(
    targetLabel(row({ scope: "field", target_key: "42:title", track_title: "晴天" }), identity),
    "晴天 · title",
  );
  // 没有 join 到曲目信息时也不能显示空标题
  assert.equal(
    targetLabel(row({ scope: "track", track_id: null, track_title: null, target_key: "42" }), identity),
    "曲目 #42",
  );
  assert.equal(
    targetLabel(row({ scope: "field", target_key: "42:album_artist", track_title: null }), identity),
    "曲目 #42 · album_artist",
    "复合字段名不能被冒号截断",
  );
});

test("#492 点进哪首曲目：库/目录/专辑锁没有曲目可跳", () => {
  assert.equal(targetTrackId(row({ scope: "track", track_id: 42, target_key: "42" })), 42);
  // 后端没 join 出 track_id 时，从 target_key 还原（不然这一行点不动）
  assert.equal(targetTrackId(row({ scope: "track", track_id: null, target_key: "43" })), 43);
  assert.equal(targetTrackId(row({ scope: "field", track_id: null, target_key: "44:title" })), 44);
  assert.equal(targetTrackId(row({ scope: "library", track_id: null, target_key: "7" })), null);
  assert.equal(targetTrackId(row({ scope: "dir", track_id: null, target_key: "a/b" })), null);
  assert.equal(targetTrackId(row({ scope: "album", track_id: null, target_key: "x\u001fy" })), null);
  // 键不是数字时不要返回 NaN（那会让链接变成 /track/NaN）
  assert.equal(targetTrackId(row({ scope: "track", track_id: null, target_key: "abc" })), null);
});

test("#492 加锁时间：unix 秒 → 本机墙钟 `YYYY-MM-DD HH:mm`", () => {
  // 2025-10-09 07:06 UTC 的固定值：只钉格式与时区无关的那部分形状
  const s = 1_760_000_000;
  const out = formatAcquiredAt(s);
  assert.match(out, /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/, `实际：${out}`);
  assert.equal(new Date(s * 1000).getFullYear().toString(), out.slice(0, 4), "年份应来自同一时刻");
  // 缺值 / 0 / 非法值一律显示破折号，不显示 1970 年
  for (const v of [null, undefined, 0, Number.NaN]) {
    assert.equal(formatAcquiredAt(v), "—", `${v} 应是破折号`);
  }
});

test("#492 到期时间：没有 TTL 写「永久」，有 TTL 按**毫秒**解释成墙钟", () => {
  assert.equal(formatExpiresAt(null, identity), "永久");
  assert.equal(formatExpiresAt(undefined, identity), "永久");
  assert.equal(formatExpiresAt(0, identity), "永久", "0 不是有效到期时间");

  // 同一张表里 `acquired_at` 是秒、`expires_at` 是毫秒（`locks::acquire_with_effect`
  // 写 `now_ms() + ttl_ms`）。这里给一个**毫秒**值，断言年份落在真实区间：
  // 若实现把毫秒当秒（×1000），年份会溢出成 58897，这条必红。
  const ms = 1_796_451_824_957;
  const out = formatExpiresAt(ms, identity);
  const expected = new Date(ms);
  const p = (n) => String(n).padStart(2, "0");
  assert.equal(
    out,
    `${expected.getFullYear()}-${p(expected.getMonth() + 1)}-${p(expected.getDate())} ${p(expected.getHours())}:${p(expected.getMinutes())}`,
    `毫秒输入要按毫秒解释才得到这个时刻，实际：${out}`,
  );
  assert.equal(out.slice(0, 4), String(expected.getFullYear()));
  assert.ok(
    Number(out.slice(0, 4)) < 3000,
    `年份不该溢出（把毫秒当秒会得到 58897），实际：${out}`,
  );

  // 一条 TTL 锁的两个时间字段单位不同，展示出来必须都在合理范围内
  const acquiredSec = 1_796_451_000;
  const expiresMs = 1_796_454_600_000;
  assert.match(formatAcquiredAt(acquiredSec), /^2026-/, "acquired_at 是秒");
  assert.match(formatExpiresAt(expiresMs, identity), /^2026-/, "expires_at 是毫秒");
});

test("#492 继承规则说明必须点出方向与解锁条件", () => {
  const note = inheritanceNote(identity);
  // 顺序是 库→目录→专辑→曲目→字段（父到子）
  const order = ["库", "目录", "专辑", "曲目", "字段"].map((s) => note.indexOf(s));
  assert.ok(order.every((i) => i >= 0), `说明里五档要齐，实际：${note}`);
  for (let i = 1; i < order.length; i += 1) {
    assert.ok(order[i] > order[i - 1], `五档要按继承顺序出现，实际：${note}`);
  }
  assert.match(note, /继承/, "要说清子级继承");
  assert.match(note, /解锁/, "要说清怎么解除");
});
