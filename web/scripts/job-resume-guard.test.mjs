// H1 守卫：常驻 scrape 作业被取消后，任务中心 / 抽屉必须给显式恢复入口。
//
// 背景：scrape_worker_gate 对 cancelled 永久 Wait，4 个 shard 只有在 job
// 状态被改回 running 后才会继续。`JobHub::resume` 已存在，但 UI 原来只在
// running/queued 或 paused 时渲染按钮，cancelled 作业被归入「已完成」组，
// 没有任何恢复入口 → 取消一次就永久停摆。
//
// 本守卫锁三层：
//   1) 共享判定 canResumeJob 的行为（paused 任意任务 + cancelled && scrape）
//   2) 任务中心详情页真实按钮条件与 resume 动作
//   3) 右下角抽屉真实按钮与 resume 动作
//
// 删除按钮、把条件改回 `status === "paused"` 时，对应断言会变红。
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const webRoot = fileURLToPath(new URL("..", import.meta.url));
const helperPath = new URL("../src/features/jobs/jobResume.ts", import.meta.url);
const jobsPagePath = new URL("../src/features/jobs/JobsPage.tsx", import.meta.url);
const drawerPath = new URL("../src/features/library/JobDrawer.tsx", import.meta.url);

/** 去掉行/块注释，避免把注释里的文案当成真实按钮。 */
function stripComments(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:])\/\/.*$/gm, "$1");
}

/** 把无外部依赖的 TS helper 编译成 CommonJS 后执行，直接测行为。 */
function loadResumeHelper() {
  const source = readFileSync(helperPath, "utf8");
  const js = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2020,
    },
  }).outputText;
  const module = { exports: {} };
  new Function("exports", "module", js)(module.exports, module);
  return module.exports;
}

test("canResumeJob：暂停任务与 cancelled scrape 可恢复，其它取消任务不显示恢复", () => {
  const { canResumeJob, isCancelledScrape } = loadResumeHelper();
  assert.equal(typeof canResumeJob, "function", "jobResume.ts 必须导出 canResumeJob");
  assert.equal(typeof isCancelledScrape, "function", "jobResume.ts 必须导出 isCancelledScrape");

  assert.equal(canResumeJob({ status: "paused", kind: "scan" }), true);
  assert.equal(canResumeJob({ status: "paused", kind: "scrape" }), true);
  assert.equal(canResumeJob({ status: "cancelled", kind: "scrape" }), true, "取消的常驻 scrape 作业必须有恢复入口");
  assert.equal(canResumeJob({ status: "cancelled", kind: "scan" }), false);
  assert.equal(canResumeJob({ status: "running", kind: "scrape" }), false);
  assert.equal(canResumeJob({ status: "done", kind: "scrape" }), false);
  // 繁忙超预算的 scrape-recheck 收尾成 failed：没有线程可续跑，界面不得给出
  // 恢复入口（否则点了只改状态 → 永久 running 孤儿，R2）。
  assert.equal(
    canResumeJob({ status: "failed", kind: "scrape" }),
    false,
    "繁忙超时收尾成 failed 后不得显示恢复入口",
  );
  assert.equal(canResumeJob({ status: "failed", kind: "scrape-recheck" }), false);

  assert.equal(isCancelledScrape({ status: "cancelled", kind: "scrape" }), true);
  assert.equal(isCancelledScrape({ status: "paused", kind: "scrape" }), false);
});

test("任务中心详情页：cancelled scrape 经过 canResumeJob 渲染恢复按钮并调用 resume", () => {
  const src = stripComments(readFileSync(jobsPagePath, "utf8"));
  assert.match(
    src,
    /isActive\(sel\) \|\| canResumeJob\(sel\)/,
    "按钮显示条件必须包含 canResumeJob(sel)，否则 cancelled scrape 没有恢复入口",
  );
  assert.match(
    src,
    /data-testid="job-pause-resume"/,
    "任务中心必须保留暂停/恢复按钮",
  );
  assert.match(
    src,
    /ctl\(canResumeJob\(sel\) \? "resume" : "pause"\)/,
    "可恢复任务必须调用 resume；cancelled scrape 不能误走 pause",
  );
  // N3a：「恢复」键的英文是 Revert / 回復，任务中心统一改用「继续」(en: Resume)。
  const btnStart = src.indexOf('data-testid="job-pause-resume"');
  const btnEnd = src.indexOf("</button>", btnStart);
  assert.ok(btnStart >= 0 && btnEnd > btnStart, "应能定位到任务中心的暂停/继续按钮");
  const btn = src.slice(btnStart, btnEnd);
  assert.match(btn, /t\("继续"/, "任务中心按钮必须用「继续」键（英文显示 Resume）");
  assert.doesNotMatch(btn, /t\("恢复"/, "任务中心按钮不得使用「恢复」键：英文是 Revert");
  assert.doesNotMatch(
    src,
    /t\("恢复"/,
    "任务中心（含操作提示）不得再使用「恢复」键：英文是 Revert / 回復",
  );
});

test("右下角任务抽屉：cancelled scrape 经过 canResumeJob 渲染恢复按钮并调用 resume", () => {
  const src = stripComments(readFileSync(drawerPath, "utf8"));
  assert.match(
    src,
    /\{canResumeJob\(j\) && \(/,
    "抽屉必须对 canResumeJob(j) 渲染恢复/继续按钮",
  );
  assert.match(
    src,
    /data-testid="job-drawer-resume"/,
    "抽屉必须保留恢复按钮（守卫按真实 DOM 标记判定）",
  );
  assert.match(
    src,
    /act\("resume", j\.id\)/,
    "抽屉恢复按钮必须调用既有的 resume 动作",
  );
  // R7：「恢复」键的英文是 Revert / 回復，抽屉必须用「继续」(en: Resume)。
  assert.match(src, /t\("继续"\)/, "抽屉恢复按钮必须用「继续」键（英文显示 Resume）");
  assert.doesNotMatch(
    src,
    /t\("恢复"\)/,
    "抽屉不得使用「恢复」键：它的英文是 Revert / 回復",
  );
});
