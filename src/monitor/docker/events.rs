use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::Deserialize;

use super::client::Client;
use super::{Container, Incident, validate_id};

/// Query complete, disjoint time windows. Docker keeps the last 256 events,
/// including containers that started and disappeared between two snapshots.
pub(super) struct Events {
    since: SystemTime,
    seen: HashSet<String>,
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "timeNano")]
    at: u64,
    #[serde(rename = "Action")]
    action: String,
    #[serde(rename = "Actor")]
    actor: Actor,
}

#[derive(Deserialize)]
struct Actor {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "Attributes")]
    attributes: Attributes,
}

#[derive(Deserialize)]
struct Attributes {
    name: Option<String>,
    #[serde(rename = "exitCode")]
    exit_code: Option<String>,
}

impl Events {
    pub(super) fn new() -> Self {
        Self {
            since: SystemTime::now(),
            seen: HashSet::new(),
        }
    }

    pub(super) async fn read(
        &mut self,
        client: &mut Client<'_>,
        api: u16,
        containers: &[Container],
    ) -> Result<Vec<Incident>> {
        let until = SystemTime::now();
        let events = if self.since < until {
            let path = query(
                api,
                self.since.duration_since(UNIX_EPOCH)?,
                until.duration_since(UNIX_EPOCH)?,
            );
            let body = client.get(&path, 1024 * 1024).await?;
            decode(&body, &self.seen).context("decode Docker events")?
        } else {
            Vec::new()
        };
        self.since = until;
        self.seen = containers
            .iter()
            .filter(|c| c.state != "created")
            .map(|c| c.id.clone())
            .collect();
        Ok(events)
    }
}

fn query(api: u16, since: Duration, until: Duration) -> String {
    // Both bounds are inclusive on the daemon. Exclude the previous endpoint.
    let since = since + Duration::from_nanos(1);
    let filters = url::form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "filters",
            r#"{"type":{"container":true},"event":{"start":true,"die":true,"oom":true}}"#,
        )
        .finish();
    format!(
        "/v1.{api}/events?since={}.{:09}&until={}.{:09}&{filters}",
        since.as_secs(),
        since.subsec_nanos(),
        until.as_secs(),
        until.subsec_nanos()
    )
}

pub(super) fn decode(body: &[u8], seen: &HashSet<String>) -> Result<Vec<Incident>> {
    let mut incidents = Vec::new();
    let mut active = HashSet::new();
    for event in serde_json::Deserializer::from_slice(body).into_iter::<Event>() {
        let Event {
            at,
            action,
            actor: Actor { id, attributes },
        } = event?;
        validate_id(&id)?;
        // Manual restarts emit both "start" and "restart". Automatic restarts
        // can emit just "start". Count a repeated start of the same ID once.
        let (kind, value) = match action.as_str() {
            "oom" => ("docker_oom", None),
            "die" => {
                active.insert(id.clone());
                let code = attributes
                    .exit_code
                    .as_deref()
                    .map(str::parse::<i32>)
                    .transpose()?;
                if code == Some(0) {
                    ("docker_stop", None)
                } else {
                    ("docker_exit", code.map(f64::from))
                }
            }
            "start" if seen.contains(&id) || !active.insert(id.clone()) => ("docker_restart", None),
            "start" => ("docker_start", None),
            _ => continue,
        };
        incidents.push(Incident {
            at: (at / 1_000_000_000) as i64,
            kind: kind.into(),
            name: attributes.name.unwrap_or_else(|| id[..12].to_owned()),
            container: id,
            value,
        });
    }
    Ok(incidents)
}
