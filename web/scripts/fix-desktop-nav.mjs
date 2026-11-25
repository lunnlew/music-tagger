// 把 src 下所有站内 <a href="..."> 改成 react-router <Link to="...">
import fs from "node:fs";
import path from "node:path";

const ROOT = path.join(process.cwd(), "src");
const changed = [];

function walk(dir) {
  const out = [];
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) out.push(...walk(p));
    else if (/\.tsx$/.test(e.name)) out.push(p);
  }
  return out;
}

for (const file of walk(ROOT)) {
  const rel = path.relative(process.cwd(), file).replace(/\\/g, "/");
  let src = fs.readFileSync(file, "utf8");
  const before = src;

  // 1) <a ... href="/x" ...>   ->  <Link ... to="/x" ...>
  //    </a> 结束标签暂时标记成 </LINK_CLOSE>，最后统一换
  src = src.replace(/<a\b([^>]*?)\bhref=(["'])(\/[^"']*)\2([^>]*?)>/g, (m, pre, q, href, post) => {
    // 忽略注释行内的（极少见，交给守卫再报）
    return `<Link${pre}to=${q}${href}${q}${post}>`;
  });

  // 2) 只替换「由上面改动引入」的那个 </a>：数量对齐
  const openCount = (src.match(/<Link\b/g) || []).length;
  const origLinkCount = (before.match(/<Link\b/g) || []).length;
  const added = openCount - origLinkCount;
  if (added > 0) {
    let replaced = 0;
    src = src.replace(/<\/a>/g, (m) => {
      if (replaced < added) { replaced++; return "</Link>"; }
      return m;
    });
  }

  if (src !== before) {
    // 3) 确保引入了 Link
    if (!/import\s*\{[^}]*\bLink\b[^}]*\}\s*from\s*["']react-router-dom["']/.test(src)) {
      const hasRouterImport = /import\s*\{([^}]*)\}\s*from\s*["']react-router-dom["'];?/.exec(src);
      if (hasRouterImport) {
        src = src.replace(hasRouterImport[0], `import { ${hasRouterImport[1].trim()}, Link } from "react-router-dom";`);
      } else {
        // 插到第一条 import 之后
        const firstImport = src.match(/^import[^\n]*\n/m);
        const ins = `import { Link } from "react-router-dom";\n`;
        src = firstImport ? src.replace(firstImport[0], firstImport[0] + ins) : ins + src;
      }
    }
    fs.writeFileSync(file, src, "utf8");
    changed.push(`${rel}  (${added} 处)`);
  }
}

console.log(changed.length ? "已改写:\n  " + changed.join("\n  ") : "没有需要改的");
