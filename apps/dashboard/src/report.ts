import {
  periods,
  type Period,
  type Series,
  type Snapshot,
  type Sample,
} from "./model";
export const colors = [
  "#5558e8",
  "#0ca887",
  "#f3a234",
  "#4092eb",
  "#eb6381",
  "#92a2bb",
];
export type Line = { label: string; color: string; points: Sample[] };
const number = new Intl.NumberFormat("en-US", { maximumFractionDigits: 1 });
export const fmt = (n: number | null | undefined) =>
  n == null ? "—" : number.format(n);
export const latest = (s?: Series) => s?.points.at(-1)?.[1] ?? null;
export const scope = (id: string) => (/^\d+$/.test(id) ? "Vault " + id : id);
export function status(value: number | null) {
  return value === 1 ? "Healthy" : value === 0 ? "Down" : "Unknown";
}
function sum(items: Series[]) {
  const numbers = items.map(latest).filter((n) => n !== null);
  return numbers.length ? numbers.reduce((a, b) => a + b, 0) : null;
}
export class Report {
  readonly snapshot: Snapshot;
  constructor(snapshot: Snapshot) {
    this.snapshot = snapshot;
  }
  get(key: string) {
    return this.snapshot.data[key] ?? [];
  }
  one(key: string) {
    return latest(this.get(key)[0]);
  }
  health(key: string) {
    const parts = this.get(key).map(latest);
    if (parts.includes(0)) return 0;
    return parts.length && parts.every((n) => n === 1) ? 1 : null;
  }
  line(key: string, label: string, index = 0): Line {
    return {
      label,
      color: colors[index]!,
      points: this.get(key)[0]?.points ?? [],
    };
  }
  get traffic() {
    return this.get("calls")
      .map((s) => ({
        label: s.labels["result"] === "success" ? "Successful" : "Errors",
        color: colors[s.labels["result"] === "success" ? 0 : 4]!,
        points: s.points,
      }))
      .sort((a, b) => b.label.localeCompare(a.label));
  }
  get tools() {
    const rows = this.get("totals");
    const latency = this.get("toolLatency");
    return Array.from(new Set(rows.map((s) => s.labels["tool"]!)), (name) => {
      const calls = rows.filter((s) => s.labels["tool"] === name);
      return {
        name,
        calls: sum(calls) ?? 0,
        errors: sum(calls.filter((s) => s.labels["result"] === "error")) ?? 0,
        ms: latest(latency.find((s) => s.labels["tool"] === name)),
      };
    }).sort((a, b) => b.calls - a.calls || a.name.localeCompare(b.name));
  }
  get total() {
    return sum(this.get("totals"));
  }
  get errors() {
    return this.total == null
      ? null
      : (sum(
          this.get("totals").filter((s) => s.labels["result"] === "error"),
        ) ?? 0);
  }
  get distribution() {
    const tools = this.tools.filter((t) => t.calls > 0);
    const total = this.total ?? 0;
    const items = tools.slice(0, 5);
    if (tools.length > 5)
      items.push({
        name: "Other",
        calls: tools.slice(5).reduce((acc, t) => acc + t.calls, 0),
        errors: 0,
        ms: null,
      });
    let offset = 0;
    const parts = items.map((t, i) => {
      const share = (100 * t.calls) / total;
      const start = offset;
      offset += share;
      const color = colors[i]!;
      return {
        name: t.name,
        share,
        color,
        segment: color + " " + start + "% " + offset + "%",
      };
    });
    return {
      parts,
      fill: parts.length
        ? "conic-gradient(" + parts.map((p) => p.segment).join(",") + ")"
        : "#eef0f6",
    };
  }
  get vaults() {
    return this.get("ready").map((s) => {
      const id = s.labels["vault"]!;
      const find = (key: string) =>
        this.get(key).find(
          (v) =>
            v.labels["vault"] === id &&
            v.labels["instance"] === s.labels["instance"] &&
            v.labels["job"] === s.labels["job"],
        );
      const seconds = latest(find("age"));
      return {
        name: scope(id),
        instance: s.labels["instance"],
        ready: latest(s),
        sync: find("sync")?.labels["state"] ?? "—",
        stale: latest(find("stale")),
        pages: latest(find("byVault")),
        files: latest(find("files")),
        age:
          seconds == null ? "—" : fmt(Math.max(0, seconds) / 60) + " min ago",
      };
    });
  }
  get indicators() {
    const current = this.total;
    const traffic = this.traffic;
    const aggregate = new Map<number, number>();
    for (const line of traffic)
      for (const [t, n] of line.points)
        if (n != null) aggregate.set(t, (aggregate.get(t) ?? 0) + n);
    const points: Sample[] = Array.from(aggregate);
    return [
      {
        name: "Tool calls",
        icon: "terminal",
        value: fmt(current == null ? null : Math.round(current)),
        unit: "",
        line: { label: "Calls/min", points, color: colors[0]! },
        view: "tools",
      },
      {
        name: "Indexed pages",
        icon: "files",
        value: fmt(this.one("pages")),
        unit: "",
        line: this.line("pages", "Pages", 1),
        view: "vaults",
      },
      {
        name: "P95 latency",
        icon: "stopwatch",
        value: fmt(this.one("latency")),
        unit: "ms",
        line: this.line("latency", "P95", 2),
        view: "tools",
      },
      {
        name: "Redis memory",
        icon: "database",
        value: fmt(this.one("memory")),
        unit: "MiB",
        line: this.line("memory", "Used", 3),
        view: "redis",
      },
    ];
  }
  get pageLines() {
    return this.get("byVault").map((s, i) => ({
      label: scope(s.labels["vault"]!),
      points: s.points,
      color: colors[i % colors.length]!,
    }));
  }
  get targets() {
    return this.get("targets").map((s) => ({
      ...s,
      up: latest(
        this.get("current").find(
          (c) =>
            c.labels["job"] === s.labels["job"] &&
            c.labels["instance"] === s.labels["instance"],
        ),
      ),
      blocks: align(this.snapshot, s.points).filter(
        (_, i) => i > 0 && i % 2 === 0,
      ),
    }));
  }
  states(key: string) {
    const rows = this.get(key);
    const total = sum(rows);
    return rows.map((s) => ({
      name: s.labels["state"],
      count: latest(s),
      percent: total ? (100 * (latest(s) ?? 0)) / total : 0,
    }));
  }
}
export function align(snapshot: Snapshot, points: Sample[]) {
  const seconds = periods[snapshot.range as Period];
  const start = snapshot.time - seconds;
  const map = new Map(points);
  return Array.from(
    { length: 121 },
    (_, i) => map.get(start + (i * seconds) / 120) ?? null,
  );
}
