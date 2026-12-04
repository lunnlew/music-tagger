import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #481 现象 2 / 验收 2：任务中心的数字必须讲**同一个任务、同一种口径**。
 *
 * 现场（`artifacts/ux/shots/ui-23-jobs-scan-selected.png`）：
 * 选中的是「扫描曲库」，头上却写「找到匹配 2 / 没找到 0 / 还在队列里 0」——
 * 那是曲库全局的刮削数；右栏又写「已找到的 0 首」。三个数字三个源。
 *
 * 这里钉住 `jobResume.ts` 里的口径换算：任务类型决定词表，数字只来自该任务的
 * payload report，取不到就是「无结果」。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "job-stats-test");

function compileMetrics() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const entry = path.join(SRC, "features", "jobs", "jobResume.ts");
  const program = ts.createProgram([entry], {
    outDir: OUT,
    rootDir: SRC,
    module: ts.ModuleKind.CommonJS,
    target: ts.ScriptTarget.ES2022,
    jsx: ts.JsxEmit.ReactJSX,
    esModuleInterop: true,
    skipLibCheck: true,
    noEmitOnError: false,
    strict: true,
    noUnusedLocals: true,
    noUnusedParameters: true,
    noFallthroughCasesInSwitch: true,
    isolatedModules: true,
  });
  const emitted = program.emit();
  const diagnostics = [
    ...program.getSyntacticDiagnostics(),
    ...program.getSemanticDiagnostics(),
    ...emitted.diagnostics,
  ];
  if (diagnostics.length) {
    throw new Error(
      "jobResume.ts 编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return path.join(OUT, "features", "jobs", "jobResume.js");
}

const require = createRequire(import.meta.url);
const m = require(compileMetrics());

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

/** 现场那份扫描报告（截图里的数字）：16 首库里新增 2、未变 16、音频 16。 */
const SHOT_SCAN = {
  files: 16,
  audio: 16,
  indexed: 2,
  added: 2,
  updated: 0,
  unchanged: 16,
  read_failed: 0,
  tags_deferred: 16,
};

/** 修复后的同一批扫描：遍历阶段入库的 2 首不再被标签阶段重复记成「未变」。 */
const FIXED_SCAN = { ...SHOT_SCAN, unchanged: 14 };

const labels = (stats) => stats.map((s) => s.label);
const byKey = (stats) => Object.fromEntries(stats.map((s) => [s.key, s.value]));

test("扫描任务用扫描口径：不再把曲库全局的「找到匹配」搬到任务头上（现场复现）", () => {
  const stats = m.jobStats("scan", SHOT_SCAN);
  assert.deepEqual(labels(stats), ["音频", "新增", "未变", "读不出"]);
  assert.ok(
    !labels(stats).includes("找到匹配"),
    "扫描任务没有「找到匹配」这回事，这个词只能属于刮削任务",
  );
});

test("修复后的扫描报告：新增 + 未变 恰好等于音频，不再出现部分大于整体", () => {
  const v = byKey(m.jobStats("scan", FIXED_SCAN));
  assert.equal(v.added + v.unchanged, v.audio, "新增 + 未变 必须恰好划分音频");
  assert.equal(v.added, 2);
  assert.equal(v.unchanged, 14);
  assert.equal(v.audio, 16);
});

test("扫描任务的数字只来自它自己的 report：曲库全局 counts 不会串进来", () => {
  // counts 里有 2 条待复核建议，但扫描任务报告里没有这一项 —— 头上必须是「无结果」
  const stats = m.jobStats("scan", { audio: 16, added: 2, unchanged: 14, read_failed: 0 });
  assert.equal(byKey(stats).added, 2);
  assert.equal(m.jobStatText(byKey(stats).read_failed), "0");
  // 同一个 job 的右栏 tab 也读同一份 report
  const tabs = m.jobTabs("scan", { audio: 16, added: 2, unchanged: 14, read_failed: 0 });
  assert.equal(tabs.found.label, "结果统计", "扫描任务不该写「已找到的 N 首」");
  assert.equal(tabs.miss.label, "读不出的 {n} 首");
  assert.equal(tabs.miss.n, 0);
});

test("刮削任务：顶部「找到匹配」与右栏「已找到的 N 首」是同一个数", () => {
  const rep = { applied: 2, failed: 0, embedded: 0, tags_deferred: 0 };
  const stats = m.jobStats("scrape-batch", rep);
  assert.deepEqual(labels(stats), ["找到匹配", "没找到", "写入音频", "待补标签"]);
  const found = byKey(stats).applied;
  const tabs = m.jobTabs("scrape-batch", rep);
  assert.equal(tabs.found.n, found, "同一事实只能有一个来源：右栏必须等于顶部");
  assert.equal(m.fillTab(tabs.found.label, tabs.found.n, tabs.found.empty), "已找到的 2 首");
});

test("整理任务：移动/跳过/失败/冲突，用整理自己的词", () => {
  const rep = { moved: 5, failed: 11, skipped: 0, conflicts: 0 };
  const stats = m.jobStats("organize-apply", rep);
  assert.deepEqual(labels(stats), ["移动", "跳过", "失败", "冲突"]);
  assert.equal(byKey(stats).moved, 5);
  assert.equal(byKey(stats).failed, 11);
  const tabs = m.jobTabs("organize-apply", rep);
  assert.equal(tabs.found.label, "结果统计");
  assert.equal(m.fillTab(tabs.miss.label, tabs.miss.n, tabs.miss.empty), "失败的 11 首");
});

test("导入任务：导入/跳过/失败，第四格取不到数就是「无结果」", () => {
  const stats = m.jobStats("import-apply", { updated: 3, skipped: 1, failed: 0 });
  assert.deepEqual(labels(stats), ["导入", "跳过", "失败", "这一批"]);
  assert.equal(m.jobStatText(byKey(stats).total), "无结果");
});

test("右栏 tab 取不到数时写「曲目」而不是 0 首：不能和顶部的「无结果」同屏矛盾（验收 2）", () => {
  const tabs = m.jobTabs("scan", null);
  const missText = m.fillTab(tabs.miss.label, tabs.miss.n, tabs.miss.empty);
  assert.equal(missText, "读不出的曲目", "取不到数就说「是哪一类」，不能假装有 0 首");
  assert.ok(!missText.includes("0"), "「0 首」会和顶部的「无结果」同屏矛盾");
  assert.equal(m.fillTab(tabs.found.label, tabs.found.n, tabs.found.empty), "结果统计");
});

test("刮削任务根本没有 payload（scrape / scrape-recheck 不写 payload）：顶部无结果、右栏不谎报 0", () => {
  for (const kind of ["scrape", "scrape-recheck"]) {
    for (const s of m.jobStats(kind, null)) {
      assert.equal(m.jobStatText(s.value), "无结果", `${kind} 的 ${s.label} 取不到数必须写无结果`);
    }
    const tabs = m.jobTabs(kind, null);
    assert.equal(m.fillTab(tabs.found.label, tabs.found.n, tabs.found.empty), "已找到的曲目");
    assert.equal(m.fillTab(tabs.miss.label, tabs.miss.n, tabs.miss.empty), "没找到的曲目");
  }
});
test("取不到数写「无结果」，不写破折号；0 是「有结果且为零」，两者不能混", () => {
  assert.equal(m.jobStatText(null), "无结果");
  assert.equal(m.jobStatText(0), "0");
  const stats = m.jobStats("scan", null);
  for (const s of stats) assert.equal(m.jobStatText(s.value), "无结果");
  assert.ok(!m.jobStatText(null).includes("—"), "破折号正是 #481 抱怨的那种写法");
});

test("坏 payload（字段类型不对）不抛异常，按无结果处理", () => {
  const rep = { audio: "16", added: Number.NaN, unchanged: null };
  const v = byKey(m.jobStats("scan", rep));
  assert.equal(v.audio, null);
  assert.equal(v.added, null);
  assert.equal(v.unchanged, null);
});

test("任务 kind 归族：未知 kind 按刮削处理，scrape-apply 不能当成整理", () => {
  assert.equal(m.jobFamily("scan"), "scan");
  assert.equal(m.jobFamily("organize-reverse"), "organize");
  assert.equal(m.jobFamily("import-apply"), "import");
  assert.equal(m.jobFamily("scrape-apply"), "scrape");
  assert.equal(m.jobFamily("fingerprint"), "scrape");
  assert.equal(m.jobFamily("cover-fill"), "scrape");
  // 这两个原来被并进 organize / scrape，字段对不上（#512 第 3 条）
  assert.equal(m.jobFamily("write-file"), "write");
  assert.equal(m.jobFamily("trash-purge"), "purge");
});

test("写文件任务用自己的词：写入失败不能显示成「没找到」", () => {
  // 后端 routes/writefile.rs 的 payload：written / noop / skipped / failed
  const rep = { written: 4, noop: 1, skipped: 2, failed: 3, errors: [], skipped_items: [] };
  const stats = m.jobStats("write-file", rep);
  assert.deepEqual(labels(stats), ["写入文件", "无需改动", "跳过", "失败"]);
  assert.equal(byKey(stats).written, 4);
  assert.equal(byKey(stats).failed, 3);
  assert.ok(
    !labels(stats).includes("没找到"),
    "写文件任务根本没在找东西，失败不能写成「没找到」（#512 第 3 条）",
  );
  const tabs = m.jobTabs("write-file", rep);
  assert.equal(m.fillTab(tabs.found.label, tabs.found.n, tabs.found.empty), "已写入的 4 首");
  assert.equal(m.fillTab(tabs.miss.label, tabs.miss.n, tabs.miss.empty), "写入失败的 3 首");
  assert.equal(m.statTone("failed"), "fail", "写入失败要给失败色，不能是中性");
});

test("新两族的指标配色按语义给：失败红、完成绿、无需改动灰", () => {
  // 只按语义给色，不按位置——否则「失败」跟着格子位置变红/变中性（验证 r2 反例 1）
  assert.equal(m.statTone("errors"), "fail", "清理失败必须红，不能被当成普通数字");
  assert.equal(m.statTone("written"), "ok", "写入成功给完成色");
  assert.equal(m.statTone("purged"), "ok", "已清理给完成色");
  assert.equal(m.statTone("noop"), "wait", "无需改动是中性/等待色，不是失败也不是成功");
});

test("结果区摘要必须说清这类任务会不会动音频文件", () => {
  // 通用兜底「结果只写进数据库，不会改动你的音频文件」对这几类都是假话（#512 第 3 条）
  const moves = [m.jobLeadKey("organize-apply"), m.jobLeadKey("organize-reverse")];
  for (const key of moves) {
    assert.match(key, /移动|撤销|改名/, "整理会移动/改名音频文件，摘要要说出来");
    assert.doesNotMatch(key, /不会改动你的音频文件/, "整理任务不能说「不会改动音频文件」");
  }
  const cover = m.jobLeadKey("cover-fill");
  assert.match(cover, /封面/);
  assert.doesNotMatch(cover, /不会改动你的音频文件/, "勾了「写入音频」的补封面会改音频文件");

  // 写文件 / 清理各自的说法
  assert.doesNotMatch(m.jobLeadKey("write-file"), /不会改动你的音频文件/);
  assert.match(m.jobLeadKey("write-file"), /快照|回退/);
  assert.doesNotMatch(m.jobLeadKey("trash-purge"), /不会改动你的音频文件/);
  assert.match(m.jobLeadKey("trash-purge"), /删除/);

  // 真正只写库的任务仍然要给出这个承诺（别为了改而改）
  assert.match(m.jobLeadKey("scrape-batch"), /不会改动你的音频文件/);
  assert.match(m.jobLeadKey("scan"), /不会改动你的音频文件/);

  // 右栏空态同口径
  assert.match(m.jobEmptyNoteKey("write-file"), /改动音频文件/);
  assert.match(m.jobEmptyNoteKey("trash-purge"), /删除/);
  assert.match(m.jobEmptyNoteKey("scrape-batch"), /不会改动你的音频文件/);
});

test("摘要与右栏空态说明对同一个任务不能互相矛盾（验证 r3 阻塞项）", () => {
  // 同一屏上下两句话：一句说会改音频文件、一句说不会 —— 比两处都错更糟。
  const kinds = [
    "scan",
    "scrape-batch",
    "fingerprint",
    "organize-apply",
    "organize-reverse",
    "write-file",
    "trash-purge",
    "cover-fill",
    "import-apply",
  ];
  const NO_TOUCH = /不会改动你的音频文件/;
  for (const kind of kinds) {
    const lead = m.jobLeadKey(kind);
    const note = m.jobEmptyNoteKey(kind);
    assert.equal(
      NO_TOUCH.test(lead),
      NO_TOUCH.test(note),
      `${kind}：摘要与空态说明对「会不会改音频文件」必须一致（lead=${lead} / note=${note}）`,
    );
  }
  // 点名的四类都必须说实话，且理由各自不同（不能被兜底吞掉）
  for (const kind of ["organize-apply", "organize-reverse", "cover-fill"]) {
    assert.doesNotMatch(m.jobEmptyNoteKey(kind), NO_TOUCH, `${kind} 的空态说明不能再说「不会改动音频文件」`);
  }
});

test("回收区清理用自己的词：已清理/失败，四格不再全是「无结果」", () => {
  // 后端 routes/organize.rs 的 trash-purge payload：purged / errors[]
  const stats = m.jobStats("trash-purge", { purged: 3, errors: ["D:\\a: 权限不足"] });
  assert.deepEqual(labels(stats), ["已清理", "失败"]);
  assert.equal(byKey(stats).purged, 3);
  assert.equal(byKey(stats).errors, 1, "errors 是列表，明细数量按条数算");
  assert.equal(m.jobStatText(byKey(stats).purged), "3", "刚清完 3 首不能显示「无结果」");
  const tabs = m.jobTabs("trash-purge", { purged: 3, errors: [] });
  assert.equal(m.fillTab(tabs.found.label, tabs.found.n, tabs.found.empty), "已清理的 3 项");
  assert.equal(m.fillTab(tabs.miss.label, tabs.miss.n, tabs.miss.empty), "清理失败的 0 项");
});

test("清理任务没有 errors 字段时，「失败」仍是「无结果」而不是假 0", () => {
  // 取消分支只写 {purged, cancelled}：没报过错数，就不能说「失败 0」
  const v = byKey(m.jobStats("trash-purge", { purged: 1, cancelled: true }));
  assert.equal(v.errors, null);
  assert.equal(m.jobStatText(v.errors), "无结果");
});
