import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import ts from "typescript";

import { fingerprintLine, formatBytes } from "../src/features/library/duplicates.ts";

/**
 * #734（父单 #665 / #658 R5）：重复页指纹那一行的**最终渲染串**。
 *
 * 症状（`origin/main` = `c86812b`）：`#733` 把指纹数值摆到了重复页，纯逻辑层有
 * 14 条断言，但「最终渲染串 + 组件接线」**零覆盖**。验证轮 2 的两个反例都存活：
 *
 *   1. 把 `DuplicatesPage.tsx` 的指纹块改成**永不渲染** → 14/14 仍绿；
 *   2. 把 exact 行的 `size` 传成**原始字节数** → 14/14 仍绿（界面显示「合计 3145728」）。
 *
 * 第 1 轮还真实出过一次「合计 3.0 MB MB」（词条自带 MB，又传了 `formatBytes` 结果），
 * 靠人眼复算才发现，测试没拦住。
 *
 * 这里钉的是**用户能看见的那一行字**：句式、单位、三语同构、以及「没有指纹就不渲染」。
 * 三个反例各自对应下面的一条断言，改坏即红。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "duplicates-fp-line");

// `i18n` 的 `getLang()` 无条件读 localStorage；node 里没有，给个最小桩
// （与 `browse-view.test.mjs` 同一套）。
globalThis.localStorage = {
  getItem: () => null,
  setItem: () => {},
  removeItem: () => {},
  clear: () => {},
  key: () => null,
  length: 0,
};

/**
 * 把真的 `i18n/index.ts` 编译成 CJS 再 require。
 *
 * 为什么不直接 `import { t } from "../src/i18n/index.ts"`：`i18n/index.ts` 内部用的是
 * **无扩展名**相对导入（`./dict.en`），node 的 ESM 解析器解析不到 —— 会
 * `ERR_MODULE_NOT_FOUND`。经 TS 编译成 CJS 后解析交给 TS 自己做，与 `rail-coverage`
 * / `browse-view` 两个既有守卫同一套路。
 *
 * 用**真的** `t()` 而不是 identity 桩，是因为本单验收要断言「三语输出」，identity 桩
 * 下 `dict.en` / `dict.zh-hant` 一条都不会被读到，这两张词典里那条词条写坏也照样绿。
 */
function loadRealT() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "i18n", "index.ts")], {
    outDir: OUT,
    rootDir: SRC,
    module: ts.ModuleKind.CommonJS,
    target: ts.ScriptTarget.ES2022,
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
      "i18n/index.ts 编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  const req = createRequire(import.meta.url);
  const mod = req(path.join(OUT, "i18n", "index.js"));
  return mod.t;
}

const realT = loadRealT();

/** 三语全集：中文是源语言，另两张是词典。 */
const LANGS = ["zh-Hans", "zh-Hant", "en"];

const g = (over = {}) => ({
  key: "exact:1,2",
  count: 2,
  total_bytes: 3 * 1024 * 1024,
  paths: ["lossless/晴天.flac", "mp3/晴天.mp3"],
  track_ids: [1, 2],
  members: [],
  title: "晴天",
  artist: "周杰伦",
  ...over,
});

/** exact 档带指纹的组（`fpDisplay` 由 `buildBuckets` 挂上；这里直接给成品）。 */
const exactGroup = (over = {}) =>
  g({ fp: "c:0123456789abcdef", fpDisplay: "c:0123456789abcdef", fpFull: "c:0123456789abcdef", ...over });

test("#734 确定重复行给「指纹 + 合计体积」，体积走 formatBytes 而不是原始字节", () => {
  const line = fingerprintLine("exact", exactGroup(), "zh-Hans", realT);

  assert.match(line, /指纹完全相同（确定重复）/, `应说清是确定重复：${line}`);
  assert.match(line, /c:0123456789abcdef/, `应带上指纹原值：${line}`);
  // 反例 2：`size` 传原始字节时这一条先红（界面会显示「合计 3145728」）。
  assert.match(line, /合计 3\.0 MB/, `体积必须是 formatBytes 的结果：${line}`);
  assert.ok(
    !line.includes(String(3 * 1024 * 1024)),
    `原始字节数不该出现在界面上：${line}`,
  );
  // 第 1 轮真实出过的 bug：词条自带 MB，又传了 formatBytes 结果 ⇒「3.0 MB MB」。
  assert.ok(!/MB\s*MB/.test(line), `单位不得重复（第 1 轮的真实 bug）：${line}`);
});

