//! Batched forwarding: every second or every 1,000 lines, JSON push with structured metadata.

use std::{collections::BTreeMap, time::Duration};

use serde_json::{Value, json};
use tokio::{sync::mpsc::Receiver, time::Instant};

use crate::ingest::Line;

pub const BATCH_LINES: usize = 1_000;
const BATCH_AGE: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(10);

pub async fn forward(client: reqwest::Client, base_url: String, mut rx: Receiver<Line>) {
    let url = format!("{base_url}/loki/api/v1/push");
    let mut batch = Vec::with_capacity(BATCH_LINES);
    loop {
        let Some(first) = rx.recv().await else { return };
        batch.push(first);
        let deadline = Instant::now() + BATCH_AGE;
        while batch.len() < BATCH_LINES {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(line)) => batch.push(line),
                Ok(None) | Err(_) => break,
            }
        }
        send(&client, &url, &batch).await;
        batch.clear();
    }
}

/// Retries until Loki takes the batch. Only a permanent rejection (4xx other than 429) gives up,
/// and it is logged with the line count.
async fn send(client: &reqwest::Client, url: &str, batch: &[Line]) {
    let body = encode(batch);
    let mut backoff = Duration::from_millis(250);
    loop {
        match client.post(url).json(&body).send().await {
            Ok(r) if r.status().is_success() => return,
            Ok(r) if r.status().is_client_error() && r.status().as_u16() != 429 => {
                let status = r.status();
                let text = r.text().await.unwrap_or_default();
                tracing::error!(%status, lines = batch.len(), "loki rejected batch: {text}");
                return;
            }
            Ok(r) => tracing::warn!(status = %r.status(), "loki push failed, retrying"),
            Err(e) => tracing::warn!("loki unreachable, retrying: {e}"),
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

pub fn encode(batch: &[Line]) -> Value {
    let mut streams: BTreeMap<&BTreeMap<String, String>, Vec<Value>> = BTreeMap::new();
    for l in batch {
        let ts = l.ts.to_string();
        let entry = if l.metadata.is_empty() {
            json!([ts, l.text])
        } else {
            json!([ts, l.text, l.metadata])
        };
        streams.entry(&l.labels).or_default().push(entry);
    }
    let streams: Vec<Value> = streams
        .into_iter()
        .map(|(labels, values)| json!({"stream": labels, "values": values}))
        .collect();
    json!({ "streams": streams })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::push::decode_json;

    #[test]
    fn encode_groups_by_labels_and_round_trips() {
        let line = |svc: &str, ts| Line {
            labels: BTreeMap::from([("service".to_owned(), svc.to_owned())]),
            ts,
            text: "x".into(),
            metadata: BTreeMap::new(),
        };
        let body = encode(&[line("a", 1), line("b", 2), line("a", 3)]);
        assert_eq!(body["streams"].as_array().unwrap().len(), 2);
        assert_eq!(decode_json(body.to_string().as_bytes()).unwrap().len(), 3);
    }
}
