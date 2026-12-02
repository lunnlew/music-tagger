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
import { existsSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import ts from "typescript";

const webRoot = fileURLToPath(new URL("..", import.meta.url));
const helperPath = new URL("../src/features/jobs/jobResume.ts", import.meta.url);
const jobsPagePath = new URL("../src/features/jobs/JobsPage.tsx", import.meta.url);
const drawerPath = new URL("../src/features/library/JobDrawer.tsx", import.meta.url);
const enDictPath = new URL("../src/i18n/dict.en.ts", import.meta.url);
const hantDictPath = new URL("../src/i18n/dict.zh-hant.ts", import.meta.url);

/**
 * 构造一个能加载 TypeScript 兄弟模块的 require。
 *
 * 词典当前是纯字面量，不需要它；但「抽一个共享基座字典再 spread」是完全正常的
 * 下一步重构，而 Node 的 require 不认识 .ts —— 只把 require 传进来仍会
 * MODULE_NOT_FOUND（L1）。这里对相对路径的 .ts/.tsx 先转译再求值。
 */
function makeTsRequire(fromUrl) {
  const nodeRequire = createRequire(fromUrl);
  const dir = path.dirname(fileURLToPath(fromUrl));
  const loadTs = (file) => {
    const source = readFileSync(file, "utf8");
    const js = ts.transpileModule(source, {
      compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 },
    }).outputText;
    const module = { exports: {} };
    new Function("exports", "module", "require", js)(
      module.exports,
      module,
      makeTsRequire(pathToFileURL(file)),
    );
    return module.exports;
  };
  return (spec) => {
    if (spec.startsWith(".")) {
      for (const ext of [".ts", ".tsx", ".js", ".mjs", ".json"]) {
        const candidate = path.resolve(dir, spec + ext);
        if (existsSync(candidate)) {
          return ext === ".ts" || ext === ".tsx" ? loadTs(candidate) : nodeRequire(candidate);
        }
      }
    }
    return nodeRequire(spec);
  };
}

/**
 * 把词典 TS 模块编译成 CommonJS 后执行，拿到真实的键值（不靠正则猜）。
 * 经 makeTsRequire 注入 require：词典将来合法地 import 共享基座并 spread 时，
 * 转译出的 require() 能工作（否则会以 ReferenceError / MODULE_NOT_FOUND 误红）。
 */
function loadDict(url, exportName) {
  const source = readFileSync(url, "utf8");
  const js = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 },
  }).outputText;
  const module = { exports: {} };
  new Function("exports", "module", "require", js)(module.exports, module, makeTsRequire(url));
  return module.exports[exportName];
}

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
  // 与 loadDict 同一套 require：jobResume.ts 若把常量/判定抽成兄弟 .ts 模块
  // （例如 export const RESIDENT_KINDS = [...] 再 import），转译出的 require()
  // 必须能工作，否则会以 ReferenceError 一次性绊倒所有用例（L9）。
  new Function("exports", "module", "require", js)(
    module.exports,
    module,
    makeTsRequire(helperPath),
  );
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
  // scrape-apply / scrape-recheck 是**批量作业，没有常驻 worker 线程**：
  // /resume 对它们只改状态、无人续跑 ⇒ 点了「继续」就是永久 running 孤儿。
  // 这正是 review-426 R2 花一整轮消掉的坑（busy 分支收尾成 failed 而非 paused）。
  // 判据必须精确等于 "scrape"，不能放宽成 startsWith("scrape")。
  assert.equal(
    canResumeJob({ status: "cancelled", kind: "scrape-apply" }),
    false,
    "取消的 scrape-apply 是批量作业、无续跑线程，不得给恢复入口（否则造出永久 running 孤儿）",
  );
  assert.equal(
    canResumeJob({ status: "cancelled", kind: "scrape-recheck" }),
    false,
    "取消的 scrape-recheck 是批量作业、无续跑线程，不得给恢复入口（否则造出永久 running 孤儿）",
  );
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
  assert.equal(
    isCancelledScrape({ status: "cancelled", kind: "scrape-apply" }),
    false,
    "isCancelledScrape 只认常驻 scrape，不认批量 job 的 scrape-* 前缀",
  );
  assert.equal(
    isCancelledScrape({ status: "cancelled", kind: "scrape-recheck" }),
    false,
    "isCancelledScrape 只认常驻 scrape，不认批量 job 的 scrape-* 前缀",
  );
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

