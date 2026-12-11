import { defineConfig } from "playwright/test";

/**
 * 一次性 UI 审计的独立 runner（**不是 CI 门禁**）。
 *
 * 为什么不放在 `e2e/specs`：那里受 `scripts/check-e2e-contract.mjs` 约束——
 * 禁止文案型选择器、每条用例必须挂 `[OL-xx:branch]`。审计脚本的职责是
 * 「用 zh-CN 界面文案快速扫全部控件」，与三语契约天然冲突；把 1000 行审计
 * 塞进门禁会逼着守卫放宽，反而伤害回归体系。
 *
 * 因此：审计归 `audits/`，用本配置单独跑；任何值得长期保留的断言，
 * 必须改写为 testid 版本放进 `e2e/specs`（见 ui-fixes-2026-12-11.spec.ts）。
 *
 * 用法：BASE=http://127.0.0.1:8092 npm run test:audit
 */
const baseURL = process.env.BASE;
if (!baseURL) {
  throw new Error("BASE 未设置。请指向一次性 server，例如：BASE=http://127.0.0.1:8092 npm run test:audit");
}

export default defineConfig({
  testDir: "./audits",
  timeout: 45_000,
  expect: { timeout: 12_000 },
  fullyParallel: false,
  workers: 1,
  reporter: [["list"]],
  use: {
    baseURL,
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
    locale: "zh-CN",
    actionTimeout: 15_000,
  },
  projects: [{ name: "desktop", use: { viewport: { width: 1280, height: 800 } } }],
});
