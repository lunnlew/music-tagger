import test from "node:test";
import assert from "node:assert/strict";
import { JOB_DRAWER_ROWS, drawerJobs } from "../src/features/library/jobDrawerRows.ts";

/**
 * #966：任务抽屉（曲库页右下角浮层）的可见行口径。
 *
 * 病根是抽屉把列表写死成 `items.slice(0, 6)`——长时间扫描期间又跑过几次刮削 /
 * 入库后，`running` 的那条排到 6 位以后就被挤出去，用户既看不到它也点不到
 * 「暂停 / 取消」，而抽屉里没有任何「还有更多」的提示。
 */

const job = (id, status, created_at) => ({ id, status, created_at });

test("6 行以内原样返回：顺序不动、不出现「还有 N 个」", () => {
  const items = [
    job(1, "done", 100),
    job(2, "running", 90),
    job(3, "done", 80),
    job(4, "failed", 70),
  ];
  const { visible, hidden } = drawerJobs(items);
  assert.deepEqual(
    visible.map((j) => j.id),
    [1, 2, 3, 4],
    "总数没超上限时不该重排——外观必须与旧实现逐行一致",
  );
  assert.equal(hidden, 0);
});

test("超过 6 行时正在跑的任务不被挤掉", () => {
  // 真实场景：先起一次全库扫描（id 1，一直在跑），之后又跑了几次短任务。
  const scan = job(1, "running", 10);
  const short = [2, 3, 4, 5, 6, 7, 8].map((id) => job(id, "done", 100 + id));
  const { visible, hidden } = drawerJobs([...short, scan]);

  assert.ok(
    visible.some((j) => j.id === 1),
    "running 的那条必须出现在抽屉里，否则用户点不到「暂停 / 取消」",
  );
  assert.equal(visible.length, JOB_DRAWER_ROWS);
  assert.equal(hidden, 8 - JOB_DRAWER_ROWS, "N = 总数 − 已显示行数");
});

test("补位的普通任务按创建时间新→旧", () => {
  const scan = job(1, "running", 5);
  const done = [
    job(2, "done", 30),
    job(3, "done", 60),
    job(4, "done", 10),
    job(5, "done", 50),
    job(6, "done", 20),
    job(7, "done", 40),
  ];
  const { visible } = drawerJobs([scan, ...done]);
  const rest = visible.filter((j) => j.status !== "running").map((j) => j.id);
  assert.deepEqual(rest, [3, 5, 7, 2, 6], "running 占 1 行，其余 5 行按 created_at 降序");
});

test("同 created_at 保持接口给的相对顺序（稳定排序）", () => {
  const items = [
    job(1, "done", 100),
    job(2, "done", 100),
    job(3, "done", 100),
    job(4, "done", 100),
    job(5, "done", 100),
    job(6, "done", 100),
    job(7, "done", 100),
  ];
  const { visible, hidden } = drawerJobs(items);
  assert.deepEqual(
    visible.map((j) => j.id),
    [1, 2, 3, 4, 5, 6],
  );
  assert.equal(hidden, 1);
});

test("正在跑的多于 6 条时全部显示（上限只约束补位任务）", () => {
  const running = [1, 2, 3, 4, 5, 6, 7].map((id) => job(id, "running", id));
  const extra = job(8, "done", 1);
  const { visible, hidden } = drawerJobs([...running, extra]);
  assert.equal(visible.length, 7, "7 条 running 一条都不能被截掉");
  assert.equal(hidden, 1);
});

test("空列表 / 非正数上限不炸", () => {
  assert.deepEqual(drawerJobs([]), { visible: [], hidden: 0 });
  const { visible, hidden } = drawerJobs([job(1, "running", 1), job(2, "done", 2)], 0);
  assert.deepEqual(
    visible.map((j) => j.id),
    [1],
    "上限 0 时仍保留 running（否则任务彻底不可见）",
  );
  assert.equal(hidden, 1);
});