// ---------------------------------------------------------------------------
// N3a：同一条「恢复作业」动作，任务中心与抽屉必须用同一个键，且英文必须是 Resume
// ---------------------------------------------------------------------------
// 「恢复」这个键在本仓库还用于版本回退 / 回收区还原 / 熔断恢复，那些地方英文用
// Revert / Restore 是对的。所以不能改「恢复」的译文（会污染无关文案），只能让
// 作业恢复走一个语义正确的键，并在这里把「这个键的英文」钉死。
test("N3a：作业恢复的键在英文词典里翻译为 Resume，不得是 Revert", () => {
  const EN = loadDict(enDictPath, "EN");
  assert.equal(typeof EN, "object", "dict.en.ts 必须导出 EN");

  // 作业恢复按钮在两处都用「继续」。
  assert.equal(EN["继续"], "Resume", "「继续」在英文界面必须显示 Resume");

  // 「恢复」用于版本回退/还原等其它语义，必须保持非 Resume —— 反过来钉住：
  // 若有人为了修 N3a 把「恢复」整键改成 Resume，版本回退按钮会变成 Resume，
  // 这条同时保护那个方向（它必须继续是 Revert 类语义）。
  assert.notEqual(
    EN["恢复"],
    "Resume",
    "「恢复」是版本回退/还原的键，英文不得改成 Resume（会污染回退按钮的语义）",
  );
  assert.match(
    EN["恢复"],
    /^(Revert|Restore)/,
    "「恢复」的英文应保持 Revert / Restore 类语义（版本回退、回收区还原）",
  );
});

