# Demo script (5 minutes)

Anyone on the team should be able to run this. The outline is in issue #1, section 15; the
issue for this file is #32.

**Rules**

- Say only what was measured. If a number is not on the Benchmarks page, do not say it.
- Screenshots and the projector must never show a key or a real IP: keep `.env` closed, and
  only show demo sources (their addresses are made up or pseudonymized).
- Every step has a fallback for **no network** and for **no AI quota**. Today the demo runs in
  mock mode only (see "Settings"), so neither changes anything yet.

## Readiness

Check this table on the day; it changes as issues close. A step marked "not yet" is skipped
or replaced by its fallback. **Nothing has been rehearsed yet**: "built" means the code is
merged, not that the step was seen working end to end.

| Step | Needs | State on 2026-12-01 |
|---|---|---|
| 1 The pain | Grafana, demo sources | built, not rehearsed |
| 2 Live | Live page, Overview | built, not rehearsed |
| 3 Attack: spike and new templates | `make attack`, Grafana Security / SSH | built, not rehearsed |
| 3 Attack: incident card, pseudonymized attacker | D10 incidents (#11), D9 cleaning (#10) | not yet |
| 4 Unseen format | `make unseen`, learner (mock fixture) | built in mock, not rehearsed |
| 5 Ask | Ask page (mock answer) | built in mock, not rehearsed |
| 6 Proof: benchmarks | D11 numbers (#12), throughput view (PR #68) | not yet: the page says "Not measured yet" |
| Live LLM in the gateway | gateway wiring of `sutra_ai::build` (Dharun) | not yet: the gateway always runs the mock |
| Whole run on the demo laptop | D13 rehearsal (#14) | not yet |

## Settings for the demo

- `SUTRA_FIXTURE_ROUTES=0` in `.env`. With the default `1` the app replays static fixtures
  instead of the run you are showing (the attack and the unseen sources would not appear).
- `SUTRA_LLM_MODE=mock`. **Live mode is not available yet**: the gateway builds the mock AI
  whatever `.env` says (it logs "SUTRA_LLM_MODE=live is not available until S1"). In mock
  mode learning, naming and Ask answer from `fixtures/llm/`; everything else is real.

When live mode is wired, add it here with its checks: the LLM endpoint reachable from the
venue network (`curl -sS -o /dev/null -w '%{http_code}\n' https://openrouter.ai/api/v1/models`
prints 200; some campus firewalls intercept TLS, so keep a phone hotspot and never switch
certificate checks off), and quota left today (`GET /api/ai/usage`, at most 50 calls a day).
Until then there is nothing to fall back from: no network and no quota change nothing.

Changing `.env` needs a restart: `make down && make up` and the warm-up again.

## Before the audience comes in (10 minutes)

1. Reset, so the run starts from nothing:

   ```
   make down
   docker volume rm logsutra_postgres-data logsutra_loki-data logsutra_alloy-data logsutra_ssh-demo
   make up
   ```

2. **Warm up for at least 2 minutes.** Per #32, new templates are not reported before that
   (the anomaly detector of D10, #11, is not merged yet, so check the real delay in the first
   rehearsal and correct this line). An attack started too early shows nothing. Use the time to
   open the tabs below.
3. Open these tabs, in this order, on http://localhost:8080:
   1. Grafana Explore (`/grafana/explore`) with the Loki data source, query
      `{service=~"demo-apache|demo-ssh|demo-hadoop"}`
   2. LogSutra Live (`/live`)
   3. LogSutra Overview (`/`)
   4. Grafana *Security / SSH* (`/grafana/d/ssh`)
   5. LogSutra Incidents (`/incidents`)
   6. LogSutra Sources (`/sources`)
   7. LogSutra Ask (`/ask`)
   8. LogSutra Benchmarks (`/benchmarks`)
4. Keep a terminal open in the repo, font large enough for the back row.
5. Do not run `make attack` or `make unseen` yet.

## The script

### 1. The pain (30 s)

- **Show**: Grafana Explore, tab 1. Three raw streams (Apache, SSH, Hadoop), three formats,
  nothing in common.
- **Say**: "Three services, three formats. To ask anything across them you would write a
  parser per format."
- **No network / no quota**: no change (all local).

### 2. LogSutra Live (60 s)

- **Show**: tab 2. The same lines, raw next to structured, with the template and the named
  params as chips. Filter by service once. Then tab 3: templates mined, lines, lines/sec.
- **Say**: only the counts the Overview shows at that moment.
- **No network / no quota**: no change. In mock mode params of new templates may stay
  `param_1..n` when the mock fixture has no name for them; say "named by the AI" only for
  chips that show real names.

### 3. Attack (60 s)

- **Run**: `make attack` (a 30 s SSH password spray against the demo SSH server).
- **Show**: tab 4, *Security / SSH*: failed logins spike. Then tab 2 filtered on `demo-ssh`:
  new templates appear. Tab 5 (Incidents) only when the readiness table says ready.
- **Say**: "The attacker's address is pseudonymized" **only** once D9 (#10) is merged.
- **Fallback**: if no spike appears within 20 s, check `make logs` for `ssh-attacker`;
  restart the attack once. If incidents are not ready, stay on Grafana and Live.
- **No network / no quota**: the spike and templates are local. The AI summary on an
  incident card needs the LLM; in mock mode it is the canned summary, so do not read it out
  as if it were about this attack.

### 4. Unseen format (60 s)

- **Run**: `make unseen` (ground-station telemetry and ZooKeeper, formats no builtin knows).
- **Show**: tab 6, Sources. `demo-groundstation` goes "learning" → "learned"; open it: the
  regex, the fields, and `operator` flagged sensitive.
- **Say** (mock mode, today): "This spec is what the model produced from 20 masked sample
  lines in rehearsal; the gateway checked it against the real lines, and from now on every
  line is parsed in Rust with no LLM calls." Do not say "just now": in mock mode it comes from
  `fixtures/llm/learn_demo-groundstation.json`.
- **Fallback**: if the source ends as "generic", say so in one sentence ("this one did not
  learn; it still flows, unparsed") and go on to step 5. Do not restart during the demo.
- **No network / no quota**: no change in mock mode.

### 5. Ask (45 s)

- **Do**: tab 7, click the suggested question "Which IPs had the most failed SSH logins in the
  last 10 minutes?"
- **Show**: the LogQL, the result table, the answer. Point out that the query was checked by
  an allow-list before it ran.
- **Fallback**: if the answer says "No summary", show the table: the query and rows are the
  result.
- **No network / no quota**: mock mode answers this question from `fixtures/llm/ask.json`;
  when Loki has rows the mock shows them (with "N rows from Loki; the mock does not
  summarize." once PR #67 is merged). Do not present a canned sentence as live.

### 6. Proof (45 s)

- **Show**: tab 8, Benchmarks: whatever the page shows on the day. With D11 (#12) and PR #68
  merged that is GA/PA on LogHub and LogSutra vs drain3 throughput for every dataset,
  including any drain3 wins; today it is "Not measured yet".
- **Say**: only the numbers on the page. If it says "Not measured yet", say the grouping
  accuracy from the README instead and that throughput is still being measured.
- **Close**: "It runs inline and on-prem." Say that the LLM endpoint is designed to be
  swappable for a local model, **as a design goal, not tested**: no local-model or air-gapped
  run has been done, and live mode is not wired yet.
- **No network / no quota**: no change.

## After the demo

- `make down`. Remove the volumes (step 1 of the preparation) before the next run.
- Note in #32 how long each step took and what failed.

## Rehearsal log

The acceptance for #32 is two rehearsals under 5 minutes each. Add a row per rehearsal.

| Date | Who | Time | Problems |
|---|---|---|---|
| | | | |
