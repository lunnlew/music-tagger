import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #482：建库 → 扫描完成后，「未建库 / 0 首」不收敛，要 F5。
 *
 * 这条测试钉两件用户能看到的事：
 *
 * 1. 建库那一步必须让**库列表重新取数**，并把新库设成当前库
 *    （否则首屏仍是「未建库」，库切换器也列不出新库）；
 * 2. 建库时启动的扫描是**后台作业**：作业 id 必须留下，曲库页挂载后才接得上，
 *    且只能被接一次（重复接 = 重复轮询 / 重复提示）。
 *
 * 实现是 .ts/.tsx，node 直接 import 会报 ERR_UNKNOWN_FILE_EXTENSION；
 * 沿用 tracks-empty-state.test.mjs 的做法：用仓库已声明的 typescript 编成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "onboarding-scan-resume-test");

globalThis.localStorage = {
  getItem: () => null,
  setItem: () => {},
  removeItem: () => {},
  clear: () => {},
  key: () => null,
  length: 0,
};

// OnboardingPage 会 import AppShell → Topbar，而 Topbar 在模块顶层读
// `window.__TAURI_INTERNALS__`（判断桌面壳）。node 里没有 DOM，给最小桩；
// 这些桩只在 require 期被读，测试本身不渲染组件。
globalThis.window = {
  __TAURI_INTERNALS__: undefined,
  location: { pathname: "/onboarding", reload: () => {} },
  matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
};
globalThis.document = {
  documentElement: { dataset: {} },
  addEventListener() {},
  removeEventListener() {},
  querySelector: () => null,
};

/** sessionStorage 的最小桩：pending 扫描作业就记在这里。 */
function makeSessionStorage() {
  const map = new Map();
  return {
    map,
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
    clear: () => map.clear(),
    key: (i) => Array.from(map.keys())[i] ?? null,
    get length() {
      return map.size;
    },
  };
}
globalThis.sessionStorage = makeSessionStorage();

