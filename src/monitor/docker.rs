//! Read-only access to the local Docker Engine API.
mod client;
mod events;
mod stats;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
use tokio::time::Instant;
use tracing::{info, warn};

use super::{Container, Incident, Metrics};
use client::Client;
use events::Events;
use stats::{Cpu, Stats};

pub(super) struct Docker {
    socket: PathBuf,
    api: Option<u16>,
    events: Events,
    cpu: HashMap<String, Cpu>,
    cursor: usize,
    partial: bool,
}

impl Docker {
    pub(super) fn new(socket: PathBuf) -> Self {
        Self {
            socket,
            api: None,
            events: Events::new(),
            cpu: HashMap::new(),
            cursor: 0,
            partial: false,
        }
    }

    /// A failed list makes Docker unavailable. After obtaining the list, keep
    /// each successful result and signal a partial sample if anything fails.
    pub(super) async fn sample(&mut self) -> Result<(Vec<Container>, Vec<Incident>, bool)> {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut client = Client::new(&self.socket, deadline);
        let api = match self.api.take() {
            Some(api) => api,
            None => negotiate(&mut client)
                .await
                .context("check Docker API version")?,
        };
        let mut containers = list(&mut client, api)
            .await
            .context("list Docker containers")?;
        self.api = Some(api);

        let mut failure = None;
        let events = match self.events.read(&mut client, api, &containers).await {
            Ok(events) => events,
            Err(error) => {
                failure = Some(error.context("read Docker events"));
                Vec::new()
            }
        };
        for event in &events {
            if event.kind == "docker_restart" || event.kind == "docker_start" {
                self.cpu.remove(&event.container);
            }
        }

        let mut jobs: Vec<_> = containers
            .iter_mut()
            .filter(|c| c.state == "running")
            .collect();
        let count = jobs.len();
        if count > 0 {
            // If Docker stalls, give other containers priority next time.
            self.cursor %= count;
            jobs.rotate_left(self.cursor);
        }
        let mut jobs = jobs.into_iter();
        let mut next_cpu = HashMap::with_capacity(count);
        let mut record = |container: &mut Container, result: Result<Stats>| {
            self.cursor += 1;
            match result {
                Ok(stats) => {
                    if let Some(cpu) =
                        stats.record(&mut container.metrics, self.cpu.get(&container.id))
                    {
                        next_cpu.insert(container.id.clone(), cpu);
                    }
                }
                Err(error) => {
                    failure.get_or_insert_with(|| {
                        error.context(format!("read Docker stats for {}", container.id))
                    });
                }
            }
        };
        let mut second = Client::new(&self.socket, deadline);
        while Instant::now() < deadline
            && let Some(left) = jobs.next()
        {
            let request = Stats::read(&mut client, api, &left.id);
            if let Some(right) = jobs.next() {
                let (a, b) = tokio::join!(request, Stats::read(&mut second, api, &right.id));
                record(left, a);
                record(right, b);
            } else {
                record(left, request.await);
            }
        }
        if jobs.len() > 0 {
            failure.get_or_insert_with(|| {
                anyhow!(
                    "Docker sampling timeout with {} containers pending",
                    jobs.len()
                )
            });
        }
        self.cpu = next_cpu;
        match (&failure, self.partial) {
            (Some(error), false) => warn!(?error, "incomplete Docker sample"),
            (None, true) => info!("Docker sampling fully restored"),
            _ => {}
        }
        self.partial = failure.is_some();
        Ok((containers, events, self.partial))
    }
}

async fn negotiate(client: &mut Client<'_>) -> Result<u16> {
    #[derive(Deserialize)]
    struct Version {
        #[serde(rename = "ApiVersion")]
        api: String,
    }

    let body = client.get("/version", 64 * 1024).await?;
    let version: Version = serde_json::from_slice(&body)?;
    let minor = version
        .api
        .strip_prefix("1.")
        .context("unsupported Docker API version")?
        .parse::<u16>()?;
    ensure!(
        minor >= 41,
        "Docker API 1.41 or newer required for one-shot stats"
    );
    Ok(minor.min(57))
}

async fn list(client: &mut Client<'_>, api: u16) -> Result<Vec<Container>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Summary {
        id: String,
        names: Option<Vec<String>>,
        state: String,
    }

    let path = format!("/v1.{api}/containers/json?all=true");
    let body = client.get(&path, 2 * 1024 * 1024).await?;
    let summaries: Vec<Summary> = serde_json::from_slice(&body)?;
    summaries
        .into_iter()
        .map(|summary| {
            validate_id(&summary.id)?;
            let name = summary
                .names
                .as_ref()
                .and_then(|names| names.first())
                .map(|name| name.trim_start_matches('/'))
                .filter(|name| !name.is_empty())
                .unwrap_or(&summary.id[..12])
                .to_owned();
            Ok(Container {
                id: summary.id,
                name,
                state: summary.state,
                metrics: Metrics::new(),
            })
        })
        .collect()
}

fn validate_id(id: &str) -> Result<()> {
    ensure!(
        id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid Docker container ID"
    );
    Ok(())
}
