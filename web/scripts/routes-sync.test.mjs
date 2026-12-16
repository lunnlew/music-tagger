import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #497 验收 2：路由表「与实际一致」的可核对版本。
 *
 * 曾经有三条清单各写一份（`routes.tsx` 21 条、`App.tsx` 25 条手写、
 * 两份 e2e 各 21 条数组），实测三处不符：`/gaps`、`/logs`、`/settings-tuning`
 * 有真实页面却不在表里，表里 `/plugins/:id` 而 App 只注册 `/plugins/x`。
 *
 * 这里只钉**行为**，不读 App.tsx 源码：
 *   - 表本身的形状（状态合法、别名有目标、路径唯一、名字不空）；
 *   - `titleForPath` 对表里每条路径都解析出同一个页面名（表与标题不再各说一套）；
 *   - 两个具体回归点（#497）。
 *
 * 至于「表里有的路径 App 都注册了」，交给类型：`App.tsx` 的元素映射是
 * `Record<RoutePath, ReactNode>`，表里多一条就编译不过（`npm run typecheck`）——
 * 比在测试里用正则读源码可靠，也不违反 testing.md「不断言源码文本」。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");

/** routes.tsx / titleForPath.ts 都是无副作用模块，编译成 CJS 后直接 require。 */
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
      "路由模块编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  fs.writeFileSync(path.join(out, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return out;
}

const OUT_ROUTES = loadModules([path.join(SRC, "routes.tsx")], "routes-sync-test");
const { createRequire } = await import("node:module");
const req = createRequire(import.meta.url);
const routesMod = req(path.join(OUT_ROUTES, "routes.js"));
const { routes, placeholderRoutes, aliasRoutes } = routesMod;

test("路由表非空，每条都有名字与合法状态", () => {
  assert.ok(Array.isArray(routes) && routes.length > 0, "routes 必须是非空数组");
  for (const r of routes) {
    assert.ok(r.path.startsWith("/"), `${r.path} 必须以 / 开头`);
    assert.ok(typeof r.name === "string" && r.name.trim().length > 0, `${r.path} 缺页面名`);
    assert.ok(
      ["page", "placeholder", "alias"].includes(r.status),
      `${r.path} 的 status=${r.status} 不合法`,
    );
  }
});

test("路径唯一：两条路由不能抢同一个 URL", () => {
  const seen = new Map();
  for (const r of routes) {
    assert.equal(seen.has(r.path), false, `${r.path} 重复声明（${seen.get(r.path)} / ${r.name}）`);
    seen.set(r.path, r.name);
  }
});

test("别名必须有可解析的重定向目标，且全部被 aliasRoutes 收进来", () => {
  for (const r of aliasRoutes) {
    assert.equal(r.status, "alias", `${r.path} 不是 alias`);
    assert.ok(
      typeof r.redirectTo === "string" && r.redirectTo.startsWith("/"),
      `${r.path} 的重定向目标不合法：${r.redirectTo}`,
    );
  }
  assert.equal(aliasRoutes.length, routes.filter((r) => r.status === "alias").length);
});

test("占位清单就是表里 status=placeholder 的那些", () => {
  const expected = routes.filter((r) => r.status === "placeholder").map((r) => r.path);
  assert.deepEqual(placeholderRoutes.map((r) => r.path), expected);
});

test("document.title 的页面名与路由表一致（不再各写一份）", () => {
  const out = loadModules(
    [path.join(SRC, "lib", "titleForPath.ts")],
    "title-sync-test",
  );
  const titleMod = req(path.join(out, "lib", "titleForPath.js"));
  for (const r of routes) {
    const concrete = r.path.replace(":id", "1");
    assert.equal(
      titleMod.pageNameForPath(concrete),
      r.name,
      `${r.path} 的页面名在 titleForPath 里对不上`,
    );
  }
});

test("2026-12-16 裁决：/plugins/:id 改为重定向到数据源设置，不再有插件详情页", () => {
  const plugin = routes.find((r) => r.path === "/plugins/:id");
  assert.ok(plugin, "路由表必须有 /plugins/:id");
  assert.equal(plugin.status, "alias", "/plugins/:id 已移除插件详情页，应为 alias");
  assert.equal(plugin.redirectTo, "/settings-sources", "旧插件深链应落到数据源设置");
  assert.equal(routes.some((r) => r.path === "/plugins/x"), false, "不该再有写死的 /plugins/x");
});

test("#497 回归：已实现的页面不再挂在占位页后面", () => {
  const placeholderPaths = placeholderRoutes.map((r) => r.path);
  for (const path of ["/settings-tuning", "/gaps", "/logs"]) {
    assert.equal(placeholderPaths.includes(path), false, `${path} 已有真实页面，不该是占位`);
    assert.ok(routes.some((r) => r.path === path), `${path} 必须在路由表里`);
  }
});

/**
 * 页面/别名名单是**显式契约**，不是「当前实现长什么样」。
 *
 * 验证会话用反例证明过：把 `/settings-tuning` 改成 `status:"alias", redirectTo:"/settings"`，
 * 用户点进去从「调优设置」变成「通用设置」，而当时所有测试仍然全绿
 * （e2e 只断言「不是占位页」，不区分渲染的是哪一屏）。
 * 所以这里把两张名单钉死：少一个页面、多一个别名都要先改这份清单，
 * 也就逼着改的人回答「这一屏是不做了吗」。
 */
test("页面名单显式钉住：这 22 条都是有真实页面的", () => {
  const expectedPages = [
    "/login",
    "/onboarding",
    "/library",
    "/track/:id",
    "/match",
    "/review",
    "/encoding",
    "/organize",
    "/history",
    "/jobs",
    "/import",
    "/export",
    "/trash",
    // #491：重复文件从「重定向到曲库扁平筛选」升成真实页面（分组 + A/B 对照）。
    "/duplicates",
    "/gaps",
    "/logs",
    "/settings",
    "/settings-automation",
    "/settings-sources",
    "/settings-tuning",
    "/settings-library",
  ];
  const actualPages = routes.filter((r) => r.status === "page").map((r) => r.path);
  assert.deepEqual(actualPages.toSorted(), expectedPages.toSorted());
});

test("别名名单显式钉住：只有这 4 条是重定向，且目标固定", () => {
  // 原表格 #497 报「/import/map 是死路由」：它是列映射并入 /import 后的旧入口，
  // 保留成显式重定向；如果哪天被删掉或改目的地，这条会红。
  assert.deepEqual(
    aliasRoutes.map((r) => [r.path, r.redirectTo]).toSorted(),
    [
      ["/", "/library"],
      ["/import/map", "/import"],
      ["/locks", "/library?smart=locked"],
      ["/plugins/:id", "/settings-sources"],
    ].toSorted(),
  );
});
