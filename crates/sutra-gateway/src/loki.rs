//! Batched forwarding: every second, 1,000 lines or 1 MiB, JSON push with structured metadata.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use axum::body::Bytes;
use reqwest::header::CONTENT_TYPE;
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc::Receiver, watch},
    time::Instant,
};

use crate::{
    ingest::Line,
    pipeline::{Budget, stopped},
};

pub const BATCH_LINES: usize = 1_000;
/// Loki's internal gRPC limit is 4 MiB; a batch above it would fail for good.
const BATCH_BYTES: usize = 1024 * 1024;
const BATCH_AGE: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Taken,
    Retry,
    /// Something in the content is refused for good.
    Rejected(u16),
}

/// Runs until `stop` turns true (or every sender is gone) and the queue is empty.
pub async fn forward(
    client: reqwest::Client,
    base_url: String,
    rx: Receiver<Line>,
    stop: watch::Receiver<bool>,
    budget: Arc<Budget>,
) {
    let url = format!("{base_url}/loki/api/v1/push");
    let post = |body: Bytes| {
        let request = client
            .post(&url)
            .header(CONTENT_TYPE, "application/json")
            .body(body);
        async move {
            match request.send().await {
                Ok(r) => {
                    let result = outcome(r.status().as_u16());
                    if result == Outcome::Retry {
                        tracing::warn!(status = %r.status(), "loki push failed, retrying");
                    }
                    result
                }
                Err(e) => {
                    tracing::warn!("loki unreachable, retrying: {e}");
                    Outcome::Retry
                }
            }
        }
    };
    run(&post, rx, stop, &budget).await;
}

async fn run<F, Fut>(
    post: &F,
    mut rx: Receiver<Line>,
    mut stop: watch::Receiver<bool>,
    budget: &Budget,
) where
    F: Fn(Bytes) -> Fut,
    Fut: Future<Output = Outcome>,
{
    let mut batch = Vec::with_capacity(BATCH_LINES);
    let mut closed = false;
    loop {
        let first = tokio::select! {
            line = rx.recv() => line,
            _ = stopped(&mut stop), if !closed => {
                // What is queued still comes out of `recv`.
                rx.close();
                closed = true;
                continue;
            }
        };
        let Some(first) = first else { return };
        let mut bytes = first.cost;
        batch.push(first);
        let deadline = Instant::now() + BATCH_AGE;
        while batch.len() < BATCH_LINES && bytes < BATCH_BYTES {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(line)) => {
                    bytes += line.cost;
                    batch.push(line);
                }
                Ok(None) | Err(_) => break,
            }
        }
        send(post, &batch).await;
        budget.release(&batch);
        batch.clear();
    }
}

/// Retries until Loki answers. A rejected batch is halved until the bad lines stand alone, so they
/// lose only themselves. Returns how many were lost.
async fn send<F, Fut>(post: &F, batch: &[Line]) -> usize
where
    F: Fn(Bytes) -> Fut,
    Fut: Future<Output = Outcome>,
{
    let mut lost = 0;
    let mut last_status = 0;
    let mut todo = vec![batch];
    while let Some(part) = todo.pop() {
        let body = Bytes::from(encode(part).to_string());
        let mut backoff = Duration::from_millis(250);
        loop {
            match post(body.clone()).await {
                Outcome::Taken => break,
                Outcome::Rejected(status) if part.len() <= 1 => {
                    lost += part.len();
                    last_status = status;
                    break;
                }
                Outcome::Rejected(_) => {
                    let (left, right) = part.split_at(part.len() / 2);
                    todo.extend([right, left]);
                    break;
                }
                Outcome::Retry => {}
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
    }
    if lost > 0 {
        tracing::error!(lines = lost, status = last_status, "loki rejected lines");
    }
    lost
}

/// Authentication, routing and rate answers are about the request, not about its lines: splitting
/// would lose every one of them.
fn outcome(status: u16) -> Outcome {
    match status {
        200..=299 => Outcome::Taken,
        401 | 403 | 404 | 408 | 429 => Outcome::Retry,
        400..=499 => Outcome::Rejected(status),
        _ => Outcome::Retry,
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
    use std::sync::Mutex;

    use super::*;
    use crate::ingest::push::decode_json;

    fn line(svc: &str, ts: i64, text: &str) -> Line {
        Line {
            labels: BTreeMap::from([("service".to_owned(), svc.to_owned())]),
            ts,
            text: text.into(),
            metadata: BTreeMap::new(),
            cost: 0,
        }
    }

    #[test]
    fn encode_groups_by_labels_and_round_trips() {
        let body = encode(&[line("a", 1, "x"), line("b", 2, "x"), line("a", 3, "x")]);
        assert_eq!(body["streams"].as_array().unwrap().len(), 2);
        assert_eq!(decode_json(body.to_string().as_bytes()).unwrap().len(), 3);
    }

    #[test]
    fn only_content_errors_reject_lines() {
        for (status, want) in [
            (204, Outcome::Taken),
            (400, Outcome::Rejected(400)),
            (413, Outcome::Rejected(413)),
            (422, Outcome::Rejected(422)),
            (401, Outcome::Retry),
            (404, Outcome::Retry),
            (429, Outcome::Retry),
            (500, Outcome::Retry),
            (503, Outcome::Retry),
        ] {
            assert_eq!(outcome(status), want, "{status}");
        }
    }

    #[tokio::test]
    async fn a_bad_line_only_loses_itself() {
        let batch: Vec<Line> = (0..1_000)
            .map(|i| line("a", i, ["ok", "bad"][usize::from(i == 617)]))
            .collect();
        let taken = Mutex::new(Vec::new());
        let calls = Mutex::new(0);
        let post = |body: Bytes| {
            let lines = decode_json(&body).unwrap();
            *calls.lock().unwrap() += 1;
            let bad = lines.iter().any(|l| l.text == "bad");
            if !bad {
                taken.lock().unwrap().extend(lines.iter().map(|l| l.ts));
            }
            std::future::ready(match bad {
                true => Outcome::Rejected(400),
                false => Outcome::Taken,
            })
        };
        assert_eq!(send(&post, &batch).await, 1);
        let want: Vec<i64> = (0..1_000).filter(|i| *i != 617).collect();
        assert_eq!(*taken.lock().unwrap(), want);
        assert!(*calls.lock().unwrap() <= 21);
    }

    #[tokio::test]
    async fn retries_until_loki_answers() {
        let calls = Mutex::new(0);
        let post = |_: Bytes| {
            let mut n = calls.lock().unwrap();
            *n += 1;
            std::future::ready(match *n {
                3 => Outcome::Taken,
                _ => Outcome::Retry,
            })
        };
        assert_eq!(send(&post, &[line("a", 1, "x")]).await, 0);
        assert_eq!(*calls.lock().unwrap(), 3);
    }

    #[tokio::test]
    async fn stop_drains_the_queue_although_a_sender_is_still_alive() {
        let (tx, rx) = tokio::sync::mpsc::channel(10);
        let (stop, stopped) = watch::channel(false);
        for i in 0..5 {
            tx.send(line("a", i, "x")).await.unwrap();
        }
        stop.send(true).unwrap();
        let sent = Mutex::new(0);
        let post = |body: Bytes| {
            *sent.lock().unwrap() += decode_json(&body).unwrap().len();
            std::future::ready(Outcome::Taken)
        };
        let budget = Arc::new(Budget::default());
        run(&post, rx, stopped, &budget).await;
        assert_eq!(*sent.lock().unwrap(), 5);
        assert!(tx.send(line("a", 9, "x")).await.is_err());
    }
}
