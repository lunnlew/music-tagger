const task = await taskSpace("music-tagger-competitor-issues");
const page = task.page("p1");
const fs = await import("node:fs/promises");

const repos = [
  ["xhongc/music-tag-web", "is%3Aissue"],
  ["metabrainz/picard", "is%3Aissue+sort%3Acomments-desc"],
  ["beetbox/beets", "is%3Aissue+sort%3Acomments-desc"],
  ["puddletag/puddletag", "is%3Aissue"],
  ["KDE/kid3", "is%3Aissue"],
];

const out = {};
for (const [repo, q] of repos) {
  const acc = [];
  for (let p = 1; p <= 3; p++) {
    const url = `https://github.com/${repo}/issues?q=${q}&page=${p}`;
    try {
      await page.goto(url, { timeout: 45000 });
      await page.waitForLoadState("domcontentloaded");
      try {
        await page.waitForSelector('a[href*="/issues/"]', { timeout: 12000 });
      } catch {}
      const items = await page.evaluate(() => {
        const seen = new Set();
        const rows = [];
        for (const a of document.querySelectorAll('a[href*="/issues/"]')) {
          const href = a.getAttribute("href") || "";
          const m = href.match(/\/issues\/(\d+)$/);
          if (!m) continue;
          if (seen.has(href)) continue;
          seen.add(href);
          const text = (a.textContent || "").trim().replace(/\s+/g, " ");
          if (!text) continue;
          rows.push({ n: Number(m[1]), title: text });
        }
        return rows;
      });
      if (!items.length) break;
      acc.push(...items);
      if (items.length < 20) break;
    } catch (e) {
      console.log("ERR", repo, p, String(e).slice(0, 160));
      break;
    }
  }
  const seen = new Set();
  out[repo] = acc.filter((x) => (seen.has(x.n) ? false : (seen.add(x.n), true)));
  console.log(repo, out[repo].length);
}

const file = "<LOCAL_WORK>/music-tagger/research/data/issues-raw.json";
await fs.writeFile(file, JSON.stringify(out, null, 1), "utf8");
console.log("wrote", file);
