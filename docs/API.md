# REST API

Mirrors `crates/sutra-types`, which is the source of truth. Base path `/api`, all JSON. Errors are `{"error": "..."}` with a non-2xx status. While `SUTRA_FIXTURE_ROUTES=1`, unimplemented routes answer from `fixtures/api/`; with `0` they answer 501.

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

`LiveEvent` is tagged: `{"type": "record" | "source_status" | "incident", "data": {...}}`. `sample=n` sends one event out of every `n`.

Ingest is outside `/api`: `POST /loki/api/v1/push` takes Loki's protobuf + snappy or JSON body. It answers 204, 400 for a malformed body, and 503 when the queue is full so the shipper retries. Caddy does not expose it publicly.

`GET /bench` is an addition to the contract table in issue #1: the Benchmarks page needs a route for `bench.json`.