test("#734 同一录音行说「同一录音」，不冒充「确定重复」也不报合计体积", () => {
  const line = fingerprintLine(
    "acoustic",
    g({ key: "acoustic:1,2", fp: "cp:0123456789abcdef", fpDisplay: "cp:0123456789abcdef" }),
    "zh-Hans",
    realT,
  );

  assert.match(line, /同一录音/, `acoustic 档应说「同一录音」：${line}`);
  assert.ok(!line.includes("确定重复"), `同一录音不是确定重复：${line}`);
  assert.ok(!line.includes("合计"), `同一录音档没有「合计体积」这回事：${line}`);
});

test("#734 没有指纹的组返回空串——组件据此不渲染那一行", () => {
  // 反例 1 的第一半：只要这个函数在「无指纹」时返回空串，组件里的 `{fpLine && …}`
  // 就不会画出空 div。返回非空（例如回落到 key 原文）会让疑似重复组多出一行空文案。
  assert.equal(fingerprintLine("meta", g({ key: "meta:3,4", fp: undefined }), "zh-Hans", realT), "");
  assert.equal(fingerprintLine("exact", g({ fp: "", fpDisplay: "" }), "zh-Hans", realT), "");
  assert.equal(fingerprintLine("acoustic", g({ fp: null, fpDisplay: null }), "en", realT), "");
});

test("#734 三语各自落到自己的词典，且都没有未替换的占位符", () => {
  for (const lang of LANGS) {
    const exact = fingerprintLine("exact", exactGroup(), lang, realT);
    assert.ok(exact.length > 0, `${lang} 不该是空串`);
    // 占位符没被替换是「词典有词条但调用方没喂值」的典型症状。
    assert.ok(!exact.includes("{fp}"), `${lang} 的 {fp} 未被替换：${exact}`);
    assert.ok(!exact.includes("{size}"), `${lang} 的 {size} 未被替换：${exact}`);
    assert.ok(exact.includes("c:0123456789abcdef"), `${lang} 应带上指纹：${exact}`);
    assert.ok(exact.includes("3.0 MB"), `${lang} 应带上体积：${exact}`);
    assert.ok(!/MB\s*MB/.test(exact), `${lang} 单位重复：${exact}`);
  }

  // 三语必须真的不同（都命中 dict），否则「支持三语」是空话：
  // 简体是源语言、繁体与英文各有词条。只要有一张词典漏了这条词条，`t()` 会原样
  // 返回中文 key，那时 zh-Hant / en 会与 zh-Hans 完全相等。
  const hans = fingerprintLine("exact", exactGroup(), "zh-Hans", realT);
  const hant = fingerprintLine("exact", exactGroup(), "zh-Hant", realT);
  const en = fingerprintLine("exact", exactGroup(), "en", realT);
  assert.notEqual(hant, hans, `繁体应有自己的译文（dict.zh-hant 漏词条时会退回中文 key）：${hant}`);
  assert.notEqual(en, hans, `英文应有自己的译文（dict.en 漏词条时会退回中文 key）：${en}`);
  // 具体锚点：英文与繁体各含一个只可能来自词典的字/词。
  assert.match(en, /Fingerprint identical/i, `英文译文不对：${en}`);
  assert.match(hant, /指紋/, `繁体译文不对：${hant}`);
});

test("#734 指纹展示串缺省时从 fp 现算，行为与 buildBuckets 一致", () => {
  // `buildBuckets` 会给每组挂 `fpDisplay`；但 `fingerprintLine` 不能假设调用方一定
  // 走过 `buildBuckets`（组件里 `current` 也可能来自别处）。缺 `fpDisplay` 时
  // 必须与 `shortFingerprint` 同口径，否则长 Chromaprint 会把排版冲散。
  const long = "cp:0123456789abcdef0123456789abcdef0123456789";
  const fromFp = fingerprintLine("acoustic", g({ fp: long }), "zh-Hans", realT);
  assert.ok(
    fromFp.includes("cp:0123456789abcdef…"),
    `缺 fpDisplay 时应按 shortFingerprint 截断到 16 字符：${fromFp}`,
  );
  assert.ok(!fromFp.includes(long), `完整 Chromaprint 不该进正文：${fromFp}`);
});

test("#734 体积格式化与文案单位同源（3 MiB → 3.0 MB，不是 3145728）", () => {
  // 这条是反例 2 的纯逻辑对照：把 `fingerprintLine` 里的 `formatBytes(...)` 去掉，
  // 上一组测试先红；这一条单独钉住「源头的 formatBytes 就是对的」，
  // 免得将来有人为了修文案去改 formatBytes。
  assert.equal(formatBytes(3 * 1024 * 1024), "3.0 MB");
  assert.equal(formatBytes(0), "0 B");
  assert.equal(formatBytes(Number.NaN), "0 B");
});
