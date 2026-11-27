// 构建前守卫：主题切换必须与 <meta name="color-scheme"> 同步。
//
// 真实事故：JS 只写 <html data-theme>，浏览器原生 UI（滚动条、表单控件）仍按
// 系统旧 scheme 渲染；且无 JS 时无法回退到系统偏好。指南要求 meta 为真值，
// CSS 用 :has(> head > meta[name="color-scheme"]) 把 meta 映射回 color-scheme。
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const WEB = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
const problems = [];
const read = (rel) => fs.readFileSync(path.join(WEB, rel), "utf8");

const html = read("index.html");
if (!/<meta\s+name=["']color-scheme["']\s+content=["']light dark["']/.test(html)) {
  problems.push("index.html: 缺少 <meta name=\"color-scheme\" content=\"light dark\">");
}
// FOUC 内联脚本必须在 meta 之后、且不能是 module/defer。
const metaAt = html.indexOf('name="color-scheme"');
const scriptEnd = html.indexOf("</script>", metaAt);
const inline = metaAt < 0 || scriptEnd < 0 ? "" : html.slice(metaAt, scriptEnd);
if (/<script[^>]*(type=["']module["']|defer)/.test(inline)) {
  problems.push("index.html: FOUC 脚本不能是 module/defer（必须首帧前同步执行）");
}
if (!/\.content\s*=/.test(inline)) {
  problems.push("index.html: FOUC 脚本未给 meta.content 赋值");
}
if (!/dataset\.theme\s*=/.test(inline)) {
  problems.push("index.html: FOUC 脚本未同步 dataset.theme（首帧配色闪变）");
}

const theme = read("src/theme.ts");
if (!/querySelector(?:<[^>]+>)?\(\s*["']meta\[name=["']?color-scheme/.test(theme) || !/meta\.content\s*=/.test(theme)) {
  problems.push("src/theme.ts: applyTheme 未定位并写入 meta[name=color-scheme].content");
}
if (!/addEventListener\?\.\(["']storage["']|addEventListener\(["']storage["']/.test(theme)) {
  problems.push("src/theme.ts: 未监听 storage 跨标签页同步");
}

const css = read("src/styles/tokens.css");
if (!/color-scheme:\s*light dark/.test(css)) {
  problems.push("src/styles/tokens.css: :root 缺少 color-scheme: light dark 基础声明");
}
if (!/:has\(\s*>\s*head\s*>\s*meta\[name=["']?color-scheme/.test(css)) {
  problems.push("src/styles/tokens.css: 缺少把 meta 映射回 CSS 的 :has() 规则");
}
for (const content of ["dark", "light"]) {
  const rule = `:has(> head > meta[name="color-scheme"][content="${content}"])`;
  if (!css.includes(rule) || !css.includes(`color-scheme: ${content};`)) {
    problems.push(`src/styles/tokens.css: 缺少 content="${content}" 的 color-scheme 映射`);
  }
}

if (problems.length) {
  console.error("\n✗ color-scheme 守卫：发现 " + problems.length + " 处主题与原生 UI 不同步\n");
  for (const p of problems) console.error("  " + p);
  process.exit(1);
}
console.log("✓ color-scheme 守卫通过（meta/CSS/JS 三处同步，含 FOUC 与跨标签页）");
