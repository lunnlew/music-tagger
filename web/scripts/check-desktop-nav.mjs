// 构建前守卫：桌面端前端由 tauri:// 资源协议提供，**原生 <a href> 导航会 400**。
//
// 真实事故（2026-11-25）：LibrarySwitcher / Brand / OfflineBanner 三处用了
// `<a href="/settings-library">`，浏览器端正常（dev server 认路径），
// 桌面端点击只闪一下不跳转 —— 请求 tauri://localhost/settings-library 被拒。
// 三类人（写代码的、review 的、跑回归的）都没发现，因为浏览器端测不出来。
//
// 这个脚本在 `npm run build` 之前跑，把这些写法挡在提交/发版之前。
import fs from "node:fs";
import path from "node:path";

const ROOT = path.join(process.cwd(), "src");
const problems = [];

/** 递归收集 .ts/.tsx */
function walk(dir) {
  const out = [];
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) out.push(...walk(p));
    else if (/\.(ts|tsx)$/.test(e.name) && !/\.test\.|\.spec\./.test(e.name)) out.push(p);
  }
  return out;
}

for (const file of walk(ROOT)) {
  const rel = path.relative(process.cwd(), file).replace(/\\/g, "/");
  const src = fs.readFileSync(file, "utf8");
  const lines = src.split("\n");

  lines.forEach((line, i) => {
    // 跳过注释行
    const trimmed = line.trim();
    if (trimmed.startsWith("//") || trimmed.startsWith("*") || trimmed.startsWith("/*")) return;

    // 1) 原生 <a href="...">（站内路径）
    const m = line.match(/<a\b[^>]*\bhref\s*=\s*["']([^"']+)["']/);
    if (m) {
      const href = m[1];
      const external = /^(https?:)?\/\//.test(href) || href.startsWith("mailto:") || href.startsWith("#");
      if (!external) {
        problems.push(`${rel}:${i + 1}  原生 <a href="${href}"> —— 桌面端会 400，改用 <Link to="...">`);
      }
    }

    // 2) location.href / window.location 赋值（整页跳转，桌面端同样丢路由）
    if (/\b(window\.)?location\.href\s*=/.test(line) || /\bwindow\.location\s*=/.test(line)) {
      problems.push(`${rel}:${i + 1}  location.href 赋值 —— 桌面端整页跳转会失败，改用 useNavigate()`);
    }
  });
}

if (problems.length) {
  console.error("\n✗ 桌面端导航守卫：发现 " + problems.length + " 处会导致「点击不跳转」的写法\n");
  for (const p of problems) console.error("  " + p);
  console.error("\n  桌面端前端由 tauri:// 资源协议提供，任何真实路径请求都返回 400。");
  console.error("  站内导航统一用 react-router 的 <Link> / useNavigate()。\n");
  process.exit(1);
}
console.log("✓ 桌面端导航守卫通过（没有原生 <a href> / location.href 跳转）");
