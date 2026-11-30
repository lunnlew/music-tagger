/**
 * 操作线覆盖报告 + 80% 门禁（Iter 6）。
 *
 * 判定「完整测试」：匹配的用例全绿，且该 OL 声明的每个分支都有对应用例。
 * 用例标题约定：[OL-xx:branch] ... —— coverage 靠这个严格标记把用例映射到 OL 分支。
 * 只写 [OL-xx]（如 describe 标题）不算，防止假覆盖。
 *
 * 用法：
 *   npm run test:e2e        # 产出 test-results/junit.xml（CI 自动 junit reporter）
 *   npm run test:coverage   # 读 junit + inventory 出报告；<80% 退出 1
 *
 * 分片：JUNIT 支持逗号分隔多个 junit 文件，合并后判定（CI sharding 用）。
 * 调试：STRICT=0 只报告不拦截（正常 CI/本地默认严格）。
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { operationLines, COVERAGE_DENOMINATOR, validateInventory } from "../inventory/operation-lines.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../..");
const outPath = process.env.OUT || path.join(root, "test-results/coverage-report.json");
// 逗号分隔多个 junit（CI sharding 合并）；任一存在即解析。
const junitPaths = (process.env.JUNIT || path.join(root, "test-results/junit.xml"))
  .split(",")
  .map((p) => p.trim())
  .filter(Boolean);

const errors = validateInventory();
if (errors.length) {
  console.error("清单自检失败：\n" + errors.map((e) => "  - " + e).join("\n"));
  process.exit(2);
}

/** 极简 junit 解析：抓 <testsuite name> 与 <testcase name status>。 */
function parseJunit(xml) {
  const suites = [];
  const suiteRe = /<testsuite\b([^>]*)>/g;
  const caseRe = /<testcase\b([^>]*?)(?:\/>|>([\s\S]*?)<\/testcase>)/g;
  let m;
  while ((m = suiteRe.exec(xml))) {
    const name = /(?:^|\s)name="([^"]*)"/.exec(m[1])?.[1] ?? "";
    const bodyStart = m.index + m[0].length;
    const next = xml.indexOf("</testsuite>", bodyStart);
    const body = xml.slice(bodyStart, next < 0 ? undefined : next);
    const cases = [];
    let c;
    caseRe.lastIndex = 0;
    while ((c = caseRe.exec(body))) {
      const caseName = /(?:^|\s)name="([^"]*)"/.exec(c[1])?.[1] ?? "";
      const failed = /<(failure|error)\b/.test(c[2] ?? "");
      const skipped = /<skipped\b/.test(c[2] ?? "");
      cases.push({ name: caseName, status: failed ? "failed" : skipped ? "skipped" : "passed" });
    }
    suites.push({ name, cases });
  }
  return suites;
}

const suites = junitPaths.flatMap((p) =>
  fs.existsSync(p) ? parseJunit(fs.readFileSync(p, "utf8")) : [],
);
if (suites.length === 0) {
  console.error(`未找到任何 junit 报告：${junitPaths.join(", ")}`);
  console.error("先跑 npm run test:e2e（CI=true 才写 junit）。");
  process.exit(3);
}
const allCases = suites.flatMap((s) => s.cases.map((c) => ({ ...c, spec: s.name })));

const rows = operationLines.map((ol) => {
  // 严格匹配：分支必须显式标注 [OL-xx:branch]。
  // 只用 [OL-xx]（describe 标题里常见）不算——否则一条 describe 会把所有分支假点亮。
  const cases = allCases.filter((c) =>
    c.name.includes(`[${ol.id}:`),
  );
  const branches = ol.branches.map((b) => {
    const marker = `[${ol.id}:${b}]`;
    const hits = cases.filter((c) => c.name.includes(marker));
    const passing = hits.some((c) => c.status === "passed");
    return { branch: b, covered: passing };
  });
  const complete = branches.every((b) => b.covered);
  return {
    id: ol.id,
    name: ol.name,
    risk: ol.risk,
    spec: ol.spec,
    complete,
    branches,
    cases: cases.map((c) => `${c.status}:${c.name}`),
  };
});

const covered = rows.filter((r) => r.complete).length;
const ratio = covered / COVERAGE_DENOMINATOR;
const report = {
  generated_at: new Date().toISOString(),
  denominator: COVERAGE_DENOMINATOR,
  covered,
  ratio: Number(ratio.toFixed(3)),
  threshold: 0.8,
  junit: junitPaths,
  rows,
};

fs.mkdirSync(path.dirname(outPath), { recursive: true });
fs.writeFileSync(outPath, JSON.stringify(report, null, 2), "utf8");

console.log(`操作线覆盖：${covered}/${COVERAGE_DENOMINATOR} (${(ratio * 100).toFixed(1)}%)`);
console.log("".padEnd(60, "-"));
for (const r of rows) {
  const mark = r.complete ? "✓" : "·";
  const missing = r.branches.filter((b) => !b.covered).map((b) => b.branch);
  console.log(`${mark} ${r.id} ${r.name}${missing.length ? "  缺: " + missing.join(",") : ""}`);
}
console.log("".padEnd(60, "-"));
console.log(`报告：${outPath}`);

if (ratio < 0.8) {
  const msg = `覆盖 ${(ratio * 100).toFixed(1)}% < 80% 门禁`;
  if (process.env.STRICT === "0") {
    console.warn(msg + "（STRICT=0，仅警告）");
  } else {
    console.error(msg + " → 失败");
    process.exit(1);
  }
} else {
  console.log("覆盖门禁通过 ✓");
}