/** 把 head 上的两个模块编成 CJS，返回产物路径表。 */
function compile(files) {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram(
    files.map((f) => path.join(SRC, f)),
    {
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
      moduleResolution: ts.ModuleResolutionKind.Node10,
    },
  );
  const emitted = program.emit();
  const diagnostics = [
    ...program.getSyntacticDiagnostics(),
    ...program.getSemanticDiagnostics(),
    ...emitted.diagnostics,
  ];
  if (diagnostics.length) {
    throw new Error(
      "编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  // web/package.json 是 "type": "module"，编译产物要按 CJS 解释 → 临时目录自带 package.json
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return files.map((f) => path.join(OUT, f.replace(/\.tsx?$/, ".js")));
}

const require = createRequire(import.meta.url);
const [jobResumePath, onboardingPath] = compile([
  "features/jobs/jobResume.ts",
  "features/onboarding/OnboardingPage.tsx",
]);
const jobResume = require(jobResumePath);
const onboarding = require(onboardingPath);

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

// ---------------------------------------------------------------- pending 作业

test("待接的扫描作业：记什么取什么", () => {
  globalThis.sessionStorage = makeSessionStorage();
  assert.equal(jobResume.takePendingScanJob(), null, "一开始没有作业");

  jobResume.rememberPendingScanJob({ jobId: 42, libraryId: 9 });
  assert.deepEqual(jobResume.takePendingScanJob(), { jobId: 42, libraryId: 9 });
});

test("同一个作业只能被接一次（曲库页重挂不能重复轮询）", () => {
  globalThis.sessionStorage = makeSessionStorage();
  jobResume.rememberPendingScanJob({ jobId: 7, libraryId: 3 });
  assert.deepEqual(jobResume.takePendingScanJob(), { jobId: 7, libraryId: 3 });
  assert.equal(jobResume.takePendingScanJob(), null, "取过一次就要清掉");
});

test("脏数据一律当「没有作业」，不能把页面卡在扫描中", () => {
  for (const raw of [
    null,
    undefined,
    "",
    "不是 JSON",
    "{}",
    '{"jobId":0,"libraryId":1}',
    '{"jobId":5}',
    '{"jobId":5,"libraryId":0}',
    '{"jobId":"5","libraryId":1}',
    '{"jobId":1.5,"libraryId":1}',
    "[1,2]",
  ]) {
    assert.equal(jobResume.parsePendingScanJob(raw), null, `应拒绝：${String(raw)}`);
  }
  assert.deepEqual(jobResume.parsePendingScanJob('{"jobId":5,"libraryId":1}'), { jobId: 5, libraryId: 1 });
});

test("storage 里存的是坏值时，take 也给 null", () => {
  globalThis.sessionStorage = makeSessionStorage();
  globalThis.sessionStorage.setItem(jobResume.PENDING_SCAN_KEY, "坏值");
  assert.equal(jobResume.takePendingScanJob(), null);
});

// ---------------------------------------------------------------- 建库这一步

function makeDeps(overrides = {}) {
  const calls = [];
  const created = [];
  const deps = {
    createLibrary: async (name, dir) => {
      calls.push("createLibrary");
      created.push({ name, dir });
      return { id: 9 };
    },
    runScan: async (libraryId) => {
      calls.push(`runScan:${libraryId}`);
      return 42;
    },
    setLevel: async (level) => {
      calls.push(`setLevel:${level}`);
      return undefined;
    },
    refreshLibraries: async () => {
      calls.push("refreshLibraries");
    },
    selectLibrary: (id) => {
      calls.push(`selectLibrary:${id}`);
    },
    rememberScanJob: (job) => {
      calls.push(`rememberScanJob:${job.jobId}/${job.libraryId}`);
    },
    storeLibraryId: (id) => {
      calls.push(`storeLibraryId:${id}`);
    },
    ...overrides,
  };
  return { deps, calls, created };
}

test("建库：库列表先重取，再把新库设为当前库，最后才记下扫描作业", async () => {
  const { deps, calls, created } = makeDeps();
  const r = await onboarding.startOnboarding({ dir: "  E:\\Music  ", name: "车里的歌" }, deps);

  assert.deepEqual(r, { libraryId: 9, jobId: 42 });
  assert.deepEqual(created, [{ name: "车里的歌", dir: "E:\\Music" }], "路径要去掉首尾空格");

  // 顺序是行为：没重取列表就 select，会被「必须在列表里」的守卫吞掉（#482 的根因之一）
  const iRefresh = calls.indexOf("refreshLibraries");
  const iSelect = calls.indexOf("selectLibrary:9");
  const iRemember = calls.indexOf("rememberScanJob:42/9");
  assert.ok(iRefresh >= 0 && iSelect >= 0 && iRemember >= 0, `调用缺失：${calls.join(" > ")}`);
  assert.ok(iRefresh < iSelect, `库列表必须在新库被选中之前重取：${calls.join(" > ")}`);
  assert.ok(iSelect < iRemember, `作业要最后记（前面失败不该留下没人接的作业）：${calls.join(" > ")}`);

  assert.ok(calls.includes("storeLibraryId:9"), "刷新页面后也要落在新库上");
});

test("库名留空：用默认名，别建出一个空名字的库", async () => {
  const { deps, created } = makeDeps();
  await onboarding.startOnboarding({ dir: "E:\\Music", name: "   " }, deps);
  assert.deepEqual(created, [{ name: onboarding.DEFAULT_LIBRARY_NAME, dir: "E:\\Music" }]);
});

test("后端没给 job id：照样切库，但不留一条空作业", async () => {
  const { deps, calls } = makeDeps({ runScan: async () => undefined });
  const r = await onboarding.startOnboarding({ dir: "E:\\Music" }, deps);
  assert.equal(r.jobId, null);
  assert.ok(calls.includes("selectLibrary:9"), "扫描没有作业也要把新库显示出来");
  assert.ok(!calls.some((c) => c.startsWith("rememberScanJob")), "没有作业就不该留记号");
});

test("没填目录：直接拒绝，不去建库", async () => {
  const { deps, calls } = makeDeps();
  await assert.rejects(() => onboarding.startOnboarding({ dir: "   " }, deps));
  assert.deepEqual(calls, [], "空目录不该发任何请求");
});

test("自动化档位设置失败不影响建库结果（它只是默认值）", async () => {
  const { deps, calls } = makeDeps({
    setLevel: async () => {
      calls.push("setLevel");
      throw new Error("后端不认这个接口");
    },
  });
  const r = await onboarding.startOnboarding({ dir: "E:\\Music" }, deps);
  assert.equal(r.libraryId, 9);
  assert.ok(calls.includes("rememberScanJob:42/9"));
});

test("库列表重取失败：可以抛，但不能留下没人接的扫描作业", async () => {
  const { deps, calls } = makeDeps({
    refreshLibraries: async () => {
      calls.push("refreshLibraries");
      throw new Error("网络断了");
    },
  });
  await assert.rejects(() => onboarding.startOnboarding({ dir: "E:\\Music" }, deps));
  assert.ok(!calls.some((c) => c.startsWith("rememberScanJob")), "失败时不留记号，下轮不会再接一次");
});
