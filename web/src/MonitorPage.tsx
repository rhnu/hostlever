import { useCallback, useState } from "react";
import { api } from "./api";
import { formatDuration } from "./model";
import { eventLabel, eventValue, eventWindow, formatMetric, metricLabels, ranges } from "./monitor";
import type { MonitorFilters, Snapshot } from "./monitor";
import { Link, monitorHref, navigate } from "./route";
import { RunDrawer } from "./RunDrawer";
import { TrendChart } from "./TrendChart";
import { Feedback, Icon, RunTime } from "./ui";
import { useMonitor } from "./use-monitor";

interface MonitorProps {
  filters: MonitorFilters;
  run?: number;
  onUnauthorized: () => void;
}

function refreshInterval(data?: Snapshot) {
  if (!data) return 30;
  if (!data.enabled) return;
  return data.at === null ? 5 : Math.max(5, data.interval_seconds);
}

export function MonitorPage({ filters, run, onUnauthorized }: MonitorProps) {
  const { data, failed, retry } = useMonitor(api.snapshot, onUnauthorized, refreshInterval);
  return (
    <>
      {failed && <Feedback retry={retry}>无法更新资源监控。</Feedback>}
      {!data && !failed && <Feedback>正在读取资源监控…</Feedback>}
      {data && !data.enabled && (
        <Feedback>资源监控已关闭。可在配置文件的 [monitor] 中启用 enabled 并重启服务。</Feedback>
      )}
      {data?.enabled && (
        <>
          <Overview snapshot={data} />
          {data.at !== null && (
            <History
              snapshot={data}
              now={data.at + 1}
              filters={filters}
              onUnauthorized={onUnauthorized}
            />
          )}
        </>
      )}
      {run !== undefined && (
        <RunDrawer
          key={run}
          id={run}
          onUnauthorized={onUnauthorized}
          closeHref={monitorHref(filters)}
          returnFocusId={`monitor-run-${run}`}
          showHistoryLink
        />
      )}
    </>
  );
}

const dockerMessages = {
  pending: "正在读取容器…",
  disabled: "Docker 监控已关闭。",
  unavailable: "无法读取 Docker，请检查服务及套接字权限。",
  ok: "没有容器。",
};

const stateLabels: Record<string, string> = {
  running: "运行中",
  restarting: "重启中",
  paused: "已暂停",
  removing: "移除中",
  exited: "已退出",
  dead: "异常",
  created: "已创建",
};

function inspect(filters: MonitorFilters) {
  navigate(monitorHref(filters));
  document.getElementById("monitor-history")?.focus();
}

function Overview({ snapshot }: { snapshot: Snapshot }) {
  const { at, host, errors, interval_seconds, containers, docker } = snapshot;
  const value = (key: string) => formatMetric(key, host[key]);
  const usage = (key: string) => value(key + "_used") + " / " + value(key + "_total");
  const summaries = [
    ["CPU", "cpu_pct", "负载 " + [value("load1"), value("load5"), value("load15")].join(" / ")],
    ["内存", "memory_pct", usage("memory")],
    ["Swap", "swap_pct", host.swap_total === 0 ? "未配置" : usage("swap")],
    ["根分区", "disk_pct", usage("disk")],
  ];
  return (
    <>
      <section aria-label="主机资源">
        <p className="monitor-caption">
          {at === null ? (
            "等待首次采样"
          ) : (
            <span>
              采样于 <RunTime timestamp={at} />
            </span>
          )}
          <span>每 {interval_seconds} 秒采样</span>
        </p>
        {errors.length > 0 && (
          <p className="field-error" role="alert">
            {errors.join(" ")}
          </p>
        )}
        <dl className="monitor-summary">
          {summaries.map(([label, key, detail]) => (
            <div key={key}>
              <dt>{label}</dt>
              <dd>{value(key)}</dd>
              <dd>{detail}</dd>
            </div>
          ))}
        </dl>
        <dl className="monitor-rates">
          {["disk_read_bps", "disk_write_bps", "net_rx_bps", "net_tx_bps"].map((key) => (
            <div key={key}>
              <dt>{metricLabels("")[key]}</dt>
              <dd>{value(key)}</dd>
            </div>
          ))}
        </dl>
      </section>
      <section>
        <h2 className="action-group-title">Docker 容器</h2>
        {containers.length === 0 ? (
          <p className="monitor-caption">{dockerMessages[docker]}</p>
        ) : (
          <div className="monitor-containers">
            <div className="monitor-row monitor-head" aria-hidden="true">
              <span>容器名称</span>
              <span>状态</span>
              <span>CPU（单核 100%）</span>
              <span>内存 / 上限</span>
              <span>Swap</span>
              <span>累计接收 / 发送</span>
            </div>
            <ul>
              {containers.map(({ id, name, state, metrics }) => {
                const read = (key: string) => formatMetric(key, metrics[key]);
                return (
                  <li className="monitor-row" key={id}>
                    <button
                      className="monitor-inspect"
                      aria-label={`查看 ${name} 的运行趋势`}
                      onClick={() =>
                        inspect({
                          container: id,
                          metric: state === "running" ? "cpu_pct" : "running_pct",
                          span: 3600,
                        })
                      }
                    >
                      {name}
                    </button>
                    <span className={`badge ${state === "running" ? "badge-succeeded" : ""}`}>
                      {stateLabels[state] ?? state}
                    </span>
                    <span>
                      <small>CPU（单核 100%）</small>
                      {read("cpu_pct")}
                    </span>
                    <span>
                      <small>内存 / 上限 </small>
                      {read("memory_used")} / {read("memory_limit")}
                    </span>
                    <span>
                      <small>Swap </small>
                      {read("swap_used")}
                    </span>
                    <span>
                      <small>接收 / 发送 </small>
                      {read("net_rx_bytes")} / {read("net_tx_bytes")}
                    </span>
                  </li>
                );
              })}
            </ul>
          </div>
        )}
      </section>
    </>
  );
}

