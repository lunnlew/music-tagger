import test, { after, beforeEach } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

/**
 * #1046：桌面通知开关、新未读筛选与发送降级的行为测试。
 *
 * 编译 `src/lib/desktopNotify.ts`（连带 tauri.ts）成 CJS，只替换
 * window.__TAURI_INTERNALS__ / Notification 两个全局来做桩。
 */

const WEB = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC = path.join(WEB, "src");
const OUT = path.join(WEB, ".tmp", "desktop-notify-test");

function compile() {
  fs.rmSync(OUT, { recursive: true, force: true });
  const program = ts.createProgram([path.join(SRC, "lib", "desktopNotify.ts")], {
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
  const req = createRequire(import.meta.url);
  return req(path.join(OUT, "lib", "desktopNotify.js"));
}

const lib = compile();

const store = new Map();
globalThis.localStorage = {
  getItem: (k) => (store.has(k) ? store.get(k) : null),
  setItem: (k, v) => store.set(k, String(v)),
  removeItem: (k) => store.delete(k),
  clear: () => store.clear(),
};

beforeEach(() => {
  store.clear();
  globalThis.window = {};
  delete globalThis.Notification;
});

after(() => {
  fs.rmSync(OUT, { recursive: true, force: true });
  delete globalThis.window;
  delete globalThis.Notification;
  delete globalThis.localStorage;
});

test("pickNewUnread：首次只建基线，不补弹历史未读；之后只返回更大 id 的未读且不重复", () => {
  const items = [
    { id: 5, title: "扫描完成", body: "a", read_at: null },
    { id: 3, title: "旧通知", body: null, read_at: null },
  ];
  const first = lib.pickNewUnread(items, null);
  assert.deepEqual(first.fresh, []);
  assert.equal(first.nextSeenId, 5);

  const more = [
    ...items,
    { id: 7, title: "新完成", body: "b", read_at: null },
    { id: 6, title: "已读", body: null, read_at: 100 },
  ];
  const second = lib.pickNewUnread(more, first.nextSeenId);
  assert.deepEqual(
    second.fresh.map((i) => i.id),
    [7],
    "只弹新出现的未读（id>5 且未读）",
  );
  assert.equal(second.nextSeenId, 7);
  const again = lib.pickNewUnread(more, second.nextSeenId);
  assert.deepEqual(again.fresh, [], "同一条通知只弹一次");
  assert.equal(again.nextSeenId, 7);
});

test("notificationRefetchOptions：桌面通知开启走后台 3s 轮询，关闭保持 15s 前台轮询（R151/#1085）", () => {
  assert.deepEqual(lib.notificationRefetchOptions(true), {
    refetchInterval: 3000,
    refetchIntervalInBackground: true,
  });
  assert.deepEqual(lib.notificationRefetchOptions(false), {
    refetchInterval: 15000,
    refetchIntervalInBackground: false,
  });
});

test("开关默认：网页端关、桌面端开；显式 1/0 覆盖默认", () => {
  assert.equal(lib.desktopNotifyEnabled(), false);
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async () => null } };
  assert.equal(lib.desktopNotifyEnabled(), true);
  lib.setDesktopNotifyEnabled(false);
  assert.equal(lib.desktopNotifyEnabled(), false, "显式关优先于桌面默认开");
  globalThis.window = {};
  lib.setDesktopNotifyEnabled(true);
  assert.equal(lib.desktopNotifyEnabled(), true, "显式开在网页端也生效");
});

test("subscribeDesktopNotify：偏好变化通知订阅者，取消订阅后不再通知（#1085）", () => {
  let calls = 0;
  const unsubscribe = lib.subscribeDesktopNotify(() => {
    calls += 1;
  });
  lib.setDesktopNotifyEnabled(true);
  assert.equal(calls, 1);
  unsubscribe();
  lib.setDesktopNotifyEnabled(false);
  assert.equal(calls, 1, "取消订阅后不应再收到通知");
});

test("桌面壳：开启时调 plugin:notification|notify，关闭时不调用", async () => {
  const calls = [];
  globalThis.window = {
    __TAURI_INTERNALS__: {
      invoke: async (cmd, args) => {
        calls.push({ cmd, args });
        return null;
      },
    },
  };
  const ok = await lib.sendDesktopNotification("扫描完成", "434 个音频");
  assert.equal(ok, true);
  assert.deepEqual(calls, [
    {
      cmd: "plugin:notification|notify",
      args: { options: { title: "扫描完成", body: "434 个音频" } },
    },
  ]);
  store.set(lib.DESKTOP_NOTIFY_PREF, "0");
  assert.equal(await lib.sendDesktopNotification("不会发", ""), false);
  assert.equal(calls.length, 1, "关闭开关后不得再调 notify");
});

test("浏览器：已授权才用 Notification，未授权/不支持安静降级", async () => {
  const shown = [];
  class FakeNotification {
    static permission = "granted";
    static async requestPermission() {
      return "granted";
    }
    constructor(title, opts) {
      shown.push({ title, opts });
    }
  }
  globalThis.Notification = FakeNotification;
  store.set(lib.DESKTOP_NOTIFY_PREF, "1");
  assert.equal(await lib.sendDesktopNotification("完成", "正文"), true);
  assert.deepEqual(shown, [{ title: "完成", opts: { body: "正文" } }]);

  FakeNotification.permission = "default";
  assert.equal(await lib.sendDesktopNotification("未授权", ""), false);
  assert.equal(shown.length, 1, "未授权不能创建 Notification");

  delete globalThis.Notification;
  assert.equal(await lib.sendDesktopNotification("无 API", ""), false);
  assert.equal(lib.notificationSupport(), "none");
});

test("权限申请：桌面端恒放行；浏览器走 requestPermission；无 API 返回 false", async () => {
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async () => null } };
  assert.equal(await lib.requestDesktopNotifyPermission(), true);
  globalThis.window = {};

  let asked = 0;
  class FakeNotification {
    static permission = "default";
    static async requestPermission() {
      asked++;
      return "denied";
    }
  }
  globalThis.Notification = FakeNotification;
  assert.equal(await lib.requestDesktopNotifyPermission(), false);
  assert.equal(asked, 1);
  FakeNotification.permission = "granted";
  assert.equal(await lib.requestDesktopNotifyPermission(), true);

  delete globalThis.Notification;
  assert.equal(await lib.requestDesktopNotifyPermission(), false);
});
