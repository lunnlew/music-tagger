const task = await taskSpace("probe-timeline");
const page = task.page("p1");
await page.goto("file:///<LOCAL_WORK>/music-tagger/design/history.html", { timeout: 45000 });
await page.waitForTimeout(700);
const info = await page.evaluate(() => {
  const items = [...document.querySelectorAll(".timeline .tl-item")].slice(0, 2);
  const r = (el) => { const b = el.getBoundingClientRect(); return { t: Math.round(b.top), b: Math.round(b.bottom), h: Math.round(b.height), l: Math.round(b.left), w: Math.round(b.width) }; };
  const out = [];
  for (const it of items) {
    const meta = it.querySelector(".tl-meta");
    const top = it.querySelector(".tl-top");
    const inner = it.firstElementChild && it.children[1];
    out.push({
      item: r(it),
      inner: inner ? r(inner) : null,
      top: top ? r(top) : null,
      meta: meta ? r(meta) : null,
      metaPos: meta ? getComputedStyle(meta).position : null,
      itemDisplay: getComputedStyle(it).display,
      innerPos: inner ? getComputedStyle(inner).position : null,
      innerHeight: inner ? getComputedStyle(inner).height : null,
    });
  }
  return out;
});
console.log(JSON.stringify(info, null, 1));
await task.finish({ keep: [] });