interface HistoryProps extends MonitorProps {
  snapshot: Snapshot;
  now: number;
}

function History({ snapshot, now, filters, onUnauthorized }: HistoryProps) {
  // Keep the chart, events and runs on the same half-open server-time window.
  const { metric, container, span } = filters;
  const [latest, setLatest] = useState(now);
  const delay = Math.min(300, Math.max(15, span / 240));
  if (now - latest >= delay || now < latest) setLatest(now);
  const to = filters.to ?? latest;
  const live = filters.to === undefined;
  const from = to - span;
  const query = useCallback(
    async (signal: AbortSignal) => ({
      ...(await api.series({ metric, container, span }, to, signal)),
      metric,
      container,
      span,
      to,
      live,
    }),
    [metric, container, span, to, live],
  );
  const { data, failed, retry } = useMonitor(query, onUnauthorized);
  const labels = metricLabels(container);
  const choices = new Map(data?.containers.map(({ id, name }) => [id, name]));
  for (const current of snapshot.containers) choices.set(current.id, current.name);
  if (container && !choices.has(container)) choices.set(container, container);
  const current =
    data &&
    !failed &&
    data.metric === metric &&
    data.container === container &&
    data.span === span &&
    ((live && data.live) || data.to === to);
  function change(values: Partial<MonitorFilters>) {
    const before = "to" in values || "span" in values ? undefined : filters.before;
    navigate(monitorHref({ ...filters, before, ...values }));
  }
  return (
    <section>
      <h2 className="action-group-title" id="monitor-history" tabIndex={-1}>
        历史趋势
      </h2>
      <fieldset className="filters monitor-filters" aria-label="筛选历史趋势">
        <label>
          对象
          <select
            className="select"
            value={container}
            onChange={(e) => {
              const id = e.target.value;
              change({
                container: id,
                metric: Object.hasOwn(metricLabels(id), metric) ? metric : "cpu_pct",
              });
            }}
          >
            <option value="">主机</option>
            {[...choices].map(([id, name]) => (
              <option key={id} value={id}>
                {name} ({id.slice(0, 8)})
              </option>
            ))}
          </select>
        </label>
        <label>
          指标
          <select
            className="select"
            value={metric}
            onChange={(e) => change({ metric: e.target.value })}
          >
            {Object.entries(labels).map(([key, label]) => (
              <option key={key} value={key}>
                {label}
              </option>
            ))}
          </select>
        </label>
        <label>
          跨度
          <select
            className="select"
            value={span}
            onChange={(e) => change({ span: Number(e.target.value) })}
          >
            {[...ranges].map(([key, label]) => (
              <option key={key} value={key}>
                {label}
              </option>
            ))}
          </select>
        </label>
        <div className="monitor-controls">
          <button className="button" disabled={from < span} onClick={() => change({ to: from })}>
            上一段
          </button>
          <button
            className="button"
            disabled={to >= latest}
            onClick={() => change({ to: to + span >= latest ? undefined : to + span })}
          >
            下一段
          </button>
          <button
            className="button"
            disabled={filters.to === undefined}
            onClick={() => change({ to: undefined })}
          >
            回到最新
          </button>
        </div>
      </fieldset>
      <div className="monitor-caption">
        <span>
          <RunTime timestamp={from} /> 至 <RunTime timestamp={to} />
        </span>
        {current && <span>粒度 {formatDuration(0, data.step)}</span>}
      </div>
      {failed && <Feedback retry={retry}>无法读取历史趋势。</Feedback>}
      {current ? (
        <TrendChart
          key={[metric, container, span, filters.to].join(":")}
          series={data}
          metric={metric}
          label={labels[metric]}
          from={data.to - span}
          to={data.to}
        />
      ) : (
        !failed && <Feedback>正在读取历史趋势…</Feedback>
      )}
      <ActivityList
        key={`${span}-${filters.to}-${filters.before}`}
        filters={filters}
        to={to}
        now={now}
        onUnauthorized={onUnauthorized}
      />
    </section>
  );
}

