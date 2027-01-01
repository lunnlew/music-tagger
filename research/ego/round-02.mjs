const task = await taskSpace("music-tagger-competitor-issues");
const page = task.page("p1");
const fs = await import("node:fs/promises");

const out = { debug: {}, issueBodies: [] };

// --- 1. Picard issues: diagnose + extract ---
try {
  await page.goto("https://github.com/metabrainz/picard/issues", { timeout: 60000 });
  await page.waitForLoadState("networkidle").catch(() => {});
  await page.waitForTimeout(2500);
  out.debug.picard = {
    url: await page.url(),
    title: await page.title(),
    links: await page.evaluate(() => document.querySelectorAll('a[href*="/issues/"]').length),
    bodyLen: await page.evaluate(() => document.body.innerText.length),
    head: await page.evaluate(() => document.body.innerText.slice(0, 600)),
  };
  // fallback: search page
  if (out.debug.picard.links < 3) {
    await page.goto(
      "https://github.com/search?q=repo%3Ametabrainz%2Fpicard+is%3Aissue&type=issues&s=comments&o=desc",
      { timeout: 60000 },
    );
    await page.waitForTimeout(2500);
    out.debug.picardSearch = {
      url: await page.url(),
      title: await page.title(),
      head: (await page.evaluate(() => document.body.innerText)).slice(0, 1200),
    };
  }
} catch (e) {
  out.debug.picardError = String(e).slice(0, 300);
}

// --- 2. Selected issue bodies (user stories) ---
const targets = [
  ["xhongc/music-tag-web", 684],
  ["xhongc/music-tag-web", 658],
  ["xhongc/music-tag-web", 661],
  ["xhongc/music-tag-web", 620],
  ["xhongc/music-tag-web", 674],
  ["beetbox/beets", 1593],
  ["puddletag/puddletag", 998],
];

for (const [repo, n] of targets) {
  try {
    await page.goto(`https://github.com/${repo}/issues/${n}`, { timeout: 45000 });
    await page.waitForTimeout(1200);
    const info = await page.evaluate(() => {
      const h1 = document.querySelector("h1")?.innerText || "";
      const body =
        document.querySelector('[data-testid="issue-body"]')?.innerText ||
        document.querySelector("article")?.innerText ||
        document.body.innerText;
      return { h1: h1.trim(), body: body.trim().slice(0, 2200) };
    });
    out.issueBodies.push({ repo, n, ...info });
    console.log("ok", repo, n);
  } catch (e) {
    console.log("err", repo, n, String(e).slice(0, 120));
  }
}

const file = "<LOCAL_WORK>/music-tagger/research/data/issues-bodies.json";
await fs.writeFile(file, JSON.stringify(out, null, 1), "utf8");
console.log("wrote", file);
console.log(JSON.stringify(out.debug).slice(0, 1500));
