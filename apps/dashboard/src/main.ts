import {
  Component,
  HostListener,
  signal,
  computed,
  OnDestroy,
} from "@angular/core";
import { bootstrapApplication } from "@angular/platform-browser";
import { MetricPlot } from "./plot";
import { Report, fmt, status, scope, latest } from "./report";
import { views, periods, type Period, type Snapshot, type View } from "./model";

function selected(): View {
  const hash = location.hash.substring(1);
  return Object.hasOwn(views, hash) ? (hash as View) : "overview";
}
@Component({
  selector: "app-root",
  imports: [MetricPlot],
  templateUrl: "./dashboard.html",
})
class Dashboard implements OnDestroy {
  readonly pages = Object.keys(views) as View[];
  readonly ranges = Object.keys(periods) as Period[];
  readonly views = views;
  readonly fmt = fmt;
  readonly scope = scope;
  readonly status = status;
  readonly latest = latest;
  readonly ready = (v: { ready: number | null }) => v.ready === 1;
  readonly mediaTotals = [
    ["completed", "Finished"],
    ["failures", "Failed"],
    ["cache_hits", "Cache hits"],
    ["deduplicated", "Deduplicated"],
    ["promoted", "Promoted"],
    ["video_tokens", "Video tokens"],
  ];
  readonly view = signal(selected());
  readonly period = signal<Period>("6h");
  readonly report = signal<Report | null>(null);
  readonly auto = signal(true);
  readonly loading = signal(false);
  readonly message = signal("");
  readonly filter = signal("");
  readonly filtered = computed(
    () =>
      this.report()?.tools.filter((t) =>
        t.name.toLowerCase().includes(this.filter().toLowerCase().trim()),
      ) ?? [],
  );
  readonly clock = computed(() => {
    const r = this.report();
    return r
      ? new Date(r.snapshot.time * 1000).toLocaleTimeString(undefined, {
          hourCycle: "h23",
        })
      : "";
  });
  private request?: AbortController;
  private timer = window.setInterval(() => {
    if (this.auto() && !document.hidden && !this.loading()) void this.refresh();
  }, 30000);
  constructor() {
    void this.refresh();
  }
  ngOnDestroy() {
    clearInterval(this.timer);
    this.request?.abort();
  }
  @HostListener("window:hashchange")
  navigate() {
    this.view.set(selected());
    this.filter.set("");
    this.reload();
    window.scrollTo(0, 0);
  }
  choose(period: Period) {
    if (this.period() !== period) {
      this.period.set(period);
      this.reload();
    }
  }
  toggle() {
    this.auto.update((a) => !a);
    if (this.auto()) void this.refresh();
  }
  @HostListener("document:visibilitychange")
  visible() {
    if (!document.hidden && this.auto() && !this.loading()) void this.refresh();
  }
  reload() {
    this.report.set(null);
    void this.refresh();
  }
  async refresh() {
    this.request?.abort();
    this.message.set("");
    if (this.view() === "writer") {
      this.loading.set(false);
      return;
    }
    const current = (this.request = new AbortController());
    this.loading.set(true);
    try {
      const res = await fetch("/api/" + this.view() + "/" + this.period(), {
        signal: AbortSignal.any([current.signal, AbortSignal.timeout(25000)]),
      });
      if (!res.ok) throw new Error();
      const snapshot: Snapshot = await res.json();
      if (current.signal.aborted) return;
      if (!Object.keys(snapshot.data).length) throw new Error();
      if (snapshot.failed.length)
        this.message.set(
          "Some Prometheus queries failed. Missing series: " +
            snapshot.failed.join(", ") +
            ".",
        );
      this.report.set(new Report(snapshot));
    } catch {
      if (!current.signal.aborted)
        this.message.set(
          "Could not load metrics. " +
            (this.report()
              ? "Showing the last successful snapshot."
              : "Check the dashboard and Prometheus connections."),
        );
    } finally {
      if (!current.signal.aborted) this.loading.set(false);
    }
  }
}
void bootstrapApplication(Dashboard);
