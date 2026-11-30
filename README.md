# LogSutra

A Rust log pre-processing gateway that sits between log shippers and Loki. It is being built to turn raw Apache, SSH, Hadoop and never-seen-before logs into structured fields and templates, clean PII out of them, and explain what went wrong.

Status: scaffold. Logs flow end to end (Alloy, gateway, Loki, Grafana) unparsed, and the web app runs on fixture data.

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

Not measured yet.

## Data

`fixtures/loghub/` contains samples from [LogHub](https://github.com/logpai/loghub) (Zhu et al., ISSRE 2023), under the licence in that folder.

## Team

Dharun, Sai Sri Vathsa, Vijay.
