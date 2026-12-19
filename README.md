# Hostlever

Hostlever 用于管理一台 Linux 主机。中文控制台提供[资源监控](#资源监控)、Docker 容器状态、预定义 Action 和实时执行日志。也可以给单个 Action 开启带独立 Token 的 webhook。

## 安装

从 [GitHub Releases](https://github.com/rhnu/hostlever/releases) 下载与 `uname -m` 匹配的 `hostlever-<版本>-linux-<架构>.tar.gz`。支持 `x86_64` 和 `aarch64`。如果还没有以 `hostlever-` 开头的发行包，可先[从源码构建](#从源码构建)。已安装旧版的主机请先阅读[旧版迁移](#旧版迁移)。

把选中的发行包放在单独的目录中。以部署地址 `https://ops.example.com` 为例，在该目录执行以下命令。

```sh
(
  set -e
  set -- hostlever-*-linux-"$(uname -m)".tar.gz
  tar -xzf "$1"
  cd "${1%.tar.gz}"
  sudo ./hostlever service install --origin https://ops.example.com
)
```

安装器使用 systemd 和系统账户管理工具，首次安装会生成网页登录 Token 并输出到当前终端。管理员也可从 `/etc/hostlever/config.toml` 读取该 Token。示例 webhook 使用另一个随机 Token。配置由 root 拥有，`hostlever` 组可读，运行记录保存在 `/var/lib/hostlever/runs.sqlite3`。

将 HTTPS 反向代理指向 `127.0.0.1:7380`。例如 Caddy 的站点配置如下，域名须与 `server.origin` 一致。

```caddyfile
ops.example.com {
    reverse_proxy 127.0.0.1:7380
}
```

打开站点并用管理员 Token 登录。网页会随设备的系统设置自动切换浅色与深色主题。支持安装网页应用的浏览器可以将 Hostlever 添加到主屏幕或应用列表。若代理会缓冲流式响应，请为 `/api/runs/` 关闭响应缓冲，以便日志及时显示。

### 升级 Hostlever

等待执行和排队的动作结束，解压新版本并再次运行 `sudo ./hostlever service install`。安装器更新二进制和 [systemd unit](packaging/hostlever.service)，保留现有配置、脚本和数据库，随后重启服务。

### 旧版迁移

Runlever 0.5.0 及更早的发行包沿用原名，未包含资源监控。Hostlever 使用新的服务账户和目录。安装器不会自动迁移旧数据，直接安装会创建一套独立配置。

1. 等待动作和队列结束，执行 `sudo systemctl disable --now runlever.service`。备份旧配置、脚本和整个状态目录，包括 SQLite 的附属文件。
2. 将 `/etc/runlever/config.toml` 复制到 `/etc/hostlever/config.toml`，保留现有 Token 和站点地址。将自定义脚本从 `/usr/local/lib/runlever/` 复制到 `/usr/local/lib/hostlever/`，同步修改配置中的脚本路径。若目标已存在，先核对内容，避免覆盖。
3. 为迁移的数据预先创建 `hostlever` 系统组和同名系统账户，主目录设为 `/var/lib/hostlever`，登录 Shell 设为 `/usr/sbin/nologin`。将 `/var/lib/runlever/` 的内容复制到 `/var/lib/hostlever/`，将新状态目录及其内容的属主和属组设为 `hostlever:hostlever`。按需授予新账户脚本执行和 Docker 访问权限。不要让两个服务共用同一状态目录或端口。
4. 从 0.4.0 或更早版本迁移时，把 Action 顶层的 `webhook` 移到 `expose.webhook`，给需要从网页运行的 Action 添加 `expose.web = true`。使用 `sudo ./hostlever check --config /etc/hostlever/config.toml` 检查配置，再运行 `sudo ./hostlever service install`。服务启动后需要重新登录网页。

## 资源监控

`hostlever serve` 启动后持续采集本机数据。关闭网页或没有配置 Action 时，采集仍会继续。网页「资源监控」显示主机概览、容器状态和历史趋势。选择指标和时段可以查看均值、最低值和峰值。选择容器名称可查看该容器最近一小时的趋势，选择资源事件可定位到峰值或事件发生时间附近的 15 分钟。同期执行记录按实际启动时间显示最近 20 次 Action，点击可查看输出。

### 采样和保留

`/etc/hostlever/config.toml` 省略 `[monitor]` 时使用以下默认值。已有配置升级后也会启用监控。配置变更在重启服务后生效。

```toml
[monitor]
enabled = true
interval_seconds = 5
raw_retention_days = 7
minute_retention_days = 90
hour_retention_days = 0
event_retention_days = 365
docker = true
docker_socket = "/var/run/docker.sock"
```

- `interval_seconds` 取 1 到 3600 的整数。每轮只采集一次，忙时跳过错过的周期。两次采样之间的短峰值可能漏掉。网页概览最快每 5 秒刷新，隐藏标签页时暂停轮询。
- 原始和分钟数据至少保留 1 天，分钟保留期须覆盖原始数据，小时保留期须覆盖分钟数据。小时汇总和已结束事件可各自设为 0，表示长期保留。事件按结束时间清理。监控与 `[logs]` 的保留期互相独立。
- **小内存 VPS** 可从 30 秒采样、原始数据 1 天、分钟数据 14 天、小时数据 180 天、事件 90 天开始。增大间隔可以减少采集与写入次数，缩短保留期主要节省磁盘。没有 Docker 时设 `docker = false`。设 `enabled = false` 会停用采集、查询和清理，已有监控数据保留在磁盘。
- 每个时间段记录各指标的样本数、总和、最小值和最大值。计算均值时按有效样本数加权，缺测不填零。时间跨度越大或数据越旧，曲线粒度越粗。原始数据过期后，查询边界落在汇总时段内时会包含该时段的整个汇总值。

监控数据位于状态目录的 `monitor.sqlite3`，默认目录为 `/var/lib/hostlever`。每轮采样合并为一次事务，分钟和小时结束后再汇总，过期数据按小时分批清理。SQLite 会复用释放的页。监控库使用 [WAL 和 NORMAL 同步](https://www.sqlite.org/pragma.html#pragma_synchronous) 减少同步写盘，突然断电或系统崩溃可能丢失最近的记录。执行历史仍使用独立的 `runs.sqlite3`。

### 指标与事件

- 主机 CPU 使用率不含空闲和 I/O 等待，另记 I/O 等待比例和 1、5、15 分钟平均负载。内存已用量按总量减可用量计算，同时记录缓存、Swap 用量与换入换出速率。支持 [Linux PSI](https://docs.kernel.org/accounting/psi.html) 时，内存和 I/O 压力采用 `some avg10`。
- 空间占用统计根分区，使用率扣除普通用户无法使用的预留空间。磁盘吞吐汇总 `/sys/block` 下有设备关联的整盘。网络累计值和速率排除 `lo` 以及名称以 `veth`、`docker`、`br-` 开头的接口。首次采样、计数器回退或设备变化时，相关速率可能暂缺。
- 主机 CPU、内存、Swap、根分区或容器内存使用率达到 90%，I/O 等待或 PSI 达到 20%，或 1 分钟平均负载达到逻辑 CPU 数时，开始记录事件。连续超限合并成一次，保留峰值和峰值时间。单次采样超限也会记录。持续时间由采样时间估算，服务中断时不计入停机时间。内核 `oom_kill` 增量另记为事件。
- Docker 采集通过本机 Unix socket 读取 [Engine API](https://docs.docker.com/reference/api/engine/version/v1.48/)，需要 API 1.41 或更新版本。使用容器 ID 区分同名实例。只向运行中的容器请求单次统计，CPU 以一个逻辑核为 100%，内存用量按 [Docker CLI 口径](https://docs.docker.com/reference/cli/docker/container/stats/) 扣除非活跃文件缓存。Swap 和网络计数仅在引擎提供时显示。运行采样占比表示有效状态采样中处于运行状态的比例。
- 采集器最多并发两个 Docker 请求，整轮限时 3 秒。Docker 不可用时主机监控继续。Hostlever 启动后按采样间隔读取容器启动、退出和 OOM 事件，同一 ID 再次启动记为重启。[Docker 仅返回最近 256 条事件](https://docs.docker.com/reference/cli/docker/system/events/)，事件密集或服务停机时可能漏记。
- 监控接口沿用网页管理员会话。安装器不会自动授予 Docker 权限。监控只发送 GET 请求，但能访问常规 rootful Docker socket 的服务账户仍具有[主机 root 级能力](https://docs.docker.com/engine/install/linux-postinstall/)。可将 `docker_socket` 指向已授权的 Rootless Docker 套接字。

## 定义动作

编辑 `/etc/hostlever/config.toml`。完整的 [示例配置](examples/config.toml) 给出了 Compose 管理、自选项目重启、固定重启 Forgejo 和单行命令四种用法。配套的 [脚本](examples/compose.sh) 安装在 `/usr/local/lib/hostlever/compose.sh`。示例中的 `/opt/forgejo` 和 `/opt/immich` 应替换为本机实际的项目目录。

- `label` 是 Action 和枚举选项在网页上的名称。枚举项由管理员显式声明，`value` 是实际交给进程的值。客户端只提交选项 ID。
- `inputs = { project = "projects" }` 让用户从 `enums.projects` 中选择。也可写 `project = { enum = "projects", label = "项目" }` 自定义控件名称。输入和选项按声明顺序展示。
- `exec.program` 直接启动程序，`exec.args` 中每个固定字符串或 `{ param = "project" }` 都是一个独立参数。脚本的位置参数从 `$1` 开始。`exec.cwd` 可为固定目录或参数引用。
- `exec.command` 接受管理员编写的固定 Shell 命令。例如 `exec = { command = 'docker compose --project-directory "$1" restart', args = [{ param = "project" }] }`。执行器调用 `/bin/sh -c`，通过独立的位置参数传值。
- `call` 引用另一个 Action。`bind` 以选项 ID 固定参数。网页上的动作只显示尚未绑定的输入，所有输入均已绑定时可直接点击运行。
- `lock = { param = "project" }` 按枚举和选项 ID 互斥。引用同一枚举同一选项的动作共享锁，派生 Action 也参与互斥。

Action、组、枚举、选项和参数的 ID 使用字母、数字、下划线或连字符，首字符为字母、数字或下划线。修改后执行以下命令使配置生效。

```sh
sudo /usr/local/bin/hostlever check --config /etc/hostlever/config.toml
sudo systemctl restart hostlever
```

服务以专用账户 `hostlever` 的身份执行命令。按实际动作配置目录读取权限和工具访问权限。如果主机通过 `docker` 组管理 Docker socket，管理员可执行 `sudo usermod -aG docker hostlever` 后重启 Hostlever 服务。能够访问常规 rootful Docker socket 的账户具有主机 root 级能力。[Docker 主机权限说明](https://docs.docker.com/engine/install/linux-postinstall/)

### 执行入口

在各 Action 的配置表内通过 `expose` 独立开启网页和 webhook。省略 `expose` 时，两种入口都关闭。`call` 可以引用入口均关闭的 Action，派生 Action 自行声明入口。

- `expose.web = true` 将动作列在「动作」页面并允许从网页运行。未开启时，网页执行接口返回 `404`。
- `expose.webhook = { token = "独立的随机密钥" }` 开启 webhook。可以和 `expose.web = true` 写在同一个 Action 表内。

### 分组、并发和排队

```toml
[groups.compose]
label = "Compose 管理"
max_concurrent = 2

[queue]
max_wait_seconds = 60
max_pending = 16
```

在现有 Action 的配置表中设置 `group = "compose"`，网页会按组展示。组内并发上限为 `1` 时全组串行，设为 `2` 时可同时执行两条。省略 `max_concurrent` 时只按组展示。派生 Action 继承目标的组，如果目标未分组，则可单独指定组。

Action 必须同时满足组并发上限和参数锁条件才能启动。例如 Compose 组允许两条并行时，两个不同项目可以同时操作，同一项目仍然互斥。暂时无法执行的请求进入队列，服务按受理顺序启动当前满足条件的请求。

`max_wait_seconds` 是等待启动的时限，默认 60 秒，须为正整数。`max_pending` 是全服务可等待的请求数，默认 16，运行中的请求不计入。设为 0 可关闭排队。等待超时后，记录显示「排队超时」，命令不会启动。

## Webhook

各 webhook 使用独立密钥。未启用的地址返回 `404`，认证失败返回 `401`。请求使用 `Authorization: Bearer`。

```sh
curl --fail-with-body -X POST https://ops.example.com/hooks/restart-forgejo \
  -H "Authorization: Bearer $HOSTLEVER_HOOK_TOKEN" \
  -H 'Content-Type: application/json' -d '{}'
```

无参数动作也接受空正文。对于仍有枚举输入的动作，正文直接提交键值对象，例如 `{"project":"immich"}`。成功受理返回 `202` 和 `{"run_id":123}`，排队中的请求也有执行记录。队列满时，需要等待的新请求返回 `429`。未知选项、额外字段或覆盖绑定值会被拒绝。管理员可在网页查询网页及 webhook 触发的运行。

## 执行记录与日志保留

在动作所在行选择参数并点击“运行”，请求受理后，页面底部会展开此次执行的日志。收起抽屉后，命令继续执行。可从动作行重新查看最近一次执行，也可在“执行记录”按动作、状态和来源筛选，打开任意一次运行。

抽屉实时显示排队和运行状态，按序接收 stdout、stderr。向上翻阅会暂停跟随，打开“跟随输出”可回到最新内容。刷新页面可以回到同一次运行。进程输出收齐后记录退出结果，零退出码标为成功。服务重启时会将此前排队中的和运行中的请求标为中断。

`GET /api/runs/{id}` 中，`submitted_at` 是受理时间，命令尚未启动时 `started_at` 为 `null`。`selection_labels` 提供已选参数和选项的显示名称，`target_label` 在当前配置能找到目标时提供目标名称。排队和排队超时分别使用 `queued` 和 `queue_timeout` 状态。事件流以 `status` 传送进行中的状态，以 `done` 传送最终结果。

```toml
[logs]
retention_days = 30
request_parameters = true
```

保留天数为正整数，默认 30。服务启动及其后每小时按**结束时间**清理到期的输出。活跃任务继续保留输出，运行摘要与退出结果一直可查。没有输出和输出已清理会分别显示。SQLite 会复用删除正文后释放的数据页。

使用 `systemctl status hostlever` 查看系统服务，使用 `journalctl -u hostlever` 查看运行器的诊断信息。`request_parameters` 控制是否在服务日志中记录通过校验的请求选项 ID，默认开启。网页的执行记录始终保留选项 ID。程序会在写入输出前遮盖已配置的登录和 webhook Token。

## 从源码构建

准备稳定版 Rust、C 编译器及满足 `web/package.json` 引擎要求的 Node.js。先构建 React 前端，再编译 Rust 二进制。SQLite 和前端资源随二进制分发。

```sh
npm --prefix web ci
npm --prefix web run build
cargo build --release --locked
```

构建产物为 `target/release/hostlever`。推送 Git 标签后，[发布流程](.github/workflows/ci.yml) 会构建 Linux x86_64 和 ARM64 发行包并发布到对应的 GitHub Release。压缩包名为 `hostlever-<版本>-linux-<架构>.tar.gz`，版本取自 `Cargo.toml`。解压后的同名目录包含 `hostlever` 和 `LICENSE`。

本地前台运行使用 `hostlever serve --config <配置文件> --state-dir <数据目录>`。`check` 可以验证示例结构。实际启动前需要替换示例 Token 并配置外部 HTTPS 地址。

[服务入口](src/main.rs) 读取[配置](src/config.rs)，分别启动 [Action 执行器](src/engine.rs) 和[监控任务](src/monitor.rs)。监控任务并行读取[主机计数器](src/monitor/host.rs)和 [Docker 数据](src/monitor/docker.rs)，在[独立事务](src/monitor/store.rs)内处理[分级汇总](src/monitor/history.rs)与[资源事件](src/monitor/events.rs)。[HTTP 接口](src/http.rs) 将监控与执行记录按时间关联，供[监控页面](web/src/MonitorPage.tsx)查看。

## 许可证

Hostlever 采用 [GNU GPL 第 3 版](LICENSE)（`GPL-3.0-only`）。发行包附带许可证全文。
