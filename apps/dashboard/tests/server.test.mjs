import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { once } from "node:events";
import { queries } from "../queries.ts";
import { periods, views } from "../src/model.ts";

test("Only bounded preset views and counter-aware expressions are exposed", () => {
  for (const range of Object.keys(periods)) {
    for (const view of Object.keys(views)) {
      const group = queries(view, range, 15);
      assert.equal(Object.keys(group).length === 0, view === "writer");
      for (const query of Object.values(group)) {
        if (query.expr.includes("_total"))
          assert.match(query.expr, /increase\(|rate\(/);
      }
    }
  }
  const slow = queries("overview", "1h", 120);
  assert.match(slow.calls.expr, /\[480s\]/);
  assert.match(slow.targets.expr, /min_over_time/);
  assert.match(slow.latency.expr, /histogram_quantile/);
  assert.match(slow.totals.expr, /\[1h\]/);
});

test("Dashboard serves local assets and fixed read-only reports, coalesces requests and keeps gaps", async (t) => {
  const seen = [];
  const mock = createServer((req, res) => {
    const url = new URL(req.url, "http://localhost");
    seen.push(url);
    const expr = url.searchParams.get("query");
    if (expr.includes("redis_up"))
      return res.writeHead(500).end("sensitive provider failure");
    const history = url.pathname.endsWith("query_range");
    const row = {
      metric: { job: "test" },
      ...(history
        ? {
            values: [
              [1, "0"],
              [2, "NaN"],
              [3, "12.25"],
            ],
          }
        : { value: [1, "1"] }),
    };
    res.end(JSON.stringify({ status: "success", data: { result: [row] } }));
  }).listen(0, "127.0.0.1");
  await once(mock, "listening");
  t.after(() => mock.close());
  process.env.PROMETHEUS_PORT = String(mock.address().port);
  const { dashboard } = await import("../server.ts");
  const ui = (await dashboard()).listen(0, "127.0.0.1");
  await once(ui, "listening");
  t.after(() => ui.close());
  const call = (path, method = "GET") =>
    fetch("http://127.0.0.1:" + ui.address().port + path, { method });
  assert.match(await (await call("/")).text(), /app-root/);
  for (const path of [
    "/api/v1/query?query=up",
    "/api/overview/1h?query=bad",
    "/api/overview/8d",
    "/api/constructor/1h",
    "/server.ts",
    "/healthz/extra",
  ]) {
    assert.equal((await call(path)).status, 404);
  }
  assert.equal((await call("/api/overview/1h", "POST")).status, 405);
  assert.equal(seen.length, 0);
  const request = () => call("/api/overview/1h").then((res) => res.json());
  const [a, b] = await Promise.all([request(), request()]);
  assert.deepEqual(a, b);
  assert.deepEqual(await request(), a);
  assert.deepEqual(a.failed, ["redis"]);
  assert.deepEqual(a.data.targets[0].points, [
    [1, 0],
    [2, null],
    [3, 12.25],
  ]);
  assert.deepEqual(a.data.current[0].points, [[1, 1]]);
  assert.equal(seen.length, Object.keys(queries("overview", "1h", 15)).length);
  for (const url of seen) {
    assert.equal(url.searchParams.get("timeout"), "5s");
    if (url.pathname.endsWith("query_range")) {
      assert.equal(url.searchParams.get("step"), "30");
      assert.equal(
        Number(url.searchParams.get("end")) -
          Number(url.searchParams.get("start")),
        3600,
      );
    }
  }
});
