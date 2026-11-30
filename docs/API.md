# REST API

Mirrors `crates/sutra-types`, which is the source of truth. Base path `/api`, all JSON. Errors are `{"error": "..."}` with a non-2xx status. With `SUTRA_FIXTURE_ROUTES=1` the routes answer from the fixture in the table (`/health` is always real); with `0` from the registry and Loki. Incidents stay empty until D10, `/bench` is a placeholder until D11, and `/ask` uses whichever AI is configured, which is the mock for now.

| Method and path | Type | Fixture |
|---|---|---|
| `GET /health` | `Health` | (real) |
| `GET /stats/overview` | `StatsOverview` | `stats_overview.json` |
| `GET /sources` | `SourceStatus[]` | `sources.json` |
| `GET /formats` | `FormatInfo[]` | `formats.json` |
| `GET /formats/:id` | `FormatInfo` | `formats.json` |
| `GET /templates?format=&q=&sort=count\|recent&limit=` | `TemplateInfo[]` | `templates.json` |
| `GET /templates/:id` | `TemplateDetail` | `template_detail.json` |
| `GET /logs?service=&template_id=&from=&to=&limit=` | `Record[]` | `logs.json` |
| `GET /export?fmt=json\|csv&service=&from=&to=` | file download | `logs.json` |
| `GET /incidents` | `Incident[]` | `incidents.json` |
| `GET /incidents/:id` | `Incident` | `incidents.json` |
| `POST /ask` with `{question, range}` | `AskResponse` | `fixtures/llm/ask.json` |
| `GET /ai/usage` | `AiUsage` | `ai_usage.json` |
| `GET /bench` | `BenchReport` | `bench.json` |
| `WS /live?service=&sample=` | stream of `LiveEvent` | `live.json` |

`LiveEvent` is tagged: `{"type": "record" | "source_status" | "incident", "data": {...}}`. `sample=n` sends one record out of every `n`; status and incident events are always sent. A browser must connect from the same origin.

Ingest is outside `/api`: `POST /loki/api/v1/push` takes Loki's protobuf + snappy or JSON body. It answers 204, 400 for a malformed body, 503 when the queue is full so the shipper retries, and 413 for a push whose bytes would not fit into empty queues. A line over 1,000,000 bytes is cut and gets `orig_bytes` in its metadata. Caddy does not expose it publicly.

`GET /bench` is an addition to the contract table in issue #1: the Benchmarks page needs a route for `bench.json`.

## What is in Loki

Labels: `service`, `host`, `format`, `severity`. Structured metadata: `template_id`, `template_version` and up to 8 params, each as `p_<name>`. So a query groups by `p_src_ip`, not `src_ip`:

    topk(5, sum by (p_src_ip) (count_over_time({service="demo-ssh"} |= "Failed password" [10m])))

The time of a line is the shipper's. Lines beyond 256 sources get `service="overflow"`, with `orig_service` and `orig_host` as metadata.

`POST /ask` rows are `{"ts", "line", "labels"}` for log queries and `{"labels", "value"}` for metric queries.
