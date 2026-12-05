import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import ts from "typescript";

/**
 * #494 验收 1：关键入口可发现。
 *
 * 症状（2026-12-03 体验评审）：「编码修复」没有左栏、没有设置入口，唯一入口是
 * Ctrl+K 命令面板；「导出」只藏在导入页的内链里。两项都是「页面上找不着」，
 * 而不是打不开 —— 只靠渲染 e2e 看不出来，因为没人会去点一个看不见的入口。
 *
 * 这里断言的是**导航清单本身**（它是纯数据，无副作用），三件事：
 *   1. `routes.tsx` 里每条 `status: "page"` 的路由，要么在左栏出现，要么在
 *      `IN_PAGE_ENTRY` 里写明从哪个页面内部发起 —— 谁都不属于 = 没有入口；
 *   2. 左栏与 `IN_PAGE_ENTRY` 不重叠、路径都真的在路由表里、testid 唯一；
 *   3. 每条左栏文案都有英文词条（否则英文界面那一格露出中文）。
 *
 * 都走**数据**，不读组件源码文本：把 `railNav.ts` / `routes.tsx` 编译成 CJS 后 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");

/** routes.tsx / railNav.ts / dict.en.ts 都是无副作用模块，编译成 CJS 后直接 require。 */
function loadModules(entryFiles, outDirName) {
  const out = path.join(WEB, ".tmp", outDirName);
  fs.rmSync(out, { recursive: true, force: true });
  const program = ts.createProgram(entryFiles, {
    outDir: out,
    rootDir: SRC,
    module: ts.ModuleKind.CommonJS,
    target: ts.ScriptTarget.ES2022,
    jsx: ts.JsxEmit.ReactJSX,
    esModuleInterop: true,
    skipLibCheck: true,
    noEmitOnError: false,
    strict: true,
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
      "导航模块编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  fs.writeFileSync(path.join(out, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  const req = createRequire(import.meta.url);
  return (rel) => {
    const p = path.join(out, rel);
    return req(p.endsWith(".js") ? p : p + ".js");
  };
}

const load = loadModules(
  [
    path.join(SRC, "routes.tsx"),
    path.join(SRC, "components", "railNav.ts"),
    path.join(SRC, "i18n", "dict.en.ts"),
  ],
  "rail-coverage",
);

const { routes } = load("routes");
const { RAIL_GROUPS, IN_PAGE_ENTRY, GATE_ROUTES, railPaths } = load("components/railNav");
const enModule = load("i18n/dict.en");
const enDict = enModule.EN ?? enModule.default?.EN ?? {};

/** 路由表里的页面路径（`/` 是别名重定向，不是页面）。 */
const pagePaths = routes.filter((r) => r.status === "page").map((r) => r.path);

test("#494 每条页面路由都有入口：左栏，或登记的页内入口", () => {
  const inRail = new Set(railPaths(RAIL_GROUPS));
  const inPage = new Set(IN_PAGE_ENTRY.map((e) => e.path));
  const gate = new Set(GATE_ROUTES);
  const missing = pagePaths.filter((p) => !inRail.has(p) && !inPage.has(p) && !gate.has(p));
  assert.deepEqual(
    missing,
    [],
    `这些页面既不在左栏、也没有登记页内入口（用户找不到它们）：${missing.join(", ")}`,
  );
  // 门禁路由必须真的在路由表里，且不该同时是左栏/页内入口 —— 否则分类就错了。
  for (const p of GATE_ROUTES) {
    assert.ok(pagePaths.includes(p), `GATE_ROUTES 里的 ${p} 不是页面路由`);
    assert.ok(!inRail.has(p) && !inPage.has(p), `${p} 同时登记在 GATE_ROUTES 与左栏/页内入口`);
  }
});

test("#494 左栏条目都指向真实路由，且不与页内入口重复登记", () => {
  const pageSet = new Set(pagePaths);
  const inPage = new Set(IN_PAGE_ENTRY.map((e) => e.path));

  // `/library?view=…` 去掉查询串后仍然是 `/library`；其余每一条都必须在路由表里。
  for (const p of railPaths(RAIL_GROUPS)) {
    assert.ok(pageSet.has(p), `左栏指向了路由表里没有的路径：${p}`);
    assert.ok(!inPage.has(p), `${p} 同时在左栏和 IN_PAGE_ENTRY 里，两份清单会各自漂移`);
  }

  // testid 是 e2e 的稳定挂点：重复就等于有一项点不到。
  const ids = RAIL_GROUPS.flatMap((g) => g.items.map((i) => i.testid));
  assert.equal(new Set(ids).size, ids.length, `左栏 testid 重复：${ids.join(", ")}`);

  // 页内入口的发起页也必须是真实页面，否则「via」只是句空话。
  for (const e of IN_PAGE_ENTRY) {
    assert.ok(pageSet.has(e.via), `IN_PAGE_ENTRY 的发起页不在路由表里：${e.via}（登记的是 ${e.path}）`);
  }
});

test("#494 左栏文案与分组都有英文词条", () => {
  const keys = [
    ...RAIL_GROUPS.map((g) => g.label),
    ...RAIL_GROUPS.flatMap((g) => g.items.map((i) => i.label)),
  ];
  const missing = keys.filter((k) => enDict[k] === undefined);
  assert.deepEqual(missing, [], `dict.en.ts 缺词条（英文模式会露出中文）：${missing.join(", ")}`);
});
