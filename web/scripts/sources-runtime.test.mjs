import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #496 验收 3：数据源页「凭据说清是哪一个」+ 桌面专属开关按运行形态呈现。
 *
 * 两个纯函数在 `src/api/client.ts`（与 libraryCountsView 同一位置，那里已有先例）。
 * 断言的是**页面会拿到的文案与禁用态**，不是源码形状：
 *   - 凭据三档：没配置 / 已保存（界面）/ 已保存（环境变量）各给不同说明与 placeholder；
 *   - 桌面专属开关：网页版禁用且给理由，桌面端不禁用。
 *
 * client.ts 是 .ts，node 直接 import 会报 ERR_UNKNOWN_FILE_EXTENSION；
 * 沿用 match-trust.test.mjs 的做法：用仓库已声明的 typescript 编译成 CJS 再 require。
 * 这两个函数在 base 上不存在，直接调用会 TypeError —— 父提交红即由此而来。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "sources-runtime-test");

function compileClient() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "api", "client.ts")], {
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
      "client.ts 编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return path.join(OUT, "api", "client.js");
}

const require = createRequire(import.meta.url);

/** identity t + `{n}` 插值：中文是源语言，断言看到的 key 就是渲染文案。 */
const t = (key, vars) => {
  let out = key;
  if (vars) for (const [k, v] of Object.entries(vars)) out = out.split(`{${k}}`).join(String(v));
  return out;
};

const LABEL = "Discogs token";
const MISSING = "个人 token（discogs.com → Settings → Developers）";

test("#496 凭据：没配置时说明怎么填，不留「看不出是哪一个」的空说明", () => {
  const client = require(compileClient());
  const lines = client.credentialLines(
    { has_key: false, key_hint: "", source: "db" },
    t,
    LABEL,
    MISSING,
  );
  assert.equal(lines.state, "missing");
  assert.equal(lines.tail, "", "没有凭据时没有尾号可显示");
  assert.equal(lines.placeholder, MISSING, "没配置时 placeholder 指向获取方式");
  assert.match(lines.summary, new RegExp(LABEL), "说明里必须点名是哪一个凭据");
  assert.doesNotMatch(lines.summary, /尾号 \./, "没配置时不得假装有尾号");
});

test("#496 凭据：界面配置的已保存值显示尾号与来源，placeholder 只回答「要不要改」", () => {
  const client = require(compileClient());
  const lines = client.credentialLines(
    { has_key: true, key_hint: "…JXPW", source: "db" },
    t,
    LABEL,
    MISSING,
  );
  assert.equal(lines.state, "saved-ui");
  assert.equal(lines.tail, "…JXPW");
  assert.match(lines.summary, /…JXPW/, "尾号要出现在说明行里");
  assert.match(lines.summary, /界面配置/, "来源必须写明");
  assert.doesNotMatch(lines.summary, /覆盖/, "界面配置不需要再解释「谁覆盖谁」");
  assert.match(lines.placeholder, /留空/, "placeholder 只提示留空的语义");
  assert.match(lines.placeholder, new RegExp(LABEL));
});

test("#496 凭据：来自环境变量时额外说明「在这里保存会以界面为准」", () => {
  const client = require(compileClient());
  const lines = client.credentialLines(
    { has_key: true, key_hint: "…abcd", source: "env" },
    t,
    LABEL,
    MISSING,
  );
  assert.equal(lines.state, "saved-env");
  assert.match(lines.summary, /环境变量/, "必须区分环境变量来源");
  assert.match(lines.summary, /界面配置为准/, "否则用户不知道改哪个才算数");
});

test("#496 凭据：接口还没回来时不写假说明（加载态无文案）", () => {
  const client = require(compileClient());
  const lines = client.credentialLines(undefined, t, LABEL, MISSING);
  assert.equal(lines.state, "loading");
  assert.equal(lines.summary, "", "加载中不得先写「还没配置」——那会被读成结论");
  assert.equal(lines.tail, "");
});

test("#496 凭据：没有尾号（key 太短）时也不输出空尾号", () => {
  const client = require(compileClient());
  const lines = client.credentialLines({ has_key: true, key_hint: "", source: "db" }, t, LABEL, MISSING);
  assert.equal(lines.tail, "…", "回退成省略号，而不是空白");
  assert.doesNotMatch(lines.summary, /尾号\s*·/, "不能出现「尾号 ·」这种空值拼接");
});

