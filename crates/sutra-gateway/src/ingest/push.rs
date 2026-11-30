//! `POST /loki/api/v1/push`: protobuf + snappy (Alloy) or JSON.

use std::collections::BTreeMap;

use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
};
use prost::Message;
use serde::Deserialize;

use super::{Line, proto};
use crate::{
    pipeline::{self, Reject},
    state::App,
};

/// Upper bound for a decompressed body, so a tiny snappy bomb cannot exhaust memory.
pub const MAX_BODY: usize = 16 * 1024 * 1024;

pub async fn push(
    State(app): State<App>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, (StatusCode, String)> {
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    let lines = if json {
        decode_json(&body)
    } else {
        decode_proto(&body)
    }
    .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    // A full queue answers 503, so the shipper keeps the lines and retries: nothing is dropped.
    pipeline::accept(&app, lines).map_err(|e| match e {
        Reject::Full => (
            StatusCode::SERVICE_UNAVAILABLE,
            "ingest queue full, retry".to_owned(),
        ),
        Reject::TooLarge => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "push too large, send smaller batches".to_owned(),
        ),
    })?;
    Ok(StatusCode::NO_CONTENT)
}

pub fn decode_proto(body: &[u8]) -> Result<Vec<Line>, String> {
    let len = snap::raw::decompress_len(body).map_err(|e| format!("bad snappy body: {e}"))?;
    if len > MAX_BODY {
        return Err(format!("decompressed body too large: {len} bytes"));
    }
    let raw = snap::raw::Decoder::new()
        .decompress_vec(body)
        .map_err(|e| format!("bad snappy body: {e}"))?;
    let req = proto::PushRequest::decode(raw.as_slice()).map_err(|e| format!("protobuf: {e}"))?;
    let mut out = Vec::new();
    for stream in req.streams {
        let labels = parse_labels(&stream.labels)?;
        for e in stream.entries {
            let t = e.timestamp.unwrap_or_default();
            out.push(Line {
                labels: labels.clone(),
                ts: t
                    .seconds
                    .saturating_mul(1_000_000_000)
                    .saturating_add(i64::from(t.nanos)),
                text: e.line,
                metadata: e
                    .structured_metadata
                    .into_iter()
                    .map(|p| (p.name, p.value))
                    .collect(),
                cost: 0,
            });
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
struct JsonPush {
    streams: Vec<JsonStream>,
}

#[derive(Deserialize)]
struct JsonStream {
    stream: BTreeMap<String, String>,
    values: Vec<JsonEntry>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum JsonEntry {
    Plain(String, String),
    Meta(String, String, BTreeMap<String, String>),
}

pub fn decode_json(body: &[u8]) -> Result<Vec<Line>, String> {
    let req: JsonPush = serde_json::from_slice(body).map_err(|e| format!("json: {e}"))?;
    let mut out = Vec::new();
    for s in req.streams {
        for v in s.values {
            let (ts, text, metadata) = match v {
                JsonEntry::Plain(ts, text) => (ts, text, BTreeMap::new()),
                JsonEntry::Meta(ts, text, meta) => (ts, text, meta),
            };
            out.push(Line {
                labels: s.stream.clone(),
                ts: ts.parse().map_err(|_| format!("bad timestamp {ts:?}"))?,
                text,
                metadata,
                cost: 0,
            });
        }
    }
    Ok(out)
}

/// Parses `{a="x", b="y\"z"}`.
pub fn parse_labels(s: &str) -> Result<BTreeMap<String, String>, String> {
    let err = || format!("bad label set {s:?}");
    let mut rest = s
        .trim()
        .strip_prefix('{')
        .and_then(|x| x.strip_suffix('}'))
        .ok_or_else(err)?
        .trim();
    let mut out = BTreeMap::new();
    while !rest.is_empty() {
        let (name, tail) = rest.split_once('=').ok_or_else(err)?;
        let tail = tail.trim_start().strip_prefix('"').ok_or_else(err)?;
        let mut value = String::new();
        let mut chars = tail.char_indices();
        let end = loop {
            match chars.next().ok_or_else(err)? {
                (i, '"') => break i,
                (_, '\\') => match chars.next().ok_or_else(err)?.1 {
                    'n' => value.push('\n'),
                    't' => value.push('\t'),
                    'r' => value.push('\r'),
                    c => value.push(c),
                },
                (_, c) => value.push(c),
            }
        };
        out.insert(name.trim().to_owned(), value);
        rest = tail[end + 1..].trim_start();
        match rest.strip_prefix(',') {
            Some(r) => rest = r.trim_start(),
            None if rest.is_empty() => {}
            None => return Err(err()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_with_escapes_and_commas() {
        let l = parse_labels(r#"{service="demo-ssh", note="a\"b, c=d"}"#).unwrap();
        assert_eq!(l["service"], "demo-ssh");
        assert_eq!(l["note"], "a\"b, c=d");
        assert!(parse_labels("{}").unwrap().is_empty());
        assert!(parse_labels(r#"{a="x" b="y"}"#).is_err());
        assert!(parse_labels(r#"{a="x"#).is_err());
    }

    #[test]
    fn proto_and_json_decode_to_the_same_line() {
        let req = proto::PushRequest {
            streams: vec![proto::Stream {
                labels: r#"{service="demo-apache"}"#.into(),
                entries: vec![proto::Entry {
                    timestamp: Some(proto::Timestamp {
                        seconds: 1_796_000_000,
                        nanos: 5,
                    }),
                    line: "hello".into(),
                    structured_metadata: vec![proto::LabelPair {
                        name: "k".into(),
                        value: "v".into(),
                    }],
                }],
            }],
        };
        let body = snap::raw::Encoder::new()
            .compress_vec(&req.encode_to_vec())
            .unwrap();
        let json = br#"{"streams":[{"stream":{"service":"demo-apache"},"values":[["1796000000000000005","hello",{"k":"v"}]]}]}"#;
        let lines = decode_proto(&body).unwrap();
        assert_eq!(lines, decode_json(json).unwrap());
        assert_eq!(lines[0].ts, 1_796_000_000_000_000_005);
    }

    #[test]
    fn oversized_snappy_is_rejected() {
        // Varint header claiming 1 GiB, no data behind it.
        assert!(
            decode_proto(&[0x80, 0x80, 0x80, 0x80, 0x04])
                .unwrap_err()
                .contains("too large")
        );
    }
}
