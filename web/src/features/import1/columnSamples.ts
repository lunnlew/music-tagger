/**
 * #954：导入向导第 3 步「样例值」必须代表**整列**，不能只看第一行。
 *
 * 旧写法取 `parsed[0]`：第一首没有 ISRC / 条码 / 年份时那一列显示「—」，
 * 用户据此以为列映射错了，而后面几百行其实都有值。这里逐列扫全部数据行，
 * 取第一个非空值；整列都空才返回空串（界面继续显示「—」）。
 *
 * 纯函数、无 IO、无 React：既给页面用，也给 `web/scripts/column-samples.test.mjs`
 * 在 base / head 上做父子对比。
 */
export function columnSamples(
  header: readonly string[],
  rows: readonly (readonly string[])[],
): string[] {
  const samples: string[] = [];
  for (let i = 0; i < header.length; i += 1) {
    let found = "";
    for (const row of rows) {
      const value = row[i] ?? "";
      if (value.trim() !== "") {
        found = value;
        break;
      }
    }
    samples.push(found);
  }
  return samples;
}
