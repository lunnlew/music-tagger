import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #487 现象 2（验收 1）：批量写入有确认弹窗，但单曲入口「写入文件」直接落盘。
 *
 * 这里钉住统一确认闸 `runWriteFile()` 的语义：
 *   - 空 ids：不弹确认、不提交、不等待；
 *   - 用户取消：不提交、不等待（一个字节都不该落盘）；
 *   - 确认：confirm → apply(ids) → wait(job_id)，结果带上写入首数；
 *   - apply 抛错向上抛（调用点的 try/catch 负责报错）。
 *
 * Dialog.tsx 是 .tsx，node 直接 import 会报 ERR_UNKNOWN_FILE_EXTENSION；
 * 沿用 notification-target.test.mjs 的做法：用 typescript 编译成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "write-confirm-test");

function compileDialog() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "components", "Dialog.tsx")], {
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
  });
  const emitted = program.emit();
  const diagnostics = [
    ...program.getSyntacticDiagnostics(),
    ...program.getSemanticDiagnostics(),
    ...emitted.diagnostics,
  ];
  if (diagnostics.length) {
    throw new Error(
      "Dialog.tsx 编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  // web/package.json 是 "type": "module"，编译产物要按 CJS 解释 → 临时目录自带 package.json
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return path.join(OUT, "components", "Dialog.js");
}

const require = createRequire(import.meta.url);
const dialog = require(compileDialog());

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
});

/** 假依赖：记录每一步的调用与参数，apply 固定回 job_id 42。 */
function recorder({ confirm = true, written = 1 } = {}) {
  const steps = [];
  return {
    steps,
    deps: {
      confirm: async (opts) => {
        steps.push({ step: "confirm", opts });
        return confirm;
      },
      apply: async (ids) => {
        steps.push({ step: "apply", ids });
        return { job_id: 42 };
      },
      wait: async (jobId) => {
        steps.push({ step: "wait", jobId });
        return { written };
      },
    },
  };
}

const input = (ids) => ({
  ids,
  title: "写入文件",
  body: "把「晚风」的标签写进音频文件？会改动音频文件；写盘前会先留快照，可回退。",
  okText: "写入文件",
});

test("用户取消：不提交作业、不等待，结果 confirmed:false", async () => {
  const r = recorder({ confirm: false });
  const out = await dialog.runWriteFile(r.deps, input([7]));

  assert.deepEqual(
    r.steps.map((s) => s.step),
    ["confirm"],
    "取消后只能有确认这一步，apply/wait 一次都不能调用",
  );
  assert.deepEqual(out, { confirmed: false, jobId: null, written: 0 });
});

test("确认：confirm → apply([7]) → wait(42)，返回 {confirmed:true, jobId:42, written:1}", async () => {
  const r = recorder({ written: 1 });
  const out = await dialog.runWriteFile(r.deps, input([7]));

  assert.deepEqual(
    r.steps.map((s) => s.step),
    ["confirm", "apply", "wait"],
    "顺序必须是先确认、再提交、最后等待",
  );
  assert.deepEqual(r.steps[1].ids, [7], "apply 必须只收到这一首的 id");
  assert.equal(r.steps[2].jobId, 42, "wait 必须等 apply 返回的 job_id");
  assert.deepEqual(out, { confirmed: true, jobId: 42, written: 1 });
});

test("确认框拿到调用方给的标题/正文/确认按钮文案", async () => {
  const r = recorder();
  const opts = input([7]);
  await dialog.runWriteFile(r.deps, opts);

  assert.equal(r.steps[0].opts.title, opts.title);
  assert.equal(r.steps[0].opts.body, opts.body);
  assert.equal(r.steps[0].opts.okText, opts.okText);
});

test("空 ids：不弹确认，也不提交/等待", async () => {
  const r = recorder();
  const out = await dialog.runWriteFile(r.deps, input([]));

  assert.equal(r.steps.length, 0, "没有选中任何曲目时不该弹确认，更不该写盘");
  assert.deepEqual(out, { confirmed: false, jobId: null, written: 0 });
});

test("多首：apply 收到完整数组，不丢元素、不改顺序", async () => {
  const r = recorder({ written: 3 });
  const out = await dialog.runWriteFile(r.deps, input([1, 2, 3]));

  assert.deepEqual(r.steps[1].ids, [1, 2, 3]);
  assert.deepEqual(out, { confirmed: true, jobId: 42, written: 3 });
});

test("apply 抛错：异常向上抛给调用点，不吞成「已取消」", async () => {
  const deps = {
    confirm: async () => true,
    apply: async () => {
      throw new Error("后端不可达");
    },
    wait: async () => ({ written: 0 }),
  };
  await assert.rejects(() => dialog.runWriteFile(deps, input([7])), /后端不可达/);
});

// ---------------------------------------------------------------------------
// #487 验收 1 的其余落盘入口（封面写音频等）走同一个闸：runConfirmedAction。
// 这里钉住「取消 = 动作一次都不执行」这条语义；接线（页面真的接上闸）由
// e2e/specs/covers.spec.ts 的 [OL-22:cover-confirm-*] 钉，两边不要互相替代。
// ---------------------------------------------------------------------------

const coverInput = {
  title: "写入音频",
  body: "把封面内嵌进音频文件？会改动音频文件本身；写盘前会先留快照，可回退。",
  okText: "写入音频",
};

/** 假依赖：记录确认调用与动作执行次数。 */
function gateRecorder({ confirm = true } = {}) {
  const calls = { confirm: [], actions: 0 };
  return {
    calls,
    deps: {
      confirm: async (opts) => {
        calls.confirm.push(opts);
        return confirm;
      },
    },
    action: async () => {
      calls.actions += 1;
    },
  };
}

test("落盘确认闸：用户取消 → 动作一次都不执行", async () => {
  const r = gateRecorder({ confirm: false });
  const out = await dialog.runConfirmedAction(r.deps, coverInput, r.action);

  assert.equal(r.calls.confirm.length, 1, "必须先问一次");
  assert.equal(r.calls.actions, 0, "取消后动作不能执行——这就是「不落盘」");
  assert.deepEqual(out, { confirmed: false });
});

test("落盘确认闸：确认 → 动作恰好执行一次", async () => {
  const r = gateRecorder();
  const out = await dialog.runConfirmedAction(r.deps, coverInput, r.action);

  assert.equal(r.calls.actions, 1, "确认后动作恰好一次（不多不少）");
  assert.deepEqual(out, { confirmed: true });
});

test("落盘确认闸：确认框拿到调用方给的标题/正文/确认按钮文案", async () => {
  const r = gateRecorder();
  await dialog.runConfirmedAction(r.deps, coverInput, r.action);

  assert.equal(r.calls.confirm[0].title, coverInput.title);
  assert.equal(r.calls.confirm[0].body, coverInput.body);
  assert.equal(r.calls.confirm[0].okText, coverInput.okText);
});

test("落盘确认闸：动作抛错原样上抛，不吞成「已取消」", async () => {
  const deps = { confirm: async () => true };
  await assert.rejects(
    () =>
      dialog.runConfirmedAction(deps, coverInput, async () => {
        throw new Error("后端不可达");
      }),
    /后端不可达/,
  );
});

