import { memo, useState } from "react";
import { formatDateTime, formatTime } from "./model";
import { formatMetric } from "./monitor";
import type { Series } from "./monitor";
import { Feedback, RunTime } from "./ui";

interface ChartProps {
  series: Series;
  metric: string;
  label: string;
  from: number;
  to: number;
}

const date = new Intl.DateTimeFormat("zh-CN", { month: "2-digit", day: "2-digit" });

export function TrendChart({ series, metric, label, from, to }: ChartProps) {
  const { points, step } = series;
  const [cursor, setCursor] = useState<number>();
  const last = points.at(-1);
  if (!last) return <Feedback>此时段没有该指标的采样数据。</Feedback>;

  const peak = Math.max(...points.map((point) => point.max));
  const top = peak || 1;
  const selected =
    cursor === undefined
      ? last
      : points.reduce((a, b) => (Math.abs(b.at - cursor) < Math.abs(a.at - cursor) ? b : a));
  const value = (n: number) => formatMetric(metric, n);
  const tick = (at: number) => (to - from > 86400 ? date.format(at * 1000) : formatTime(at));
  const stamp = selected.at;
  const position = Math.max(from, stamp);
  const detail = `均值 ${value(selected.avg)}，峰值 ${value(selected.max)}，最低 ${value(selected.min)}`;
  return (
    <div className="trend">
      <div className="trend-caption">
        <span>
          区间起点 <RunTime timestamp={stamp} />
        </span>
        <span className="trend-average">均值 {value(selected.avg)}</span>
        <span className="trend-peak">峰值 {value(selected.max)}</span>
        <span>最低 {value(selected.min)}</span>
      </div>
      <div className="trend-grid">
        <div className="trend-axis" aria-hidden="true">
          <span>{value(top)}</span>
          <span>{value(top / 2)}</span>
          <span>0</span>
        </div>
        <div className="trend-plot">
          <Plot points={points} step={step} from={from} to={to} top={top} />
          <div
            className="trend-cursor"
            style={{ left: ((position - from) * 100) / (to - from) + "%" }}
          />
          <input
            type="range"
            min={from}
            max={to}
            step={1}
            value={cursor ?? position}
            aria-label={label + "，时段峰值 " + value(peak)}
            aria-valuetext={formatDateTime(stamp) + "，" + detail}
            onChange={(e) => setCursor(e.target.valueAsNumber)}
            onPointerMove={(e) => {
              if (e.pointerType !== "mouse") return;
              const bounds = e.currentTarget.getBoundingClientRect();
              setCursor(from + ((e.clientX - bounds.left) * (to - from)) / bounds.width);
            }}
            onPointerLeave={(e) => {
              if (!e.currentTarget.matches(":focus")) setCursor(undefined);
            }}
            onBlur={() => setCursor(undefined)}
            onKeyDown={(e) => {
              if (e.key === "Escape") setCursor(undefined);
              if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
                e.preventDefault();
                const index = points.indexOf(selected) + (e.key === "ArrowLeft" ? -1 : 1);
                if (points[index]) setCursor(Math.max(from, points[index].at));
              }
            }}
          />
        </div>
        <div className="trend-time" aria-hidden="true">
          <span>{tick(from)}</span>
          <span>{tick((from + to) / 2)}</span>
          <span>{tick(to)}</span>
        </div>
      </div>
      <p className="monitor-caption">时段峰值 {value(peak)}</p>
    </div>
  );
}

// Draw discontinuities as gaps. A short stroke also keeps isolated samples visible.
const Plot = memo(function Plot({
  points,
  step,
  from,
  to,
  top,
}: Omit<ChartProps, "metric" | "label" | "series"> &
  Pick<Series, "points" | "step"> & { top: number }) {
  function line(key: "avg" | "max") {
    return points
      .map((point, i) => {
        const x = ((Math.max(from, point.at) - from) * 1000) / (to - from);
        const y = (1 - point[key] / top) * 180;
        const disconnected = i === 0 || point.at - points[i - 1].at > 2 * step;
        return (
          (disconnected ? "M" : "L") +
          x.toFixed(2) +
          " " +
          y.toFixed(2) +
          (disconnected ? "h0.1" : "")
        );
      })
      .join(" ");
  }
  return (
    <svg viewBox="0 0 1000 180" preserveAspectRatio="none" fill="none" aria-hidden="true">
      <path d="M0 90H1000" stroke="var(--line)" vectorEffect="non-scaling-stroke" />
      <path
        d={line("max")}
        stroke="var(--badge-queued-ink)"
        strokeDasharray="5 3"
        strokeWidth="2"
        vectorEffect="non-scaling-stroke"
      />
      <path
        d={line("avg")}
        stroke="var(--badge-running-ink)"
        strokeWidth="2"
        vectorEffect="non-scaling-stroke"
      />
    </svg>
  );
});
