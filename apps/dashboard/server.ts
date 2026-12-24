import { createServer, type ServerResponse } from "node:http";
import { readFile, readdir } from "node:fs/promises";
import { extname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { queries, type Query } from "./queries.ts";
import {
  periods,
  views,
  type View,
  type Period,
  type Sample,
  type Snapshot,
  type Series,
} from "./src/model.ts";

const root = fileURLToPath(new URL("./dist/browser/", import.meta.url));
const types: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css",
  ".js": "text/javascript",
  ".woff2": "font/woff2",
  ".woff": "font/woff",
};
const interval = Number(process.env["SCRAPE_SECONDS"] ?? 15);
const port = Number(process.env["PROMETHEUS_PORT"] ?? 9090);

export async function query(
  q: Query,
  time: number,
  period: Period,
): Promise<Series[]> {
  const url = new URL(
    "http://127.0.0.1:" +
      port +
      "/api/v1/" +
      (q.history ? "query_range" : "query"),
  );
  url.searchParams.set("query", q.expr);
  if (q.history) {
    url.searchParams.set("start", String(time - periods[period]));
    url.searchParams.set("end", String(time));
    url.searchParams.set("step", String(periods[period] / 120));
  } else url.searchParams.set("time", String(time));
  url.searchParams.set("timeout", "5s");
  url.searchParams.set("limit", "500");
  const res = await fetch(url, {
    signal: AbortSignal.timeout(7000),
    redirect: "error",
  });
  if (!res.ok) {
    await res.body?.cancel();
    throw new Error("Query failed");
  }
  const json = (await res.json()) as {
    status: string;
    warnings?: string[];
    data: {
      result: {
        metric: Record<string, string>;
        values?: [number, string][];
        value?: [number, string];
      }[];
    };
  };
  if (json.status !== "success" || json.warnings?.length)
    throw new Error("Incomplete results");
  return json.data.result.map((r) => ({
    labels: r.metric,
    points: (r.values ?? [r.value!]).map(([t, n]): Sample => [
      t,
      Number.isFinite(Number(n)) ? Number(n) : null,
    ]),
  }));
}

// Only these fixed view/period combinations are cached. Share in-flight work
// between tabs and cap concurrent calls to the local Prometheus instance.
const cache = new Map<string, { until: number; result: Promise<Snapshot> }>();
let running = 0;
const waiting: (() => void)[] = [];
async function limited(q: Query, time: number, period: Period) {
  if (running >= 6) await new Promise<void>((resolve) => waiting.push(resolve));
  else running++;
  try {
    return await query(q, time, period);
  } finally {
    const next = waiting.shift();
    if (next) next();
    else running--;
  }
}
async function load(view: View, period: Period) {
  const time = Math.floor(Date.now() / 1000);
  const snapshot: Snapshot = { time, range: period, data: {}, failed: [] };
  await Promise.all(
    Object.entries(queries(view, period, interval)).map(async ([key, q]) => {
      try {
        snapshot.data[key] = await limited(q, time, period);
      } catch {
        snapshot.failed.push(key);
      }
    }),
  );
  return snapshot;
}
function snapshot(view: View, period: Period) {
  const key = view + period;
  const entry = cache.get(key);
  if (entry && entry.until > Date.now()) return entry.result;
  const fresh = { until: Infinity, result: load(view, period) };
  cache.set(key, fresh);
  void fresh.result.then(
    () => (fresh.until = Date.now() + 10000),
    () => cache.delete(key),
  );
  return fresh.result;
}
async function serve(url: string, res: ServerResponse, assets: Set<string>) {
  if (url === "/healthz") {
    res.end("ok");
    return;
  }
  const match = /^\/api\/([a-z]+)\/(\d+[hd])$/.exec(url);
  if (
    match &&
    Object.hasOwn(views, match[1]!) &&
    Object.hasOwn(periods, match[2]!)
  ) {
    const data = await snapshot(match[1] as View, match[2] as Period);
    res.setHeader("Content-Type", "application/json");
    res.end(JSON.stringify(data));
    return;
  }
  // Bundled Bootstrap fonts include a cache-busting query suffix.
  const name = url === "/" ? "index.html" : url.slice(1).split("?", 1)[0]!;
  if (!assets.has(name)) {
    res.writeHead(404).end();
    return;
  }
  const body = await readFile(join(root, name));
  res.setHeader("Content-Type", types[extname(name)]!);
  res.end(body);
}
export async function dashboard() {
  const assets = new Set(
    (await readdir(root, { recursive: true }))
      .map((s) => s.replaceAll("\\", "/"))
      .filter((s) => Object.hasOwn(types, extname(s))),
  );
  return createServer((req, res) => {
    res.setHeader("Cache-Control", "no-store");
    res.setHeader("X-Content-Type-Options", "nosniff");
    res.setHeader(
      "Content-Security-Policy",
      "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'self'; object-src 'none'",
    );
    if (req.method !== "GET") {
      res.writeHead(405).end();
      return;
    }
    if (
      !/^(127\.0\.0\.1|localhost|\[::1\])(:\d+)?$/i.test(
        req.headers.host ?? "",
      ) ||
      (req.url?.startsWith("/api/") &&
        req.headers["sec-fetch-site"] === "cross-site")
    ) {
      res.writeHead(403).end();
      return;
    }
    void serve(req.url ?? "", res, assets).catch(() =>
      res.writeHead(503).end(),
    );
  });
}
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const server = await dashboard();
  server.listen(Number(process.env["PORT"] ?? 8080), "127.0.0.1");
  process.on("SIGTERM", () => server.close());
}
