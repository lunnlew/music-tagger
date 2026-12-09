import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #971：库页列表的「已锁定」标识。
 *
 * 这些用例钉的是判定口径：哪些作用域的锁会让某一**行**显示徽标。
 * 口径写错的用户可见后果是——没锁的曲目显示「已锁定」（用户以为自动流程
 * 不会改它，手工去改），或者锁住的曲目不显示（用户不明白为什么没被改写）。
 *
 * 与 `column-samples.test.mjs` 同一套做法：把 .ts 编成 CJS 再 require。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "lock-marks-test");

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "features", "library", "lockMarks.ts")], {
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
      "编译失败：\n" +
        ts.formatDiagnosticsWithColorAndContext(diagnostics, {
          getCanonicalFileName: (f) => f,
          getCurrentDirectory: () => SRC,
          getNewLine: () => "\n",
        }),
    );
  }
  fs.writeFileSync(path.join(OUT, "package.json"), JSON.stringify({ type: "commonjs" }), "utf8");
  return createRequire(import.meta.url)(path.join(OUT, "features", "library", "lockMarks.js"));
}

const { lockedTrackIds, libraryIsLocked, isLockedTrack } = compile();

/** 最小 LockLike：只给判定用到的字段（其余字段与判定无关）。 */
function lock(scope, targetKey, extra = {}) {
  return { id: 1, kind: "business", scope, effect: "readonly", target_key: targetKey, ...extra };
}

test("track 作用域的锁让对应曲目行显示已锁定", () => {
  const ids = lockedTrackIds([lock("track", "7", { track_id: 7 })]);
  assert.deepEqual([...ids], [7]);
});

test("field 作用域的锁也标在曲目行上（track_id 缺失时从 target_key 解析）", () => {
  const withTrackId = lockedTrackIds([lock("field", "9:title", { track_id: 9 })]);
  assert.deepEqual([...withTrackId], [9]);
  // 后端 LEFT JOIN 没命中 track 时 track_id 为 null，只能从 target_key 取冒号前那段
  const fromKey = lockedTrackIds([lock("field", "9:title", { track_id: null })]);
  assert.deepEqual([...fromKey], [9]);
  const fromTrackKey = lockedTrackIds([lock("track", "12", { track_id: null })]);
  assert.deepEqual([...fromTrackKey], [12]);
});

test("库 / 目录 / 专辑作用域不在行上标（列表拿不到行归属，标错比不标更糟）", () => {
  const ids = lockedTrackIds([
    lock("library", "3"),
    lock("dir", "D:/music/rock", { track_id: 4 }),
    lock("album", "叶惠美", { track_id: 5 }),
  ]);
  assert.equal(ids.size, 0);
});

test("解析不出曲目 id 的锁被跳过，不会产生 0 / NaN 之类的假标识", () => {
  const ids = lockedTrackIds([
    lock("track", "not-a-number", { track_id: null }),
    lock("field", "", { track_id: null }),
    lock("field", "abc:title", { track_id: null }),
  ]);
  assert.equal(ids.size, 0);
});

test("同一首曲目被多条锁命中只留一个 id", () => {
  const ids = lockedTrackIds([
    lock("track", "7", { track_id: 7 }),
    lock("field", "7:title", { track_id: 7 }),
    lock("track", "8", { track_id: 8 }),
  ]);
  assert.deepEqual(Array.from(ids).toSorted((a, b) => a - b), [7, 8]);
});

test("空输入 / undefined 返回空集合", () => {
  assert.equal(lockedTrackIds([]).size, 0);
  assert.equal(lockedTrackIds(undefined).size, 0);
  assert.equal(lockedTrackIds(null).size, 0);
});

test("库级锁只对 target_key 等于当前库 id 的库生效", () => {
  const items = [lock("library", "3")];
  assert.equal(libraryIsLocked(items, 3), true);
  // 后端 target_key 是 TEXT，调用方传的是 number：按字符串比较
  assert.equal(libraryIsLocked(items, 4), false);
  assert.equal(libraryIsLocked([], 3), false);
  assert.equal(libraryIsLocked(items, null), false);
  assert.equal(libraryIsLocked(items, 0), false);
});

test("库级锁让每一行都标；逐行集合只标命中的那些", () => {
  assert.equal(isLockedTrack(42, new Set([42]), false), true);
  assert.equal(isLockedTrack(43, new Set([42]), false), false);
  assert.equal(isLockedTrack(43, new Set(), true), true);
  assert.equal(isLockedTrack(43, undefined, false), false);
});
