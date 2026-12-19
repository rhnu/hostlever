export type Metrics = Record<string, number | undefined>;

interface Container {
  id: string;
  name: string;
}

export interface Snapshot {
  enabled: boolean;
  interval_seconds: number;
  at: number | null;
  host: Metrics;
  containers: (Container & { state: string; metrics: Metrics })[];
  docker: "disabled" | "unavailable" | "pending" | "ok";
  errors: string[];
}

export interface Series {
  step: number;
  points: { at: number; min: number; avg: number; max: number }[];
  containers: Container[];
}

export interface Activity {
  events: {
    id: number;
    kind: string;
    container: string;
    name: string;
    started_at: number;
    ended_at: number | null;
    peak: number | null;
    peak_at: number;
  }[];
  runs: { id: number; label: string; started_at: number }[];
}

const sharedLabels = {
  cpu_pct: "CPU 使用率",
  memory_used: "已用内存",
  memory_pct: "内存使用率",
  swap_used: "已用 Swap",
  net_rx_bytes: "累计接收",
  net_tx_bytes: "累计发送",
};
const hostLabels: Record<string, string> = {
  ...sharedLabels,
  cores: "逻辑 CPU 数",
  iowait_pct: "I/O 等待",
  load1: "1 分钟负载",
  load5: "5 分钟负载",
  load15: "15 分钟负载",
  memory_total: "内存总量",
  memory_available: "可用内存",
  memory_cached: "内存缓存",
  memory_pressure_pct: "内存压力",
  swap_total: "Swap 总量",
  swap_pct: "Swap 使用率",
  swap_in_bps: "Swap 换入",
  swap_out_bps: "Swap 换出",
  disk_total: "根分区总量",
  disk_used: "根分区已用",
  disk_pct: "根分区使用率",
  disk_read_bps: "磁盘读取",
  disk_write_bps: "磁盘写入",
  io_pressure_pct: "I/O 压力",
  net_rx_bps: "网络接收",
  net_tx_bps: "网络发送",
  oom_kill: "累计 OOM 终止次数",
};
const containerLabels: Record<string, string> = {
  ...sharedLabels,
  memory_limit: "内存上限",
  running_pct: "运行采样占比",
};
export const metricLabels = (container: string) => (container ? containerLabels : hostLabels);

const eventLabels: Record<string, string> = {
  docker_oom: "容器内存耗尽",
  docker_restart: "容器重启",
  docker_exit: "容器异常退出",
  docker_stop: "容器停止",
  docker_start: "容器启动",
  load1: "系统负载过高",
  oom_kill: "内核触发 OOM",
};

export function eventLabel(kind: string) {
  return eventLabels[kind] ?? (hostLabels[kind] ? hostLabels[kind] + "过高" : kind);
}

export function eventValue({ kind, peak }: Activity["events"][number]) {
  if (peak === null) return;
  if (kind === "docker_exit") return "退出码 " + peak;
  if (kind === "oom_kill") return "终止 " + peak + " 次";
  return "峰值 " + formatMetric(kind, peak);
}

export const ranges = new Map([
  [900, "15 分钟"],
  [3600, "1 小时"],
  [21600, "6 小时"],
  [86400, "24 小时"],
  [604800, "7 天"],
  [2592000, "30 天"],
  [7776000, "90 天"],
  [31536000, "365 天"],
]);

export interface MonitorFilters {
  container: string;
  metric: string;
  span: number;
  to?: number;
  before?: number;
}

export function monitorFilters(params: URLSearchParams): MonitorFilters {
  const container = params.get("container") ?? "";
  const metric = params.get("metric") ?? "";
  const seconds = Number(params.get("span"));
  const span = ranges.has(seconds) ? seconds : 3600;
  const end = Number(params.get("to"));
  const to = Number.isInteger(end) && end >= span && end <= 253402300799 ? end : undefined;
  const before = Number(params.get("before"));
  return {
    container,
    metric: Object.hasOwn(metricLabels(container), metric) ? metric : "cpu_pct",
    span,
    to,
    before: to && Number.isSafeInteger(before) && before > 0 ? before : undefined,
  };
}

export function eventWindow(
  { kind, container, peak_at }: Activity["events"][number],
  now: number,
): MonitorFilters {
  const metric =
    kind === "docker_oom" || kind === "oom_kill"
      ? "memory_used"
      : kind.startsWith("docker_")
        ? "running_pct"
        : kind;
  return { metric, container, span: 900, to: Math.min(now, peak_at + 450) };
}

const number = new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 2 });
const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];

export function formatMetric(key: string, value: number | undefined) {
  if (value === undefined) return "—";
  if (key.endsWith("_pct")) return number.format(value) + "%";
  if (key.startsWith("load") || key === "cores" || key === "oom_kill") return number.format(value);
  let n = 0;
  while (value >= 1024 && n < units.length - 1) {
    value /= 1024;
    n++;
  }
  return number.format(value) + " " + units[n] + (key.endsWith("_bps") ? "/s" : "");
}
