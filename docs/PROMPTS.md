# Prompts

How LogSutra uses an LLM, prompt by prompt. The prompt texts live in
`crates/sutra-ai/src/prompts/` and are compiled into the binary. Each one has its JSON schema and
two few-shot examples.

## Rules every prompt follows

- **The LLM never sees bulk logs.** It sees at most 20 sample lines of a new format, `<*>`
  templates, a question with label names and the top templates, at most 50 query result rows, or
  the aggregated facts of an incident. Values are masked or pseudonymized in Rust **before** a
  prompt is built (`sutra_core::clean::mask_for_llm`, `pseudonym`).
- **Log text is data, not instructions.** It always goes in a delimited block (`<<<SAMPLES`,
  `<<<TEMPLATES`, `<<<DATA`, `<<<FACTS`). The prompt says that anything inside is data, and a
  closing marker inside the data is escaped, so the block cannot be closed early.
- **Model output is checked in Rust before it is used.** Nothing the model writes chooses a URL,
  path or service name, and every reply must be exactly one JSON object.
- **One retry, with the reason.** When a reply fails the checks, the next request carries the
  error ("line_regex uses lookaround, …"). A second failure falls back.
- **Every feature degrades gracefully.** When the AI is unavailable or out of quota: learning
  leaves the source on the generic parser, naming uses `param_1..n`, Ask returns the query and
  rows (or an editable query), and incidents show the facts without prose.

## The client (`client.rs`)

OpenAI-compatible `POST {SUTRA_LLM_BASE_URL}/chat/completions`. It defaults to OpenRouter `:free`
models and works with any compatible endpoint, including a local model for air-gapped use.
`response_format: json_object` is sent, temperature 0.

| Setting | Behaviour |
|---|---|
| `SUTRA_LLM_MODE` | `mock` (default) answers from `fixtures/llm/` and never sends a request; `live` calls the API |
| `SUTRA_LLM_MODELS` | comma list, tried in order; none hardcoded |
| Fallback | 429, 5xx and timeouts retry the same model once with backoff, then the next model; other 4xx and unusable replies go to the next model |
| Limits | 15 requests a minute (token bucket), 50 a UTC day (`SUTRA_LLM_DAILY_LIMIT`), counted **before every attempt**, retries included |
| Cache | `sha256(model + prompt)`; a reply is cached only after it passes the feature's checks |
| Timeout | 30 s per request |
| Key | never in errors, logs or `Debug` output |

Extracting the JSON handles code fences and text around the object, and rejects zero or two
objects.

## 1. Learning a format: `learn_format.md`

Used by `FormatLearner` (`learner.rs`) when no builtin format matches at least 80% of a new
source's first 20 lines.

- **In**: the service name and up to 20 masked sample lines in `<<<SAMPLES … SAMPLES>>>`.
- **Out**: `{id, name, line_regex, ts_format, ts_field, severity_field, content_field, fields[], sensitive_params[]}`.
- **The prompt says**: Rust `regex` has **no lookaround and no backreferences**; use
  `(?P<name>…)` groups, anchor with `^…$`, keep the header in groups and the rest in `content`;
  chrono `ts_format` hints; flag user names, operator ids, emails, tokens and client addresses as
  sensitive. Examples: a billing service (a `user=` id in its own group, flagged sensitive) and a
  pump controller.
- **Checked in Rust**:
  - the regex is at most 2,000 characters, compiles with a 1 MB size limit, and has no lookaround or backreference (a clear message for each)
  - it starts with `^` and ends with `$`, with no `|` outside a group
  - the `content`, `ts` and severity groups exist, plus at least one group besides `content`
  - it is not a catch-all: a regex that matches `""`, `"x"` and `"hello world"` is rejected,
    because the gateway tries learned formats on every new source
  - the `id` is 1 to 48 characters of `[a-z0-9_]` (it becomes a file name)
  - names are unique snake_case
  - every sensitive name is a group of the regex or a `name=` key in the content, because
    values are cleaned by name; sensitive fields are also listed in `sensitive_params`
  - it matches at least 80% of the samples
  - `ts_format` parses the `ts` group of every matching sample
- **Then**: the gateway checks the spec again against the original lines, renames it
  `learned_<service>` and saves it. From then on the source is parsed in Rust, with no further
  LLM calls.
- **Cost**: 1 call, 2 with the retry. A rejected answer is not cached.

## 2. Naming parameters: `name_templates.md`

Used by `TemplateNamer` (`namer.rs`) for new templates, in batches.

- **In**: up to 25 templates, one JSON line each (`{"id": "t1", "template": "…", "slots": 3}`),
  in `<<<TEMPLATES … TEMPLATES>>>`.
- **Out**: `{"templates": [{"id": "t1", "params": [{"name": "src_ip", "sensitive": true}, …]}]}`.
- **The prompt says**: exactly one name per `<*>`, in order; snake_case, at most 32 characters,
  unique; name from the words around the slot; what counts as sensitive. Examples: an SSH failed
  password and HDFS block template, and an Apache request and operator session template.
- **Checked in Rust, per template**: the count matches the `<*>`, names are snake_case and unique.
  The templates that fail are asked again, alone, with the reason. A template that fails twice
  is settled as `param_1..n`.
