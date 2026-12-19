//! Periodic host and container monitoring, independent of Action admission and logs.

mod docker;
mod events;
mod history;
mod host;
mod store;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use tracing::{error, info, warn};

use crate::{config::MonitorConfig, now};
use docker::Docker;
pub use events::Event;
pub use history::{History, SeriesQuery};
use host::Host;
use store::{Reader, Writer};

type Metrics = BTreeMap<String, f64>;

#[derive(Serialize)]
struct Container {
    id: String,
    name: String,
    state: String,
    metrics: Metrics,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum DockerStatus {
    Pending,
    Disabled,
    Unavailable,
    Ok,
}

/// Only the most recent frame lives in memory, shared across all viewers.
#[derive(Serialize)]
pub struct Snapshot {
    enabled: bool,
    interval_seconds: u32,
    at: Option<i64>,
    host: Metrics,
    containers: Vec<Container>,
    docker: DockerStatus,
    errors: Vec<&'static str>,
}

impl Snapshot {
    fn empty(config: &MonitorConfig) -> Self {
        Self {
            enabled: config.enabled,
            interval_seconds: config.interval_seconds,
            at: None,
            host: Metrics::new(),
            containers: Vec::new(),
            docker: if config.enabled && config.docker {
                DockerStatus::Pending
            } else {
                DockerStatus::Disabled
            },
            errors: Vec::new(),
        }
    }
}

struct Incident {
    at: i64,
    kind: String,
    container: String,
    name: String,
    value: Option<f64>,
}

#[derive(Clone)]
pub struct Monitor {
    latest: watch::Receiver<Arc<Snapshot>>,
    reader: Option<Reader>,
}

impl Monitor {
    /// A failed monitoring database must not prevent the operator from running Actions.
    pub fn start(dir: &Path, config: &MonitorConfig) -> Self {
        let (tx, latest) = watch::channel(Arc::new(Snapshot::empty(config)));
        if !config.enabled {
            return Self {
                latest,
                reader: None,
            };
        }
        let (writer, reader) = match store::open(dir, config) {
            Ok((writer, reader)) => (Some(writer), Some(reader)),
            Err(error) => {
                error!(?error, "could not open monitoring history");
                (None, None)
            }
        };
        info!(
            interval_seconds = config.interval_seconds,
            docker = config.docker,
            "starting resource monitor"
        );
        let config = config.clone();
        tokio::spawn(async move {
            if let Err(error) = collect(config, writer, tx).await {
                error!(?error, "resource monitoring stopped");
            }
        });
        Self { latest, reader }
    }

    pub fn snapshot(&self) -> Result<Arc<Snapshot>> {
        let latest = self.latest.borrow().clone();
        if latest.enabled {
            self.latest
                .has_changed()
                .context("resource monitor stopped")?;
        }
        Ok(latest)
    }

    pub async fn history(&self, query: SeriesQuery) -> Result<History> {
        self.reader
            .as_ref()
            .context("monitoring history unavailable")?
            .read(move |db, config| history::query(db, config, query))
            .await
    }

    pub async fn events(&self, from: i64, to: i64, before: Option<i64>) -> Result<Vec<Event>> {
        self.reader
            .as_ref()
            .context("monitoring history unavailable")?
            .read(move |db, _| events::list(db, from, to, before))
            .await
    }
}

const HOST_FAILURE: &str = "主机采集失败";
const PARTIAL_DOCKER: &str = "部分 Docker 指标或事件暂时无法采集";
const STORE_FAILURE: &str = "监控记录写入失败，请检查服务日志和磁盘空间";

async fn collect(
    config: MonitorConfig,
    mut writer: Option<Writer>,
    tx: watch::Sender<Arc<Snapshot>>,
) -> Result<()> {
    let mut host = Host::default();
    let mut docker = config
        .docker
        .then(|| Docker::new(config.docker_socket.clone()));
    let mut timer = tokio::time::interval(Duration::from_secs(config.interval_seconds.into()));
    // Never enqueue catch-up work on a busy VPS.
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    while !tx.is_closed() {
        timer.tick().await;
        let mut frame = Snapshot::empty(&config);
        let at = now();
        frame.at = Some(at);
        let (host_result, docker_result) = tokio::join!(
            tokio::task::spawn_blocking(move || {
                let result = host.sample();
                (host, result)
            }),
            async {
                match &mut docker {
                    Some(docker) => Some(docker.sample().await),
                    None => None,
                }
            }
        );
        let (next_host, metrics) = host_result.context("join host sampler")?;
        host = next_host;
        match metrics {
            Ok(metrics) => frame.host = metrics,
            Err(error) => {
                if !tx.borrow().errors.contains(&HOST_FAILURE) {
                    warn!(?error, "host monitoring unavailable");
                }
                frame.errors.push(HOST_FAILURE);
            }
        }
        let mut incidents = Vec::new();
        match docker_result {
            None => {}
            Some(Ok((mut containers, events, partial))) => {
                for container in &mut containers {
                    container.metrics.insert(
                        "running_pct".into(),
                        if container.state == "running" {
                            100.0
                        } else {
                            0.0
                        },
                    );
                }
                frame.containers = containers;
                incidents = events;
                frame.docker = DockerStatus::Ok;
                if tx.borrow().docker == DockerStatus::Unavailable {
                    info!("Docker monitoring resumed");
                }
                if partial {
                    frame.errors.push(PARTIAL_DOCKER);
                }
            }
            Some(Err(error)) => {
                if tx.borrow().docker != DockerStatus::Unavailable {
                    warn!(?error, "Docker monitoring unavailable");
                }
                frame.docker = DockerStatus::Unavailable;
            }
        }

        if let Some(mut db) = writer {
            let (db, mut sample, result) = tokio::task::spawn_blocking(move || {
                let result = db.write(at, &frame, incidents);
                (db, frame, result)
            })
            .await
            .context("join monitoring writer")?;
            writer = Some(db);
            let failed = tx.borrow().errors.contains(&STORE_FAILURE);
            if let Err(error) = result {
                if !failed {
                    error!(?error, "could not persist monitoring sample");
                }
                sample.errors.push(STORE_FAILURE);
            } else if failed {
                info!("monitoring writes resumed");
            }
            frame = sample;
        } else {
            frame.errors.push("监控数据库不可用，仅显示实时数据");
        }
        tx.send_replace(Arc::new(frame));
    }
    Ok(())
}
