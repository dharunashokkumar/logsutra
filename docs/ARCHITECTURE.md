# Architecture

```
containers -> Alloy -> gateway (Rust) -> Loki -> Grafana
                         |-> Postgres
                         |-> REST + WebSocket -> Leptos app
Caddy :8080   /grafana/* -> grafana:3000, /loki/* -> 404, everything else -> gateway:8081
```

Crates: `sutra-types` (shared DTOs), `sutra-core` (mask, Drain, formats, cleaning, anomalies), `sutra-ai` (LLM client and the four AI features), `sutra-gateway` (ingest, pipeline, Loki, Postgres, API), `sutra-cli` (parse, eval, bench), `web` (Leptos CSR).

Phase 0: the gateway forwards every line to Loki raw with `format="unknown"`, and the API answers from fixtures. Parsing, cleaning and the AI features replace those placeholders issue by issue.

A push is queued whole or refused with 503, so a retrying shipper neither loses nor duplicates lines. The forwarder retries until Loki takes a batch; only a permanent 4xx is given up, and it is logged.
