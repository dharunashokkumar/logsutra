# Architecture

```
containers -> Alloy -> gateway (Rust) -> Loki -> Grafana
                         |-> Postgres
                         |-> REST + WebSocket -> Leptos app
Caddy :8080   /grafana/* -> grafana:3000, /loki/* -> 404, everything else -> gateway:8081
```

Crates: `sutra-types` (shared DTOs), `sutra-core` (mask, Drain, formats, cleaning, anomalies), `sutra-ai` (LLM client and the four AI features), `sutra-gateway` (ingest, pipeline, Loki, Postgres, API), `sutra-cli` (parse, eval, bench), `web` (Leptos CSR).

## How a line travels

1. `ingest`: a push (protobuf + snappy or JSON) is queued whole or refused with 503, so a retrying shipper neither loses nor duplicates lines. Queues are bounded by lines and by bytes; a push with more lines than a queue holds is taken once that queue is empty, and only one too large for the byte budget gets 413.
2. `pipeline`: one task per source (`service` + `host`, at most 256; the rest share `overflow`). The first 20 lines, or 2 seconds, decide the format. A source may mix formats; each line gets its own `format` label.
3. Header regex, then masking, then Drain (one tree per format). Masked parts become `<*>` slots inside their token (`uid=<*>`). A line that fits no format takes the generic path with `format="unknown"`; nothing is dropped because it did not parse.
4. `registry`: templates, sources, formats and counters in memory. REST reads only this and Loki.
5. `loki`: batches, retried until Loki takes them. A batch that Loki rejects for good is split, so only the bad line is given up, and that is logged.

Bounds on hostile input: 10,000 templates per format (then the catch-all `T0000`), 256 tokens or 4 KiB per template, 256 KiB per parsed line.

## Persistence

`db.rs` writes the registry every 3 seconds and Drain snapshots every 30. The gateway starts and runs without Postgres. If the stored state cannot be read at startup, the first write replaces the stored templates, counters and snapshots, because their ids would no longer mean the same templates; formats are kept. A crash loses up to 30 seconds of new templates.

## AI

`ai_worker.rs` learns unknown formats (2 attempts, then `generic`) and names templates every 30 seconds, never in the path of a line. Samples and template text go through `clean::mask_for_llm` first. Learned formats are checked in Rust against the original lines and never replace another format. Ask runs only LogQL that passes an allow-list parser.

## Known limits

- Params and lines reach Loki and the template samples uncleaned until D9.
- A line over Loki's `max_line_size` (1 MB) is accepted and then given up.
- Without Postgres, the per-minute counters waiting to be saved are not bounded.
- The byte budget of the queues leaves out the labels of a push.
- `mask_for_llm` does not know fields such as `first_name`, and keeps values shaped like a timestamp.
- With the mock AI, `/ask` returns canned rows when its query finds nothing.
