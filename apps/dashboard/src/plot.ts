import {
  Component,
  ElementRef,
  Input,
  ViewChild,
  OnChanges,
  OnDestroy,
  type SimpleChanges,
} from "@angular/core";
import {
  Chart,
  LineController,
  LineElement,
  PointElement,
  CategoryScale,
  LinearScale,
  Filler,
  Tooltip,
} from "chart.js";
import { periods, type Period, type Snapshot } from "./model";
import { align, fmt, type Line } from "./report";

Chart.register(
  LineController,
  LineElement,
  PointElement,
  CategoryScale,
  LinearScale,
  Filler,
  Tooltip,
);
@Component({
  selector: "metric-plot",
  template: `
    <div class="canvas" [class.mini]="mini">
      <canvas #canvas role="img" [attr.aria-label]="title"></canvas>
      @if (empty && !mini) {
        <div class="no-samples">
          <i class="bi bi-graph-up"></i>No samples in this time range
        </div>
      }
    </div>
    @if (!mini && !empty) {
      <div class="plot-key">
        @for (line of lines; track $index) {
          <button
            type="button"
            [attr.aria-pressed]="!hidden.has($index)"
            (click)="toggle($index)"
          >
            <span class="swatch" [style.background]="line.color"></span
            >{{ line.label }}
          </button>
        }
      </div>
    }
  `,
})
export class MetricPlot implements OnChanges, OnDestroy {
  @ViewChild("canvas", { static: true }) canvas!: ElementRef<HTMLCanvasElement>;
  @Input({ required: true }) lines!: Line[];
  @Input({ required: true }) snapshot!: Snapshot;
  @Input({ required: true }) title!: string;
  @Input() mini = false;
  empty = false;
  hidden = new Set<number>();
  private chart?: Chart<"line", (number | null)[], string>;
  toggle(i: number) {
    if (this.hidden.has(i)) this.hidden.delete(i);
    else this.hidden.add(i);
    this.chart?.setDatasetVisibility(i, !this.hidden.has(i));
    this.chart?.update();
  }
  ngOnDestroy() {
    this.chart?.destroy();
  }
  ngOnChanges(changes: SimpleChanges) {
    // Each snapshot is immutable. Filtering a table or toggling a legend
    // can recreate the input arrays without changing any of the samples.
    if (!changes["snapshot"]) return;
    const { time, range } = this.snapshot;
    const seconds = periods[range as Period];
    const stamp = new Intl.DateTimeFormat(
      undefined,
      range === "7d"
        ? { month: "short", day: "numeric" }
        : { hour: "2-digit", minute: "2-digit", hourCycle: "h23" },
    );
    const dates = Array.from(
      { length: 121 },
      (_, i) => new Date((time - seconds + (i * seconds) / 120) * 1000),
    );
    const mini = this.mini;
    const labels = dates.map((d) => stamp.format(d));
    const previous = this.chart?.data.datasets;
    if (
      previous?.length !== this.lines.length ||
      previous.some((d, i) => d.label !== this.lines[i]?.label)
    ) {
      this.hidden.clear();
    }
    const datasets = this.lines.map((line, index) => {
      const values = align(this.snapshot, line.points);
      const radii = values.map((n, i) =>
        n != null && values[i - 1] == null && values[i + 1] == null ? 2 : 0,
      );
      return {
        label: line.label,
        hidden: this.hidden.has(index),
        data: values,
        borderColor: line.color,
        borderWidth: mini ? 1.7 : 2.25,
        pointRadius: radii,
        pointHoverRadius: 4,
        pointBackgroundColor: line.color,
        tension: 0.25,
        cubicInterpolationMode: "monotone" as const,
        fill: true,
        backgroundColor: ({ chart }: { chart: Chart }) => {
          const g = chart.ctx.createLinearGradient(0, 0, 0, chart.height);
          g.addColorStop(0, line.color + "36");
          g.addColorStop(1, line.color + "02");
          return g;
        },
      };
    });
    this.empty = !datasets.some((d) => d.data.some((n) => n !== null));
    this.chart?.destroy();
    this.chart = new Chart(this.canvas.nativeElement, {
      type: "line",
      data: { labels, datasets },
      options: {
        responsive: true,
        maintainAspectRatio: false,
        animation: false,
        interaction: { mode: "index", intersect: false },
        events: mini ? [] : undefined,
        plugins: {
          tooltip: {
            backgroundColor: "#18233c",
            padding: 12,
            boxPadding: 5,
            callbacks: {
              title: (items) => dates[items[0]!.dataIndex]!.toLocaleString(),
              label: (ctx) => ctx.dataset.label + "  " + fmt(ctx.parsed.y),
            },
          },
        },
        scales: {
          x: {
            display: !mini && !this.empty,
            border: { display: false },
            grid: { display: false },
            ticks: {
              autoSkip: false,
              callback: (_, i) =>
                i % (range === "7d" ? 20 : 24) === 0 ? labels[i] : null,
              maxRotation: 0,
              color: "#768298",
              font: { size: 11 },
            },
          },
          y: {
            display: !mini && !this.empty,
            beginAtZero: !mini,
            border: { display: false, dash: [3, 4] },
            grid: { color: "#e6ebf2" },
            ticks: {
              maxTicksLimit: 6,
              padding: 9,
              color: "#768298",
              font: { size: 11 },
            },
          },
        },
      },
    });
  }
}