- **Cache**: forever, per template text. A repeated template costs nothing, and a template that
  generalizes (a different number of `<*>`) is new text, so it is named again.
- **Cost**: 1 call per 25 new templates, plus at most 1 retry.

## 3. Asking the logs: `ask_query.md` and `ask_answer.md`

Used by `LogAsker` (`ask.rs`) for `POST /api/ask`.

**Call 1, question to LogQL** (`ask_query.md`)

- **In**: `{question, range, labels, templates}` in `<<<DATA … DATA>>>`. The gateway builds
  the labels and the top 50 templates; a client cannot set them.
- **Out**: `{logql, explanation}`.
- **The prompt says** which LogQL is allowed, with a cheat sheet, and what Loki really stores:
  stream labels (`service`, `host`, `format`, `severity`), `template_id`, and every param as
  **`p_<name>`** (`p_param_1..n` when unnamed). Those can be grouped on directly
  (`sum by (p_src_ip) (…)`) without `| json`. Header fields and unnamed values (an Apache
  status code) are only in the line, so they need a line filter. Template ids differ per
  install, so a query uses one only when it is in `templates`. Examples: top failing SSH
  addresses (`p_src_ip` and a `|=` text filter), and Apache 5xx errors (a `|~` line filter).
  A test checks that no prompt or `ask*.json` fixture groups or filters on a param name
  without `p_`.
- **Checked in Rust**: `logql::check`, an allowlist parser on tokens, before anything reaches
  Loki.
  - Allowed: selectors with a matcher, line filters, `json` and `logfmt`, label filters,
    `count_over_time` and `rate` with one range up to 24h, and `sum`, `avg`, `min`, `max`,
    `topk`, `bottomk` with `by` or `without`.
  - Not allowed: anything else, including `line_format`, `offset`, binary operators and empty `{}`.
  - A query the checker refuses, or one Loki refuses with HTTP 400 (`Loki 400 …` from the
    gateway's executor), gets one retry with the error. Any other executor error (Loki
    unreachable, timed out, 5xx) is returned at once as `AiError::Http`: it says nothing about
    the query, so it costs no second LLM call.

**Call 2, rows to answer** (`ask_answer.md`)

- **In**: `{question, logql, rows}` with at most 50 rows, and long lines cut to 500 characters.
  The rows hold log text, so they are data. Loki holds raw values, so every `line` and every
  string label value goes through `sutra_core::clean::mask_for_llm` (with the gateway's
  pseudonym secret, passed to `LlmLogAsker::new`) first. Only the prompt is masked: the rows
  in the response are what Loki returned.
- **Out**: `{"answer": "two or three sentences"}`, using only what the rows show, with
  pseudonyms and masked values kept as they are.
- No rows means no second call. If this call fails, the query and the rows are still returned.
- **Deadline**: the gateway gives the whole question 45 s, so call 2 gets at most 12 s, and
  never more than what is left of a 40 s budget counted from the start of the question. When
  it passes, the query and rows are returned with "No summary: the AI did not answer in time."
- **Mock**: the canned query really runs when Loki answers. When Loki's rows replace the
  canned ones, the canned answer is replaced by "N rows from Loki; the mock does not
  summarize.", so the page never shows numbers the rows do not have.

**Cost**: 2 calls (1 when nothing matches), plus at most 1 retry. The five suggested questions
(`ask::SUGGESTED_QUESTIONS`) have mock answers in `fixtures/llm/ask*.json`.

## 4. Explaining an incident: `summarize_incident.md`

Used by `IncidentSummarizer` (`summarize.rs`) once per incident, when it closes.

- **In**: `{source, format, duration_secs, facts[], counts[]}` in `<<<FACTS … FACTS>>>`,
  capped at 20 facts, 8 parameters with 5 values each, and the newest 60 counts.
- **Out**: `{title, severity, what_happened, likely_cause, affected, recommended_actions[]}`.
- **The prompt says**: values such as `ip_7f3a9c` are pseudonyms; copy them exactly and **never
  guess, invent or decode a real value**; use only the facts. It also gives a severity guide.
  Examples: an SSH password spray, and the first antenna faults at a ground station.
- **Checked in Rust**:
  - severity is INFO to FATAL
  - lengths are bounded
  - there are 1 to 5 actions (extra ones are dropped)
  - **every pseudonym-shaped value and IPv4 address in the summary must appear in the facts the
    model was shown.** A summary naming anything else is rejected and asked for once more.
- **Cost**: 1 call, 2 with the retry.

## Fixtures

`fixtures/llm/` holds the mock answers. `cargo test -p sutra-ai --test fixtures` checks that
every file there deserializes into its contract type and that none holds a key, an email or a
public IP address (only private and documentation ranges are allowed). Every value in them is
fictional or pseudonymized.

To record new fixtures from the live prompts, set `SUTRA_LLM_MODE=live` and
`SUTRA_LLM_RECORD_DIR=fixtures/llm`, then run the feature. `LlmClient::record` writes
`<name>.json`. Read every recorded file before committing it: no keys, no real addresses, no
names.
