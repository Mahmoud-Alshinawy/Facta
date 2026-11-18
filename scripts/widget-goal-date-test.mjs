// Offline action-date checks for both goal widgets; build apps/widgets first.
// No native app is launched and the Tauri calls below are in-memory fixtures.
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const { chromium } = createRequire(import.meta.url)(process.env.FACTA_PLAYWRIGHT_MODULE ?? "playwright");
const dir = path.join(root, "apps/widgets/dist");
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".woff": "font/woff", ".woff2": "font/woff2" };
const server = http.createServer((req, res) => {
  const pathname = decodeURIComponent(new URL(req.url, "http://localhost").pathname);
  const file = path.join(dir, pathname === "/" ? "index.html" : pathname);
  if (!file.startsWith(dir + path.sep) || !fs.existsSync(file) || !fs.statSync(file).isFile()) { res.writeHead(404); res.end(); return; }
  res.writeHead(200, { "Content-Type": types[path.extname(file)] ?? "application/octet-stream" });
  fs.createReadStream(file).pipe(res);
});
let browser;
try {
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  browser = await chromium.launch({ headless: true, ...(process.env.FACTA_BROWSER_EXECUTABLE ? { executablePath: process.env.FACTA_BROWSER_EXECUTABLE } : {}) });
  const errors = [];
  for (const [instant, expected] of [["2026-10-23T23:59:00+03:00", "2026-10-23"], ["2026-10-24T00:05:00+03:00", "2026-10-24"]]) {
    for (const type of ["tasks", "dayview"]) {
      const context = await browser.newContext({ viewport: { width: 420, height: 600 }, timezoneId: "Asia/Riyadh" });
      await context.route("**/*", route => new URL(route.request().url()).hostname === "127.0.0.1" ? route.continue() : route.abort());
      const page = await context.newPage();
      page.on("pageerror", error => errors.push(error.message));
      await page.clock.install({ time: new Date(instant) });
      await page.addInitScript(() => {
        window.__actions = [];
        const date = new Date(), pad = n => String(n).padStart(2, "0");
        const local = `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
        const goal = { id: "33333333-3333-4333-8333-333333333333", title: "Widget date fixture", date: local, time: `${pad(date.getHours())}:${pad(date.getMinutes())}`, repeat: "daily", completed: false, completedDates: [] };
        window.__TAURI_INTERNALS__ = { metadata: { currentWindow: { label: "widget-date-test" }, currentWebview: { label: "widget-date-test" } },
          invoke: async (command, args) => {
            if (command === "read_shared_data") return { user_id: "11111111-1111-4111-8111-111111111111", exported_at_ms: Date.now(), goals: [goal], events: [], config: { widgets: [] } };
            if (command === "write_action") window.__actions.push(JSON.parse(args.actionJson));
            return null;
          },
        };
      });
      await page.goto(`http://127.0.0.1:${server.address().port}/?widget=${type}&theme=light&translucent=false`, { waitUntil: "networkidle" });
      const toggle = type === "tasks" ? page.getByRole("button", { name: "Widget date fixture" }) : page.getByRole("checkbox", { name: /Widget date fixture/ });
      await toggle.click();
      await page.waitForFunction(() => window.__actions.length === 1);
      const action = await page.evaluate(() => window.__actions[0]);
      assert.equal(action.type, "toggle_goal");
      assert.equal(action.date, expected, `${type} captures the optimistic local date`);
      assert.equal(action.goal_id, "33333333-3333-4333-8333-333333333333");
      assert.equal(action.user_id, "11111111-1111-4111-8111-111111111111");
      assert.match(action.id, /^[0-9a-f-]{36}$/);
      if (type === "dayview") assert.equal(await toggle.getAttribute("aria-checked"), "true");
      else {
        assert.ok(await page.getByText("Widget date fixture", { exact: true }).evaluate(el => el.classList.contains("line-through")));
        assert.equal(await page.getByText("1/1 completed", { exact: true }).count(), 1);
      }
      await context.close();
    }
  }
  assert.deepEqual(errors, []);
  console.log("Both widgets send the optimistic local date at 23:59 and 00:05 (4 browser cases passed).");
} finally { await browser?.close(); await new Promise(resolve => server.close(resolve)); }
