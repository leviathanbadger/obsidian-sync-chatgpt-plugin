# Pulse

This Angular dashboard uses TypeScript, SCSS, Bootstrap and Chart.js.
The [monitoring chart](../../charts/monitoring/README.md#open-the-dashboard)
normally runs it beside Prometheus. All fonts and icons are bundled.

## Develop locally

Use Node 22.14 or a newer Node 22 release and pnpm 10.9.0. For live metrics,
forward the Prometheus port in a separate terminal.

```bash
kubectl --context docker-desktop -n mcp port-forward --address=127.0.0.1 deployment/monitoring-prometheus 9090:9090
```

From the repository root run the following commands.

```bash
cd apps/dashboard
pnpm install --frozen-lockfile
pnpm build
pnpm test
pnpm start
```

Open [the local dashboard](http://127.0.0.1:8080/). Rebuild after changes.
Set `PORT` or `PROMETHEUS_PORT` to override the local ports. Set
`SCRAPE_SECONDS` to match the Prometheus scrape interval (default 15).
The chart supplies this setting automatically.

After building, run `pnpm test:browser` with Chrome installed, or
`BROWSER_CHANNEL=msedge pnpm test:browser` with Edge. Browser tests
intercept the dashboard API and use synthetic metrics. Set `PREVIEW` to
a PNG path to save a screenshot of the synthetic overview.

## Adding a panel

Define a fixed instant or range query in [queries.ts](queries.ts).
The server accepts only known view and period names, returns one snapshot
per view, and shares queries across clients for ten seconds. Range queries
use 120 intervals. The data model preserves missing and non-finite values
as gaps. Add labels and transformations in [report.ts](src/report.ts) and
use the shared [plot component](src/plot.ts) in the dashboard template.
Keep deployment-specific names and sample credentials out of the bundle.