test("N3a：任务中心与抽屉的恢复按钮使用同一个键（文案一致）", () => {
  // 从两处真实按钮里抽出 t("...") 的键，比较是否同一个。
  const keyOf = (src, marker) => {
    const start = src.indexOf(marker);
    assert.ok(start >= 0, `应能定位到 ${marker}`);
    const end = src.indexOf("</button>", start);
    assert.ok(end > start, `${marker} 之后应有闭合标签`);
    const btn = src.slice(start, end);
    const m = btn.match(/t\("(继续|恢复)"/);
    assert.ok(m, `${marker} 的按钮文案必须走「继续」或「恢复」键`);
    return { key: m[1], btn };
  };

  const jobsBtn = keyOf(stripComments(readFileSync(jobsPagePath, "utf8")), 'data-testid="job-pause-resume"');
  const drawerBtn = keyOf(stripComments(readFileSync(drawerPath, "utf8")), 'data-testid="job-drawer-resume"');
  assert.equal(
    jobsBtn.key,
    drawerBtn.key,
    `任务中心用「${jobsBtn.key}」而抽屉用「${drawerBtn.key}」：同一条恢复动作必须用同一个键`,
  );
  assert.equal(jobsBtn.key, "继续", "作业恢复统一用「继续」键（英文 Resume）");

  // R429-L2：只取按钮里「第一个出现的键」分不清它在三元表达式的哪一支。
  // 这里把可恢复分支钉死；若有人对调成
  // `canResumeJob(sel) ? t("暂停", lang) : t("继续", lang)`，
  // 可恢复的作业会显示「暂停」，下面两条断言会同时变红。
  assert.match(
    jobsBtn.btn,
    /canResumeJob\(\s*sel\s*\)\s*\?\s*t\("继续"/,
    '任务中心：canResumeJob(sel) 为真的分支必须是 t("继续"（可恢复的作业显示「继续」）',
  );
  assert.match(
    jobsBtn.btn,
    /:\s*t\("暂停"/,
    '任务中心：canResumeJob(sel) 为假的分支必须是 t("暂停"',
  );
});

test("N3a：繁体词典也必须覆盖「继续」，不能回落到简体原文", () => {
  const HANT = loadDict(hantDictPath, "ZH_HANT");
  assert.equal(typeof HANT, "object", "dict.zh-hant.ts 必须导出 ZH_HANT");
  assert.ok(
    Object.prototype.hasOwnProperty.call(HANT, "继续"),
    "繁体词典缺「继续」键：繁体界面会原样露出简体「继续」",
  );
  assert.equal(HANT["继续"], "繼續", "「继续」的繁体译文应为「繼續」");
});

// ---------------------------------------------------------------------------
// N3b：取消的 scrape 作业在任务中心列表里也要显示进度条
// ---------------------------------------------------------------------------
// cancelled scrape 归入「已完成」组，但用户仍可 resume，后端也持续把
// processed/total 写进 job 行（scrape_job_write_progress 的 CASE 保 cancelled），
// 所以列表必须像 paused 一样把这一格的进度画出来。
//
// 守卫用**真值表求值**，不是文本匹配：
//   1) 用 TS 语法树找到真实的 <div className="prog">，取出它外层的渲染条件；
//   2) 条件若被抽成局部变量（合法重构），沿 `const x = …` 解析回表达式；
//   3) 编译后用真实 isActive / isCancelledScrape 对 {status, kind} 组合求值。
// 因此「取反 / 死代码 / 放宽到所有 kind」都会让真值表对不上而变红，
// 语义等价的抽变量重构则仍然正确求值、保持绿。

/** 解析 JobsPage.tsx（保留 parent 指针，便于从 JSX 节点上溯）。 */
function parseJobsPage() {
  const src = readFileSync(jobsPagePath, "utf8");
  return ts.createSourceFile("JobsPage.tsx", src, ts.ScriptTarget.ES2020, true, ts.ScriptKind.TSX);
}

/**
 * 在源码里按名字找 `const <name> = <initializer>`，返回初始化表达式文本。
 * 同名变量可能有多处（如 fmtTime 里也有一 `const p`），取**引用点之前最近**的那个，
 * 与 JS 词法作用域一致。
 */
function findVariableInitializer(sf, name, beforePos = Infinity) {
  let found = null;
  let bestPos = -1;
  const visit = (node) => {
    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.name.text === name &&
      node.initializer
    ) {
      const pos = node.getStart(sf);
      if (pos <= beforePos && pos > bestPos) {
        bestPos = pos;
        found = node.initializer.getText(sf);
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return found;
}

/** 若表达式只是标识符（`{showProg && (…)}` 这类重构），解析回它的初始化表达式。 */
function resolveIdentifierText(sf, text, beforePos = Infinity, depth = 0) {
  if (depth > 5) return text;
  const trimmed = text.trim();
  if (!/^[A-Za-z_$][\w$]*$/.test(trimmed)) return text;
  const init = findVariableInitializer(sf, trimmed, beforePos);
  return init ? resolveIdentifierText(sf, init, beforePos, depth + 1) : text;
}

/** 求值一段表达式（含类型注解也可，transpileModule 会剥掉）。 */
function evaluateExpr(exprText, params) {
  const js = ts.transpileModule(`const __v = (${exprText});`, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 },
  }).outputText;
  const names = Object.keys(params);
  // 形参里带 require：词典/模块被转成 CJS 时不会因缺 require 硬崩。
  const fn = new Function(...names, "require", `${js}\nreturn __v;`);
  return fn(...names.map((n) => params[n]), createRequire(import.meta.url));
}

/** 收集所有 `<div className="prog">`（也容忍 `className={`prog …`}` 这类动态类名）。 */
function findProgDivs(sf) {
  const hits = [];
  const visit = (node) => {
    if (ts.isJsxElement(node)) {
      const hasProgClass = node.openingElement.attributes.properties.some((a) => {
        if (!ts.isJsxAttribute(a) || a.name.getText(sf) !== "className" || !a.initializer) return false;
        const text = a.initializer.getText(sf);
        // \bprog\b：匹配 "prog" / `prog is-terminal`，不匹配 "progress"
        return /\bprog\b/.test(text);
      });
      if (hasProgClass) hits.push(node);
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return hits;
}

/**
 * 求值渲染条件，并把「守卫覆盖不到的形状」翻译成人话。
 *
 * 已知形状限制（不是行为错误）：
 *   - 条件被包进本地箭头函数再调用：`const f = (x) => …; {f(j) && (…)}`
 *     ⇒ f 不在求值作用域里，会抛 ReferenceError。
 *   - 条件不是 `cond && (…)` 而是三元 / 变量 + 其它形状。
 * 这两类都属**等价重构**，正确做法是同步更新下面的提取逻辑，而不是改业务代码。
 */
function evalShowCondition(condText, params) {
  try {
    return evaluateExpr(condText, params);
  } catch (e) {
    if (e instanceof ReferenceError) {
      assert.fail(
        `【守卫形状限制，不是行为错误】进度条条件 \`${condText}\` 引用了求值作用域外的名字` +
          `（${e.message}）。本守卫只支持：裸标识符（同文件 const）/ cond && (…) 形式 / ` +
          `调用 jobResume.ts 导出的 helper。这属于等价重构的合法写法，` +
          `请同步更新 job-resume-guard.test.mjs 的提取逻辑，不要改业务代码来迁就守卫。`,
      );
    }
    throw e;
  }
}

/** 进度条外层条件：`{cond && (<div className="prog">…)}` 里的 cond。 */
function progressBarConditionText(sf) {
  const divs = findProgDivs(sf);
  assert.equal(
    divs.length,
    1,
    '任务中心列表必须恰好有一处渲染进度条（<div className="prog">）',
  );
  let node = divs[0];
  while (node && !ts.isJsxExpression(node)) node = node.parent;
  assert.ok(node, '进度条必须挂在条件表达式 {cond && (<div className="prog">…)} 上');
  const expr = node.expression;
  assert.ok(expr, "进度条的条件表达式不能为空");
  if (
    ts.isBinaryExpression(expr) &&
    expr.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken
  ) {
    return resolveIdentifierText(sf, expr.left.getText(sf), expr.left.getStart(sf));
  }
  assert.fail(
    `【守卫形状限制，不是行为错误】进度条外层当前是 ${ts.SyntaxKind[expr.kind]}，` +
      `本守卫只识别 \`cond && (<div className="prog">…)\` 形式` +
      `（例如 \`{cond ? <div className="prog">… : null}\` 就无法求值）。` +
      `这属于等价重构的合法写法，请同步更新 job-resume-guard.test.mjs 的提取逻辑，` +
      `不要改业务代码来迁就守卫。`,
  );
}

/**
 * 找到带某个 data-testid 的 JSX 元素，取它的**子节点**里的第一个 JSX 表达式。
 * 只看 children，不看属性（属性里是 onClick/disabled，不是按钮文案）。
 */
function testIdChildExpressionText(sf, testId) {
  let target = null;
  const attrTestId = (node) => {
    const props = ts.isJsxElement(node)
      ? node.openingElement.attributes.properties
      : node.attributes.properties;
    return props.find(
      (a) =>
        ts.isJsxAttribute(a) &&
        a.name.getText(sf) === "data-testid" &&
        a.initializer &&
        a.initializer.getText(sf) === `"${testId}"`,
    );
  };
  const visit = (node) => {
    if (target) return;
    if ((ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node)) && attrTestId(node)) {
      target = node;
      return;
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  assert.ok(target, `应能定位到 data-testid="${testId}" 的元素`);
  assert.ok(ts.isJsxElement(target), `data-testid="${testId}" 应是带子节点的元素`);

  const childExpr = target.children.find((c) => ts.isJsxExpression(c) && c.expression);
  assert.ok(childExpr, `data-testid="${testId}" 的元素内部应有按钮文案表达式`);
  return resolveIdentifierText(sf, childExpr.expression.getText(sf), childExpr.getStart(sf));
}

test("N3b：进度条真值表 —— cancelled scrape 显示，其它 kind / 状态不显示", () => {
  const sf = parseJobsPage();
  const condText = progressBarConditionText(sf);
  const isActiveSrc = findVariableInitializer(sf, "isActive", sf.getEnd());
  assert.ok(isActiveSrc, "JobsPage.tsx 必须定义 isActive（running/queued 判定）");
  const isActive = evaluateExpr(isActiveSrc, {});
  const helper = loadResumeHelper();
  assert.equal(typeof helper.isCancelledScrape, "function");

  // 条件里可能调用 jobResume.ts 的任何 helper（例如将来把判定抽成
  // shouldShowJobProgress）：把模块导出整体注入求值作用域，等价重构不会误红。
  const show = (j) => evalShowCondition(condText, { j, isActive, ...helper });

  // 真值表：左列是行为要求，右列是实现必须给出的结果。
  const cases = [
    [{ status: "running", kind: "scan" }, true, "进行中要画条"],
    [{ status: "queued", kind: "scan" }, true, "排队中要画条"],
    [{ status: "paused", kind: "scan" }, true, "暂停要画条"],
    [{ status: "paused", kind: "scrape" }, true, "暂停的 scrape 要画条"],
    [{ status: "cancelled", kind: "scrape" }, true, "N3b：取消的 scrape 有真实 processed/total，必须画条"],
    [{ status: "cancelled", kind: "scan" }, false, "取消的非 scrape 行为不变：不得画条"],
    [{ status: "cancelled", kind: "fingerprint" }, false, "取消的非 scrape 行为不变：不得画条"],
    // scrape-apply / scrape-recheck 是批量作业，没有常驻 worker 的 processed/total
    // 进度语义，也不该被当成「可续跑的 scrape」：真值表必须把它们钉在 false，
    // 否则把 isCancelledScrape 放宽成 kind.startsWith("scrape") 不会被发现。
    [{ status: "cancelled", kind: "scrape-apply" }, false, "取消的 scrape-apply 是批量作业，不画条（且不得有恢复入口）"],
    [{ status: "cancelled", kind: "scrape-recheck" }, false, "取消的 scrape-recheck 是批量作业，不画条（且不得有恢复入口）"],
    [{ status: "done", kind: "scrape" }, false, "已完成不再画条"],
    [{ status: "failed", kind: "scrape" }, false, "失败不画条"],
  ];
  for (const [job, expected, why] of cases) {
    assert.equal(
      show(job),
      expected,
      `进度条条件对 ${JSON.stringify(job)} 应为 ${expected}（${why}）；实际 ${show(job)}`,
    );
  }
});

test("N3b：shouldShowJobProgress 真值表 —— 取消的 scrape 显示，其它 kind / 状态不显示", () => {
  const { shouldShowJobProgress } = loadResumeHelper();
  assert.equal(
    typeof shouldShowJobProgress,
    "function",
    "jobResume.ts 必须导出 shouldShowJobProgress（守卫直接测行为，不在源码里找 token）",
  );

  const cases = [
    [{ status: "cancelled", kind: "scrape" }, true, "取消的常驻 scrape 有真实 processed/total，必须显示"],
    [{ status: "cancelled", kind: "scan" }, false, "取消的 scan 行为不变：不得显示"],
    [{ status: "done", kind: "scrape" }, false, "已完成不再显示"],
    [{ status: "paused" }, true, "暂停必须显示"],
    [{ status: "running" }, true, "进行中必须显示"],
    [{ status: "queued" }, true, "排队中必须显示"],
  ];
  for (const [job, expected, why] of cases) {
    assert.equal(
      shouldShowJobProgress(job),
      expected,
      `shouldShowJobProgress(${JSON.stringify(job)}) 应为 ${expected}（${why}）`,
    );
  }
});

test("N3b：任务中心进度条条件确实调用 shouldShowJobProgress（helper 对了但调用点没接上也红）", () => {
  const sf = parseJobsPage();
  const condText = progressBarConditionText(sf);

  // 结构性：条件文本（若是局部变量，已解析回初始化表达式）必须出现 helper 调用。
  assert.match(
    condText,
    /\bshouldShowJobProgress\s*\(/,
    `进度条条件必须调用 shouldShowJobProgress，而不是内联复写判定；实际条件：${condText}`,
  );

  // 行为性：把 helper 换成会记录调用的探针。其它内联判定一律为假，
  // 这样「是否渲染」只能由 helper 的返回值决定——调用点没接上 helper 时会红。
  const probeJob = { status: "__probe__", kind: "__probe__" };
  const calls = [];
  const sentinel = { via: "shouldShowJobProgress" };
  const result = evalShowCondition(condText, {
    j: probeJob,
    isActive: () => false,
    isCancelledScrape: () => false,
    canResumeJob: () => false,
    shouldShowJobProgress: (job) => {
      calls.push(job);
      return sentinel;
    },
  });

  assert.equal(calls.length, 1, "进度条条件必须恰好调用一次 shouldShowJobProgress(j)");
  assert.equal(calls[0], probeJob, "调用时应传入当前作业行 j");
  assert.equal(
    result,
    sentinel,
    "进度条是否渲染必须由 shouldShowJobProgress 的返回值决定",
  );
});

/**
 * 取 JSX 节点的标签名，兼容两种**行为等价**写法：
 *   - 自闭合 `<i ... />`     → ts.isJsxSelfClosingElement，tagName 在节点上
 *   - 非自闭合 `<i ...></i>` → ts.isJsxElement，tagName 在 openingElement 上
 * 返回 null 表示不是 JSX 元素节点。
 */
function barTagName(n, sf) {
  if (ts.isJsxSelfClosingElement(n)) return n.tagName.getText(sf);
  if (ts.isJsxElement(n)) return n.openingElement.tagName.getText(sf);
  return null;
}

/** <i> 的属性：自闭合节点直接挂在 attributes，非自闭合节点挂在 openingElement 上。 */
function barAttributes(bar) {
  return ts.isJsxSelfClosingElement(bar) ? bar.attributes : bar.openingElement.attributes;
}

/** 唯一的 <i> 判据，供进度条三处查找共用；不认非自闭合写法会把合法重构误判为缺失。 */
const isBarFor = (sf) => (n) => barTagName(n, sf) === "i";

/**
 * 取任务中心进度条相关节点：外层 <div className="prog">、它的填充元素 <i>，
 * 以及 <i> 的 style 表达式节点。
 *
 * 填充元素用**递归**找（只为了拿 style），它是不是「无条件直接子节点」
 * 由 progressBarDirectChild 单独判定——两者不要混为一谈。
 */
function progressBarParts(sf) {
  const divs = findProgDivs(sf);
  assert.equal(divs.length, 1, '任务中心列表必须恰好有一处 <div className="prog">');

  const isBar = isBarFor(sf);
  // 取 <div className="prog"> 里的 <i> 填充元素（自闭合或非自闭合均可）。
  let bar = null;
  const visitBar = (node) => {
    if (bar) return;
    if (isBar(node)) {
      bar = node;
      return;
    }
    ts.forEachChild(node, visitBar);
  };
  visitBar(divs[0]);
  assert.ok(bar, '进度条必须有 <i> 填充元素');

  const styleAttr = barAttributes(bar).properties.find(
    (a) => ts.isJsxAttribute(a) && a.name.getText(sf) === "style",
  );
  assert.ok(styleAttr && styleAttr.initializer, "<i> 必须带 style");
  assert.ok(ts.isJsxExpression(styleAttr.initializer), "<i style={…}> 必须是 JSX 表达式");
  return { div: divs[0], bar, styleExpr: styleAttr.initializer.expression };
}

/** 进度条填充元素 <i> 是否是 <div className="prog"> 的直接子节点（未被条件包裹）。 */
function progressBarDirectChild(sf, div) {
  const isBar = isBarFor(sf);
  return div.children.find((child) => isBar(child));
}

test("L3：total === 0 时进度条宽度必须是显式 0%，不得回落到 CSS 的 32%", () => {
  const sf = parseJobsPage();
  const { styleExpr } = progressBarParts(sf);
  const styleText = styleExpr.getText(sf);

  const pSrc = findVariableInitializer(sf, "p", styleExpr.getStart(sf));
  assert.ok(pSrc, "列表行必须定义 p（进度百分比）");

  const styleFor = (job) => {
    const p = evaluateExpr(pSrc, { j: job });
    return evaluateExpr(styleText, { j: job, p });
  };

  const zero = styleFor({ progress: 0, total: 0 });
  assert.ok(
    zero !== undefined && zero !== null,
    "total===0 时 style 不能是 undefined/null：会回落到 .prog i 的 CSS 默认 32%（shell.css:203），画出假进度条",
  );
  assert.equal(zero.width, "0%", "total===0 时进度条宽度必须是 0%");

  const half = styleFor({ progress: 5, total: 10 });
  assert.equal(half.width, "50%", "有 total 时宽度按真实进度计算");
  const full = styleFor({ progress: 10, total: 10 });
  assert.equal(full.width, "100%", "进度满时宽度 100%");
});

test("L3：进度条宽度不得是可缺省形态（total===0 时不得回落到 CSS 32%）", () => {
  const sf = parseJobsPage();
  const { styleExpr } = progressBarParts(sf);

  // 形状：必须是对象字面量，而不是 `total > 0 ? { width: … } : undefined`。
  // 后者在 total===0 时 style 缺省，会回落到 .prog i 的 CSS 默认 32%（shell.css:203）。
  assert.ok(
    ts.isObjectLiteralExpression(styleExpr),
    "进度条 style 必须始终是对象字面量，不得用 `total > 0 ? { width: … } : undefined` 这种「宽度可缺省」形态",
  );
  const widthProp = styleExpr.properties.find(
    (prop) => ts.isPropertyAssignment(prop) && prop.name.getText(sf) === "width",
  );
  assert.ok(widthProp, "style 必须显式给出 width");

  // total===0 时 p 必须是 0，且宽度表达式求值为 "0%"。
  const pSrc = findVariableInitializer(sf, "p", styleExpr.getStart(sf));
  assert.ok(pSrc, "列表行必须定义 p（进度百分比）");
  const p = evaluateExpr(pSrc, { j: { progress: 0, total: 0 } });
  assert.equal(p, 0, "total===0 时 p 必须是 0");
  const zero = evaluateExpr(styleExpr.getText(sf), { j: { progress: 0, total: 0 }, p });
  assert.equal(zero.width, "0%", "total===0 时进度条宽度必须是 0%");
});

// R429-L3 加固：光断言 style 的形状不够——填充元素被条件包住、或 style 里混进
// minWidth 之类的固定百分比兜底，都会画出（或不画）假进度条，而 style 本身
// 仍然是「对象字面量 + 含 width」。
test("L3：填充元素必须无条件直挂，style 不得有固定百分比兜底", () => {
  const sf = parseJobsPage();
  const { div, bar, styleExpr } = progressBarParts(sf);

  // (a) <i> 必须是 div.prog 的**无条件直接子节点**。
  //     被 `{false && …}` / `cond ? … : null` 包住时，条件为假就永远不填充。
  const direct = progressBarDirectChild(sf, div);
  assert.ok(
    direct,
    '进度条填充元素 <i> 必须是 <div className="prog"> 的无条件直接子节点：' +
      "被 `{false && …}` / `cond ? … : null` 之类条件包裹时，条件为假就永远不填充（只剩空轨道）",
  );
  assert.equal(
    direct,
    bar,
    "进度条里只应有一个填充元素 <i>（不允许同时存在直挂与被条件包住的两个）",
  );
  // 条件表达式里再包一个 <i>，同样是「有时不填充」的写法。
  for (const child of div.children) {
    if (!ts.isJsxExpression(child) || !child.expression) continue; // 注释类空表达式
    let wrapped = false;
    const isBar = isBarFor(sf);
    const visit = (node) => {
      if (wrapped) return;
      if (isBar(node)) {
        wrapped = true;
        return;
      }
      ts.forEachChild(node, visit);
    };
    visit(child.expression);
    assert.ok(
      !wrapped,
      "进度条填充元素 <i> 不得被条件表达式包裹（条件为假时进度条永远不填充）",
    );
  }

  // (b) style 只允许 width 一个属性：minWidth 之类的固定百分比兜底会压过 width，
  //     精确复现 32% 假条。
  assert.ok(
    ts.isObjectLiteralExpression(styleExpr),
    "进度条 style 必须始终是对象字面量",
  );
  const propNames = styleExpr.properties.map((prop) =>
    prop.name ? prop.name.getText(sf) : prop.getText(sf),
  );
  assert.deepEqual(
    propNames,
    ["width"],
    `进度条 style 只允许 width 一个属性，不得出现 minWidth 等固定百分比兜底` +
      `（minWidth 会压过 width 画出至少 32% 假条）；实际属性：${propNames.join(", ")}`,
  );

  // width 的值必须由数值表达式算出，而不是写死的百分比字面量。
  const at37 = evaluateExpr(styleExpr.getText(sf), { j: { progress: 37, total: 100 }, p: 37 });
  assert.equal(
    at37.width,
    "37%",
    "进度条宽度必须由数值表达式（p）算出，不得是写死的百分比字面量",
  );
});

test("N3a：恢复按钮的三元分支绑定正确（可恢复 → 继续，否则 → 暂停）", () => {
  const sf = parseJobsPage();
  const exprText = testIdChildExpressionText(sf, "job-pause-resume");
  const { canResumeJob, isCancelledScrape } = loadResumeHelper();
  // t() 打桩为恒等：只关心键，不关心语言；lang 仅占位。
  const t = (key) => key;
  const labelFor = (sel) =>
    evaluateExpr(exprText, { sel, canResumeJob, isCancelledScrape, t, lang: "zh-Hans" });

  assert.equal(
    labelFor({ status: "paused", kind: "scan" }),
    "继续",
    "可恢复（暂停）的作业，按钮文案必须是「继续」",
  );
  assert.equal(
    labelFor({ status: "cancelled", kind: "scrape" }),
    "继续",
    "可恢复（取消的 scrape）的作业，按钮文案必须是「继续」",
  );
  assert.equal(
    labelFor({ status: "running", kind: "scan" }),
    "暂停",
    "进行中的作业，按钮文案必须是「暂停」",
  );
});