function ActivityList({
  filters,
  to,
  now,
  onUnauthorized,
}: MonitorProps & { to: number; now: number }) {
  const { span, before } = filters;
  const query = useCallback(
    (signal: AbortSignal) => api.activity(to - span, to, before, signal),
    [span, to, before],
  );
  const { data, failed, retry } = useMonitor(query, onUnauthorized);
  const last = data?.events.at(-1);
  return (
    <>
      {failed && <Feedback retry={retry}>无法读取资源事件和同期执行记录。</Feedback>}
      {!data && !failed && <Feedback>正在读取资源事件和同期执行记录…</Feedback>}
      {data && !failed && (
        <div className="monitor-activity">
          <section>
            <h3 className="action-group-title">资源事件</h3>
            {data.events.length === 0 && (
              <p className="monitor-caption">
                {before ? "此时段没有更多事件。" : "此时段没有资源事件。"}
              </p>
            )}
            <ul>
              {data.events.map((event) => (
                <li className="monitor-event" key={event.id}>
                  <RunTime timestamp={event.started_at} />
                  <button
                    className="monitor-inspect"
                    aria-label={`查看${event.name} ${eventLabel(event.kind)}附近 15 分钟趋势`}
                    onClick={() => inspect(eventWindow(event, now))}
                  >
                    {eventLabel(event.kind)} {event.name}
                  </button>
                  <span>
                    {eventValue(event)}
                    {event.peak_at !== event.started_at && (
                      <small className="monitor-peak-time">
                        <RunTime timestamp={event.peak_at} />
                      </small>
                    )}
                  </span>
                  <span>
                    {event.ended_at === null
                      ? "持续中"
                      : event.ended_at > event.started_at
                        ? formatDuration(event.started_at, event.ended_at)
                        : ""}
                  </span>
                </li>
              ))}
            </ul>
            <div className="monitor-controls">
              {before && (
                <Link className="button" href={monitorHref({ ...filters, before: undefined })}>
                  返回首批事件
                </Link>
              )}
              {last && data.events.length === 50 && (
                <Link className="button" href={monitorHref({ ...filters, before: last.id, to })}>
                  更早的事件
                </Link>
              )}
            </div>
          </section>
          <section>
            <h3 className="action-group-title">同期执行记录</h3>
            {data.runs.length === 0 && <p className="monitor-caption">此时段没有执行记录。</p>}
            <ul>
              {data.runs.map((item) => (
                <li key={item.id}>
                  <Link
                    className="monitor-run"
                    id={`monitor-run-${item.id}`}
                    href={monitorHref(filters, item.id)}
                  >
                    <RunTime timestamp={item.started_at} />
                    <strong>{item.label}</strong>
                    <Icon name="chevron-right" />
                  </Link>
                </li>
              ))}
            </ul>
            {data.runs.length === 20 && <p className="monitor-caption">仅展示最近 20 次执行。</p>}
          </section>
        </div>
      )}
    </>
  );
}
