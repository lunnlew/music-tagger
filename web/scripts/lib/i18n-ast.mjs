/// <reference types="node" />
/**
 * 用 TypeScript 编译器 API 扫 `web/src`，收集「会走到 `t()` 上的中文文案」。
 *
 * 为什么用 AST 而不是「按属性名枚举」（#610 第 2 轮验证的教训）：
 * 第一版守卫先看哪些属性名被 `t(<x>.<prop>)` 用过，再收 `prop: "中文"`。
 * 但界面上的字段名走的是另外几条路：
 *   - `t(FIELD_LABEL[p.field] ?? p.field)`：表里是 `{ disc_no: "碟号" }`，
 *     键是**字段名**，与消费处的属性名对不上；
 *   - `extRows: [string, string][] = [["disc_no", "碟号"]]`：元组形态；
 *   - `push("已补", "applied")`：位置实参，之后 `t(r.label)` 渲染。
 * 三种都被漏掉，于是「往字段标签表塞一个缺条键」能静默通过
 * （2026-12-07 第 2 轮验证的反例 B 实测：曲目页当场显示简体，守卫 exit 0）。
 *
 * 现在的口径不看「属性名叫什么」，看**语法位置**：
 *
 * 1. `table`：对象 / 数组字面量里的中文字符串，无论它出现在变量初始化、
 *    函数实参还是别处。字段标签表、扩展字段表、回收区筛选桶都属于这一类。
 * 2. `arg`：交给「标签收集器」的中文字符串（`push("已补", "applied")`）。
 *    这些值随后被 `t(r.label)` 渲染，是词典键。
 *
 * 排除：
 *   - `mockTracks.ts`（假数据：示例曲名 / 歌手名，不该翻译）；
 *   - `t("…")` 自己的第一实参（那是键，由字面量那一路收，避免重复）；
 *   - 注释（AST 天然不含）。
 *
 * **不**收的东西，以及为什么：`setMsg("扫描已开始…")`、`title={cond ? "…" : …}`
 * 这类**根本没经过 `t()`** 的中文串，属于「硬编码中文」——补词典也不会生效，
 * 它们归 `check-i18n.mjs` 规则 2 的棘轮管（见 `testing.md`：两件事不要混）。
 */

import fs from "node:fs";
import path from "node:path";
import ts from "typescript";

const CJK = /[\u4e00-\u9fff]/;

/** 假数据文件：里面的中文是示例曲目名，不是界面文案。 */
const MOCK_FILES = [/mockTracks\.ts$/];

/**
 * 「标签收集器」：这些函数的字符串实参随后会被 `t()` 渲染。
 *
 * 目前只有 JobsPage 的 `push(label, key)`——它把 label 收进
 * `out.push({ label, n })`，界面用 `t(r.label)` 渲染。
 * 往这里加名字要有依据，不能为了过守卫而加。
 */
const LABEL_SINK_CALLEES = new Set(["push"]);

function isMock(file) {
  return MOCK_FILES.some((re) => re.test(file));
}

function walk(dir, acc = []) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) walk(p, acc);
    else if (/\.tsx?$/.test(e.name) && !p.includes(path.join("i18n", "dict."))) acc.push(p);
  }
  return acc;
}

/**
 * @param {string} srcDir 要扫的源码目录
 * @returns {{ key: string, file: string, line: number, kind: "table" | "arg" }[]}
 */
export function collectUiChineseLiterals(srcDir) {
  const out = [];
  for (const file of walk(srcDir)) {
    if (isMock(file)) continue;
    const rel = path.relative(srcDir, file).replace(/\\/g, "/");
    const text = fs.readFileSync(file, "utf8");
    const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);

    const record = (node, kind) => {
      if (!CJK.test(node.text)) return;
      out.push({
        key: node.text,
        file: rel,
        line: sf.getLineAndCharacterOfPosition(node.getStart()).line + 1,
        kind,
      });
    };

    // 对象 / 数组字面量内部（含嵌套）的中文字符串
    const scanLiteralContainer = (node) => {
      if (ts.isStringLiteral(node)) record(node, "table");
      else ts.forEachChild(node, scanLiteralContainer);
    };

    const visit = (node) => {
      if (ts.isObjectLiteralExpression(node) || ts.isArrayLiteralExpression(node)) {
        ts.forEachChild(node, scanLiteralContainer);
        return; // 已经收过整棵子树
      }
      if (ts.isCallExpression(node)) {
        const callee = node.expression;
        const name = ts.isIdentifier(callee)
          ? callee.text
          : ts.isPropertyAccessExpression(callee)
            ? callee.name.text
            : null;
        if (name && LABEL_SINK_CALLEES.has(name)) {
          for (const arg of node.arguments) if (ts.isStringLiteral(arg)) record(arg, "arg");
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(sf);
  }
  return out;
}
