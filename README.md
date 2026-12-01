# LogSutra

A Rust log pre-processing gateway that sits between log shippers and Loki. It is being built to turn raw Apache, SSH, Hadoop and never-seen-before logs into structured fields and templates, clean PII out of them, and explain what went wrong.

## Status

| Part | State |
|---|---|
| Template mining, header parsing (Apache access and error, OpenSSH, Hadoop), detection | works |
| Pipeline to Loki, Postgres persistence, REST and WebSocket | works |
| Format learning, template naming, Ask | wired, with the mock AI only: Ask answers are canned |
| Live LLM client | in `sutra-ai`, not wired into the gateway yet |
| Live demo sources | Apache only |
| PII cleaning (addresses, names, secrets, Indian identifiers) before anything is stored | works |
| Anomalies and incidents (the summary comes from the mock AI) | works |
| Benchmarks | not built yet |

The web app shows fixtures by default. Set `SUTRA_FIXTURE_ROUTES=0` in `.env` for real data.

## Quickstart

```
cp .env.example .env
make up          # builds and starts everything, then open http://localhost:8080
```

Grafana is at http://localhost:8080/grafana/. Without Docker: `make dev` for the gateway on :18081 and `cd web && trunk serve` for the app on :3001.

Needs Docker with Compose v2. For development also Rust stable (1.88 or newer), the `wasm32-unknown-unknown` target and [trunk](https://trunkrs.dev) 0.22.

## Commands

`make help` lists them. Before a PR: `make fmt lint test`, plus `make web` if you touched `web/` or `sutra-types`.

## Benchmarks

Grouping accuracy on the LogHub 2k samples with the default parameters, message part of each line only (`cargo test -p sutra-core --test loghub -- --nocapture`):

| Apache | OpenSSH | Hadoop | Zookeeper |
|---|---|---|---|
| 1.000 | 0.788 | 0.963 | 0.967 |

Parsing accuracy and throughput are not measured yet.

## Data

`fixtures/loghub/` contains samples from [LogHub](https://github.com/logpai/loghub) (Zhu et al., ISSRE 2023), under the licence in that folder.

## Team

Dharun, Sai Sri Vathsa, Vijay.
