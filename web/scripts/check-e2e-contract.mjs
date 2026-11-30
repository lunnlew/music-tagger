#!/usr/bin/env node
/**
 * E2E 契约守卫：静态扫描 web/e2e/**\/*.ts，拦截会让测试体系退化的写法。
 *
 * 规则：
 *  1. 禁止 waitForTimeout（固定 sleep → flaky）
 *  2. 禁止 :has-text( / getByText( 与中文文案 selector（三语一改全红）
 *  3. 禁止硬编码端口/绝对路径（file:///D:、127.0.0.1:NNNN）
 *  4. 每个 test() 标题必须含严格分支标记 [OL-xx:branch]
 *
 * 挂进 npm run build —— 散点脚本时代的教训是「守卫不进 build 就等于没有」。
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "..");
const e2eDir = path.join(root, "e2e");

function walk(dir) {
  const out = [];
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) out.push(...walk(p));
    else if (e.name.endsWith(".ts")) out.push(p);
  }
  return out;
}

const files = fs.existsSync(e2eDir) ? walk(e2eDir) : [];
const problems = [];
for (const file of files) {
  const rel = path.relative(root, file).replaceAll("\\", "/");
  const src = fs.readFileSync(file, "utf8");
  // 去掉行注释与块注释后再检查，注释里的说明文字不算违规
  const withoutBlock = src.replace(/\/\*[\s\S]*?\*\//g, "");
  const lines = withoutBlock.split("\n");

  lines.forEach((line, i) => {
    const n = i + 1;
    const code = line.replace(/\/\/.*$/, ""); // 注释不算
    if (/waitForTimeout\s*\(/.test(code)) problems.push(`${rel}:${n} 禁用 waitForTimeout`);
    if (/:\s*has-text\s*\(/.test(code)) problems.push(`${rel}:${n} 禁用 :has-text(`);
    if (/getByText\s*\(/.test(code)) problems.push(`${rel}:${n} 禁用 getByText（`);
    if (/file:\/\/\/|D:\\\\|127\.0\.0\.1:\d{4,5}/.test(code)) problems.push(`${rel}:${n} 硬编码路径/端口`);
    // 中文文案直接进 locator：只检查 getByRole 括号内，避免误伤 expect() 的中文断言消息
    if (/getByRole\([^)]*[\u4e00-\u9fff][^)]*\)/.test(code)) problems.push(`${rel}:${n} getByRole 含中文文案`);
  });

  // 严格分支标记：test/test.describe 内的 test(...) 标题
  if (rel.includes("/specs/")) {
    const titles = [...src.matchAll(/\btest\s*\(\s*["'`]([^"'`]+)["'`]/g)].map((m) => m[1]);
    for (const title of titles) {
      // 支持静态标记的两种写法：[OL-01:branch] 与模板变量 [OL-30:${view.branch}]
    const okMarker = /\[OL-\d{2}:(?:[a-z0-9-]+|\$\{[^}]+\})\]/.test(title);
    if (!okMarker) {
        problems.push(`${rel} test 标题缺严格标记 [OL-xx:branch]: ${title.slice(0, 60)}`);
      }
    }
  }
}

if (problems.length) {
  console.error(`✗ E2E 契约守卫失败（${problems.length} 处）：`);
  problems.slice(0, 40).forEach((p) => console.error("  " + p));
  if (problems.length > 40) console.error(`  ... 还有 ${problems.length - 40} 处`);
  process.exit(1);
}
console.log(`✓ E2E 契约守卫通过（${files.length} 个文件）`);
