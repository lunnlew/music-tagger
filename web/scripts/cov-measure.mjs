import { chromium } from "playwright";
const B = "http://127.0.0.1:8092";
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 950 } });
await page.goto(B + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
for (const b of await page.$$("button")) {
  const t = (await b.textContent())?.trim();
  if (t === "登录" || t === "Sign in") { await b.click(); break; }
}
await page.waitForTimeout(2000);
await page.goto(B + "/track/5", { waitUntil: "networkidle" });
await page.waitForTimeout(1500);
// 量按钮是否溢出面板
const m = await page.evaluate(() => {
  const btns = [...document.querySelectorAll(".panel button")].filter((b) => /cover|封面|移除|Remove|写入/i.test(b.textContent || ""));
  const panel = document.querySelector("aside.panel")?.getBoundingClientRect();
  return {
    panelRight: panel ? Math.round(panel.right) : null,
    items: btns.map((b) => {
      const r = b.getBoundingClientRect();
      return { text: (b.textContent || "").trim().slice(0, 12), left: Math.round(r.left), right: Math.round(r.right), clipped: panel ? r.right > panel.right + 1 : null };
    }),
  };
});
console.log(JSON.stringify(m, null, 1));
await page.screenshot({ path: "D:/workspace/music-tagger/target/cover-ui2.png", clip: { x: 940, y: 60, width: 340, height: 320 } });
await browser.close();
