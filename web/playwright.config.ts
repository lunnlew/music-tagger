import { defineConfig } from "playwright/test";

/**
 * 全系列 E2E 的唯一 runner 配置。
 *
 * - 基址只从 BASE 环境变量读，禁止硬编码端口/绝对路径（旧散点脚本的教训）。
 * - 报告：list（人看）+ junit（coverage gate 读）。
 * - 失败时留 trace + screenshot；CI 重试 2 次，本地不重试。
 * - 默认 desktop 1280×800（设计基准）；mobile project 由 spec 显式 tag 或 full 范围启用。
 */
const baseURL = process.env.BASE;
if (!baseURL) {
  throw new Error(
    "BASE 未设置。请指向一次性 server，例如：BASE=http://127.0.0.1:8092 npm run test:e2e",
  );
}
const isCI = process.env.CI === "true" || process.env.CI === "1";

export default defineConfig({
  testDir: "./e2e/specs",
  timeout: 45_000,
  expect: { timeout: 12_000 },
  fullyParallel: false, // destructive 线共享一次性 server；先串行跑稳，Iter 6 再评估 sharding
  retries: isCI ? 2 : 0,
  workers: 1,
  reporter: isCI
    ? [["list"], ["junit", { outputFile: "test-results/junit.xml" }]]
    : [["list"]],
  use: {
    baseURL,
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
    video: "off",
    locale: "zh-CN",
    // 外部源不发真请求：由 helpers/external-stub 在 spec 里按需放行打桩。
    actionTimeout: 15_000,
  },
  projects: [
    { name: "desktop", use: { viewport: { width: 1280, height: 800 } } },
    {
      // 移动端只跑响应式 spec（它自己会在 390/820/1280/1440 间切换）；
      // 其余功能 spec 不重复跑，避免 destructive 用例执行两次。
      name: "mobile",
      testMatch: /responsive\.spec\.ts/,
      use: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true },
    },
  ],
});
