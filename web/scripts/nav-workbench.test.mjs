import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import ts from "typescript";

/**
 * #986：顶栏「工作台」下拉与 Ctrl+K 命令面板都按 `nav.ts` 的 `WORKBENCH_GROUPS`
 * 渲染入口。这份清单漏一条，那一页就**只能从左栏进**——工作台与命令面板都搜不到。
 *
 * 它已经在同一族里发生过两次：`lib/titleForPath.ts` 的 `PAGE_NAMES`（`/gaps`/`/logs`/
 * `/settings-tuning` 漏掉）、`nav.ts` 的 `PAGE_NAME`（#981 补了四条）。`WORKBENCH_GROUPS`
 * 当时**没有守卫**，于是 `/review`、`/gaps`、`/duplicates` 又漏了一次。
 *
 * 断言的是**数据**，不读组件源码文本（`testing.md`）：
 *   1. `routes.tsx` 里每条 `status: "page"` 的路由，要么在 `WORKBENCH_GROUPS` 里，
 *      要么在 `railNav.ts` 的 `IN_PAGE_ENTRY`（从某页内部发起）/ `GATE_ROUTES`（门禁重定向）
 *      登记了入口 —— 缺一条即红（新增页面漏登记也会红，不靠人记）；
 *   2. `/review`、`/gaps`、`/duplicates` 三条**这次补的**确实在工作台清单里，且各带
 *      非空 label / note，`iconOf()` 对它们返回非空图标路径（顶栏与命令面板都靠它画图标）；
 *   3. 三条的 label / note 都是有定义的 i18n 词条（`WORKBENCH_GROUPS` 不新增词条，
 *      防止这里顺手塞进没登记的中文文案）。
 *
 * `/login` 由 `GATE_ROUTES` 覆盖（受保护页未登录时被 `AuthGate` 重定向，不是点进去的页），
 * `/settings-tuning` 由 `IN_PAGE_ENTRY` 覆盖（它是「设置」页的 tabs，同一套子导航，不进顶栏）。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");

/** routes.tsx / nav.ts / railNav.ts 都是无副作用模块，编译成 CJS 后直接 require。 */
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
  [path.join(SRC, "routes.tsx"), path.join(SRC, "nav.ts"), path.join(SRC, "components", "railNav.ts")],
  "nav-workbench",
);

const { routes } = load("routes");
const { WORKBENCH_GROUPS, PAGE_ICON, iconOf } = load("nav");
const { IN_PAGE_ENTRY, GATE_ROUTES } = load("components/railNav");

/**
 * 把「路由形态」与「工作台代表形态」归一化成同一个 base：
 *   `/track/:id` → `/track`，`/track/0` → `/track`，`/plugins/x` → `/plugins`，
 *   其余原样。这样工作台里 `/track/0` 算覆盖了路由 `/track/:id`。
 */
function base(p) {
  return p.replace(/\/[0-9]+$/, "").replace(/\/x$/, "").replace(/\/:\w+$/, "");
}

const workbenchBase = new Set(
  WORKBENCH_GROUPS.flatMap((g) => g.items.map((it) => base(it.to))),
);
const inPageBase = new Set(IN_PAGE_ENTRY.map((e) => base(e.path)));
const gateBase = new Set(GATE_ROUTES.map(base));

const pageRoutes = routes.filter((r) => r.status === "page" && !gateBase.has(base(r.path)));

test("#986 每条页面路由都有入口：工作台 / 页内发起 / 门禁重定向", () => {
  const missing = pageRoutes
    .filter((r) => !workbenchBase.has(base(r.path)) && !inPageBase.has(base(r.path)))
    .map((r) => r.path);
  assert.deepEqual(
    missing,
    [],
    `WORKBENCH_GROUPS 漏了这些页面路由（工作台与 Ctrl+K 都搜不到）：${missing.join(", ")}` +
      "。要么在工作台补一条，要么确认它在 IN_PAGE_ENTRY / GATE_ROUTES 里登记了入口。",
  );
});

test("#986 复核 / 缺口 / 重复文件 出现在工作台清单", () => {
  const items = WORKBENCH_GROUPS.flatMap((g) => g.items);
  for (const to of ["/review", "/gaps", "/duplicates"]) {
    const it = items.find((x) => x.to === to);
    assert.ok(it, `工作台清单缺 ${to}（顶栏下拉与 Ctrl+K 都搜不到）`);
    assert.ok(String(it.label).trim(), `${to} 的 label 为空`);
    assert.ok(String(it.note).trim(), `${to} 的 note 为空`);
  }
});

test("#986 三条在工作台里能画出图标（顶栏与命令面板共用 iconOf）", () => {
  for (const to of ["/review", "/gaps", "/duplicates"]) {
    const icon = iconOf(to);
    assert.ok(typeof icon === "string" && icon.trim().length > 0, `${to} 的 iconOf() 为空`);
    assert.ok(PAGE_ICON[to] === icon, `${to} 未在 PAGE_ICON 登记，回落到了曲库图标`);
  }
});

test("#986 工作台新增的 label / note 都是有定义的 i18n 词条", () => {
  // nav.ts 不引 i18n（保持零依赖，Node 直跑），这里只确认**不新增**未登记中文词条：
  // 三条的 label / note 必须是字典里已有的键（#986 复用「复核队列 / 曲库缺口 / 去重」等）。
  const dictEn = fs.readFileSync(path.join(SRC, "i18n", "dict.en.ts"), "utf8");
  const items = WORKBENCH_GROUPS.flatMap((g) => g.items).filter((it) =>
    ["/review", "/gaps", "/duplicates"].includes(it.to),
  );
  assert.equal(items.length, 3, "三条工作台入口都在");
  for (const it of items) {
    const k = `"${it.label}"`;
    const n = `"${it.note}"`;
    assert.ok(dictEn.includes(`${k}:`), `label 词条 ${k} 不在 dict.en.ts 里`);
    assert.ok(dictEn.includes(`${n}:`), `note 词条 ${n} 不在 dict.en.ts 里`);
  }
});
