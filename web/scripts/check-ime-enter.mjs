// 构建前守卫：自定义 Enter 提交必须做 IME 组合判定。
//
// 真实风险：中文/日文/韩文输入法用 Enter 确认候选字时，keydown 的 key 也是
// "Enter"。如果自定义 handler 直接提交/跳转，会在组合尚未结束时提交半截文本。
// isComposing 覆盖 Chrome/Firefox；keyCode === 229 覆盖 Safari 乱序 bug
// （compositionend 先于确认 Enter 到达时 isComposing 已被重置为 false）。
// 命令面板、搜索框、对话框字段、内联输入都属于同一类风险点。
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "src");
const TARGETS = [
  { file: "features/library/JobDrawer.tsx", submit: "saveScope(" },
  { file: "components/Dialog.tsx", submit: "submit()" },
  { file: "components/CommandPalette.tsx", submit: "choose(" },
];
const ENTER = /e\.key\s*===\s*["']Enter["']/;
const isComment = (line) => /^\s*(\/\/|\/\*|\*)/.test(line);

const problems = [];

for (const { file, submit } of TARGETS) {
  const abs = path.join(ROOT, file);
  const rel = `src/${file}`;
  if (!fs.existsSync(abs)) {
    problems.push(`${rel}: 文件不存在`);
    continue;
  }
  const lines = fs.readFileSync(abs, "utf8").split("\n");
  let inspected = 0;
  lines.forEach((line, i) => {
    if (!ENTER.test(line) || isComment(line)) return;
    // 只看 Enter 分支内的非注释代码；提交动作必须在 IME 守卫之后。
    const window = lines.slice(i, i + 7).map((l) => (isComment(l) ? "" : l));
    const submitAt = window.findIndex((l) => l.includes(submit));
    if (submitAt < 0) return;
    inspected++;
    const guardAt = window.findIndex(
      (l) => /(isComposing|keyCode\s*===\s*229)/.test(l) && /\breturn\b/.test(l),
    );
    if (guardAt < 0 || guardAt > submitAt) {
      problems.push(
        `${rel}:${i + 1}  Enter 提交缺少先于提交的 IME 组合判定 return` +
          `（isComposing + keyCode === 229）`,
      );
    }
  });
  if (inspected === 0) problems.push(`${rel}: 未定位到任何 Enter 提交分支，请检查守卫目标`);
}

if (problems.length) {
  console.error("\n✗ IME Enter 提交守卫：发现 " + problems.length + " 处会在输入法组合中误提交/误跳转\n");
  for (const p of problems) console.error("  " + p);
  console.error("\n  在 Enter 分支先 preventDefault()，再 if (isComposing || keyCode === 229) return;\n");
  process.exit(1);
}
console.log("✓ IME Enter 提交守卫通过（三处自定义 Enter 提交均做组合判定）");