test("#496 桌面专属：网页版禁用并说明原因，桌面端保持可改", () => {
  const client = require(compileClient());
  const web = client.desktopOnlyState(false, t);
  assert.equal(web.disabled, true, "网页版不能点：点了只写一个没人读的 localStorage");
  assert.match(web.note, /仅桌面端生效/, "禁用必须给理由，不能只是变灰");
  assert.match(web.note, /网页版/, "理由要说清是运行形态问题");

  const desktop = client.desktopOnlyState(true, t);
  assert.equal(desktop.disabled, false, "桌面端必须能改");
  assert.equal(desktop.note, "", "桌面端不需要这条说明");
});

test("#496 凭据：两条凭据的说明各说各的名字，不能串到一起", () => {
  // 反例：把 Discogs 的 label 换成 AcoustID 的，用户看到「已保存 AcoustID API key」
  // 却站在 Discogs 区块里——这正是「无法确认是哪个 token」的原始症状。
  // 单条用例只断言自己传的 label 是钉不住这个的：两条一起比才看得出串没串。
  const client = require(compileClient());
  const dgLabel = "Discogs token";
  const aidLabel = "AcoustID API key";
  const dg = client.credentialLines(
    { has_key: true, key_hint: "…AB12", source: "db" },
    t,
    dgLabel,
    MISSING,
  );
  const aid = client.credentialLines(
    { has_key: true, key_hint: "…AB12", source: "db" },
    t,
    aidLabel,
    "API key",
  );

  assert.match(dg.summary, new RegExp(dgLabel));
  assert.doesNotMatch(dg.summary, /AcoustID/, "Discogs 的说明不得提到另一条凭据");
  assert.match(dg.placeholder, new RegExp(dgLabel));
  assert.doesNotMatch(dg.placeholder, /AcoustID/);

  assert.match(aid.summary, new RegExp(aidLabel));
  assert.doesNotMatch(aid.summary, /Discogs/, "AcoustID 的说明不得提到另一条凭据");
  assert.match(aid.placeholder, new RegExp(aidLabel));
  assert.doesNotMatch(aid.placeholder, /Discogs/);

  // 没配置那一档同样要各说各的（那是用户第一次看到这行的场合）
  const dgMissing = client.credentialLines({ has_key: false, key_hint: "", source: "db" }, t, dgLabel, MISSING);
  assert.match(dgMissing.summary, new RegExp(dgLabel));
  assert.doesNotMatch(dgMissing.summary, /AcoustID/);
});

/**
 * #338：数据源页按 Discogs 的四档状态给不同文案。
 *
 * 关键一条：**「用户显式关掉了」与「用户从没动过开关」必须两句不同的话**——
 * 合并成一句「已在设置中关闭」就是在替用户编造他没做过的操作。
 */
test("#338 状态：没配过说 token，不说「已关闭」", () => {
  const client = require(compileClient());
  const hint = client.discogsStateHint("unconfigured", false, t);
  assert.match(hint, /token/, "没配过要告诉用户缺的是 token");
  assert.doesNotMatch(hint, /关闭/, "用户没关过任何东西，不得说成「关闭」");
});

test("#338 状态：默认关闭与用户关掉了是两句不同的话", () => {
  const client = require(compileClient());
  const def = client.discogsStateHint("default_off", true, t);
  const dis = client.discogsStateHint("disabled", true, t);
  assert.match(def, /默认关闭/, "从没动过开关要说「默认关闭」");
  assert.match(dis, /已在设置中关闭/, "用户关掉了要说「已在设置中关闭」");
  assert.notEqual(def, dis, "两档不得说成同一句话");
  assert.doesNotMatch(def, /已在设置中关闭/, "默认关闭不得沿用「已关闭」的说法");
});

test("#338 状态：可用时说明它会用于刮削", () => {
  const client = require(compileClient());
  const hint = client.discogsStateHint("enabled", true, t);
  assert.match(hint, /已启用/);
  assert.doesNotMatch(hint, /关闭/, "可用时不得出现「关闭」");
});

test("#338 状态：四档文案两两不同", () => {
  const client = require(compileClient());
  const hints = ["unconfigured", "default_off", "disabled", "enabled"].map((s) =>
    client.discogsStateHint(s, true, t),
  );
  assert.equal(new Set(hints).size, 4, `四档必须四句不同的话：${JSON.stringify(hints)}`);
});

test("#338 状态：后端没给状态时不编造「已关闭」", () => {
  const client = require(compileClient());
  const hint = client.discogsStateHint(undefined, true, t);
  assert.doesNotMatch(hint, /关闭/, "没有状态就不许替用户断言他关掉了");
  assert.match(hint, /token|已启用/);
});
