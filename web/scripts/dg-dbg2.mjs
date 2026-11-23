import { chromium } from "playwright";
const B = "http://127.0.0.1:8091";
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
const errs = [];
page.on("pageerror", (e) => errs.push(e.message.slice(0, 120)));
await page.goto(B + "/login", { waitUntil: "networkidle" });
await page.fill("input[type='password']", "music");
for (const b of await page.$$("button")) {
  const t = (await b.textContent())?.trim();
  if (t === "登录" || t === "Sign in") { await b.click(); break; }
}
await page.waitForTimeout(2000);
for (const route of ["/library", "/settings", "/settings-sources", "/trash"]) {
  errs.length = 0;
  await page.goto(B + route, { waitUntil: "networkidle" });
  await page.waitForTimeout(1200);
  const h2 = await page.locator("h2").count();
  const len = (await page.locator("body").innerText()).length;
  console.log(route, "| h2:", h2, "| bodyLen:", len, "| errors:", errs.length ? errs[0].slice(0, 60) : "-");
}
await browser.close();
