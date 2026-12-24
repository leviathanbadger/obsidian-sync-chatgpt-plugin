// Exercise the production bundle with synthetic samples and a fresh browser profile.
import assert from "node:assert/strict";
import { once } from "node:events";
import { chromium } from "playwright-core";
import { dashboard } from "../server.ts";
import { periods } from "../src/model.ts";

const browser = await chromium.launch({
  channel: process.env.BROWSER_CHANNEL ?? "chrome",
});
const server = (await dashboard()).listen(0, "127.0.0.1");
await once(server, "listening");
try {
  const page = await browser.newPage({
    viewport: { width: 1440, height: 940 },
  });
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (m) => {
    if (m.type() === "error") errors.push(m.text());
  });
  await page.route("**/api/**", async (route) => {
    const range = route.request().url().split("/").at(-1);
    const time = 1767000000;
    const series = (labels, fn) => ({
      labels,
      points: Array.from({ length: 121 }, (_, i) => [
        time - periods[range] + (i * periods[range]) / 120,
        typeof fn === "function" ? fn(i) : fn,
      ]),
    });
    const amount = (i) =>
      Math.abs(
        10 +
          6 * Math.sin(i / 6) +
          4 * Math.sin(i / 2.7) +
          3 * Math.sin(i * 1.9) +
          18 * Math.pow(Math.max(0, Math.sin(i / 9)), 8),
      );
    const data = {
      calls: [
        series({ result: "success" }, amount),
        series({ result: "error" }, (i) => (i % 8 ? 0 : 1)),
      ],
      totals: [
        "search_notes",
        "read_file",
        "list_tasks",
        "get_outline",
        "list_vaults",
        "read_daily_note",
      ].map((tool, i) =>
        series({ tool, result: "success" }, [658, 404, 328, 253, 164, 37][i]),
      ),
      latency: [series({}, (i) => amount(i + 5) * 1.5)],
      targets: ["obsidian-mcp", "media-service"].map((job, i) =>
        series({ job, instance: job + ":8080" }, (n) =>
          n === 32 && i ? 0 : 1,
        ),
      ),
      pages: [series({}, (i) => 2260 + Math.floor(i / 14))],
      memory: [series({}, (i) => 224 + Math.cos(i / 11) + i / 6)],
      ready: [series({ vault: "1" }, 1), series({ vault: "2" }, 1)],
      redis: [series({}, 1)],
      queued: [series({}, 0)],
    };
    data.current = data.targets;
    await route.fulfill({ json: { range, time, failed: [], data } });
  });
  await page.goto("http://127.0.0.1:" + server.address().port);
  await page.waitForSelector(".kpi", { timeout: 8000 }).catch((e) => {
    throw new Error(errors.join(";") || e.message);
  });
  await page.evaluate(() => document.fonts.ready);
  assert.equal(await page.locator("canvas").count(), 5);
  assert.match(await page.locator(".kpi").first().innerText(), /1,844/);
  assert.equal(await page.locator(".target").count(), 2);
  assert.equal(await page.locator(".uptime .red").count(), 1);
  if (process.env.PREVIEW)
    await page.screenshot({ path: process.env.PREVIEW, fullPage: true });
  await page.getByText("24h", { exact: true }).click();
  await page.locator(".plot-key button").first().click();
  assert.equal(
    await page.locator(".plot-key button").first().getAttribute("aria-pressed"),
    "false",
  );
  for (const width of [390, 820, 1120, 1440]) {
    await page.setViewportSize({ width, height: 890 });
    for (const name of [
      "Overview",
      "MCP tools",
      "Vaults",
      "Redis",
      "Media service",
      "Writer",
    ]) {
      await page
        .getByRole("navigation")
        .getByText(name, { exact: true })
        .click();
      await page.waitForSelector("article");
      assert.ok(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
        name + " overflow at " + width,
      );
      if (name === "MCP tools") {
        await page.getByRole("searchbox").fill("search");
        assert.equal(await page.locator("tbody tr").count(), 1);
      }
    }
  }
  assert.deepEqual(errors, []);
  console.log(
    "Dashboard navigation, plots, filtering and responsive layouts passed.",
  );
} finally {
  await browser.close();
  server.close();
}
