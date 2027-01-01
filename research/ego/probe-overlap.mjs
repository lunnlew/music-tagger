const task = await taskSpace("probe-overlap");
const page = task.page("p1");

const targets = [
  ["organize.html", ".report-row:not(.head) > .p", ".report-row:not(.head) > span:last-child"],
  ["encoding.html", ".enc-row:not(.head) > .f", ".enc-row:not(.head) > .bad"],
];

const out = {};
for (const [file, pSel, bSel] of targets) {
  await page.goto("file:///<LOCAL_WORK>/music-tagger/design/" + file, { timeout: 45000 });
  await page.waitForTimeout(700);
  const info = await page.evaluate(({ pSel, bSel }) => {
    const row = document.querySelector(pSel)?.parentElement;
    const p = document.querySelector(pSel + ":nth-of-type(2)") || document.querySelector(pSel);
    const b = document.querySelector(bSel + ":nth-of-type(2)") || document.querySelector(bSel);
    const cs = row ? getComputedStyle(row) : null;
    const rect = (el) => { const r = el.getBoundingClientRect(); return { x: Math.round(r.x), w: Math.round(r.width), text: (el.textContent || "").slice(0, 14) }; };
    return {
      display: cs ? cs.display : null,
      flexWrap: cs ? cs.flexWrap : null,
      overflowP: p ? getComputedStyle(p).overflow : null,
      p: p ? rect(p) : null,
      b: b ? rect(b) : null,
      gap: p && b ? Math.round(b.getBoundingClientRect().x - (p.getBoundingClientRect().x + p.getBoundingClientRect().width)) : null,
    };
  }, { pSel, bSel });
  out[file] = info;
}
console.log(JSON.stringify(out, null, 1));
await task.finish({ keep: [] });