import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import ts from "typescript";

/**
 * #981：顶栏「工作台」按钮上显示的**当前页名**由 `nav.ts` 的 `pageNameOf()` 决定，
 * 而 `PAGE_NAME` 是手写清单 —— 它漏一条，那一页的顶栏就显示兜底的「工作台」。
 *
 * 这是什么毛病：同一类清单漂移在 `lib/titleForPath.ts`（`document.title` 用）上已经
 * 发生过一次（`/gaps`、`/logs`、`/settings-tuning` 就是这么漏掉的），那次靠
 * `routes-sync.test.mjs` 按路由表逐条比对才钉住；顶栏这份清单当时**没有**守卫，
 * 于是同样四条（`/review`、`/gaps`、`/duplicates`、`/settings-tuning`）又漏了一次。
 *
 * 所以这里断言的是**数据**，不读组件源码文本：
 *   1. `routes.tsx` 里每条 `status: "page"` 的路由，`PAGE_NAME` 都有对应条目，
 *      且 `pageNameOf()` 解析出来不是兜底值 —— 漏一条即红；
 *   2. 四页的页名就是用户要看到的那几个词（复核 / 缺口 / 重复文件 / 调优设置）；
 *   3. 未登记路径仍回落「工作台」（兜底不能被顺手删掉）；
 *   4. `parentOf()` 返回链没被改坏（守卫只该加页名，不该动返回层级）。
 *
 * `/login` 不渲染应用外壳（没有顶栏），因此豁免 —— 豁免清单只有这一条，写在这里
 * 而不是散在断言里，新增豁免必须显式改这一行。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");

/** routes.tsx / nav.ts 都是无副作用模块，编译成 CJS 后直接 require。 */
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

const load = loadModules([path.join(SRC, "routes.tsx"), path.join(SRC, "nav.ts")], "nav-page-names");

const { routes } = load("routes");
const { PAGE_NAME, pageNameOf, parentOf } = load("nav");

/** `pageNameOf()` 找不到键时的兜底值（`nav.ts`）。 */
const FALLBACK = "工作台";

/** 不渲染应用外壳、没有顶栏的页面（只有登录页）。 */
const NO_TOP_BAR = new Set(["/login"]);

/** 动态段（`:id`）对应的静态前缀：`/track/:id` → `/track`。 */
function staticBase(routePath) {
  const i = routePath.indexOf("/:");
  return i >= 0 ? routePath.slice(0, i) : routePath;
}

/** 把 `:id` 换成真实值，模拟用户真的停在这一页时的 pathname。 */
function concretePath(routePath) {
  return routePath.replace(/:\w+/g, "42");
}

const pageRoutes = routes.filter((r) => r.status === "page" && !NO_TOP_BAR.has(r.path));

test("#981 每条页面路由都有顶栏页名（缺一条 ⇒ 顶栏显示「工作台」）", () => {
  const missing = pageRoutes
    .filter((r) => PAGE_NAME[staticBase(r.path)] === undefined)
    .map((r) => r.path);
  assert.deepEqual(missing, [], `PAGE_NAME 漏了这些页面路由（顶栏会显示「工作台」）：${missing.join(", ")}`);

  const wrong = pageRoutes
    .filter((r) => pageNameOf(concretePath(r.path)) === FALLBACK)
    .map((r) => r.path);
  assert.deepEqual(wrong, [], `这些页面 pageNameOf() 仍回落「工作台」：${wrong.join(", ")}`);
});

test("#981 复核 / 缺口 / 重复文件 / 调优设置 显示各自页名", () => {
  const expect = {
    "/review": "复核",
    "/gaps": "缺口",
    "/duplicates": "重复文件",
    "/settings-tuning": "调优设置",
  };
  for (const [p, name] of Object.entries(expect)) {
    assert.equal(pageNameOf(p), name, `${p} 的顶栏页名应为「${name}」`);
  }
});

test("#981 未登记路径仍回落「工作台」", () => {
  assert.equal(pageNameOf("/nope"), FALLBACK);
  assert.equal(pageNameOf("/"), FALLBACK);
});

test("#981 返回层级没被页名守卫改坏", () => {
  assert.deepEqual(parentOf("/track/7", ""), { to: "/library", label: "曲库" });
  assert.deepEqual(parentOf("/match", "?track=7"), { to: "/library", label: "曲库" });
  assert.deepEqual(parentOf("/settings-tuning", ""), { to: "/settings", label: "设置" });
  assert.deepEqual(parentOf("/import/map", ""), { to: "/import", label: "导入" });
  assert.deepEqual(parentOf("/plugins/x", ""), { to: "/settings-sources", label: "数据源" });
});
