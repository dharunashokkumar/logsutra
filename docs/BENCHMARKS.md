# Benchmarks

What the Benchmarks page shows, how the numbers are made, and on what machine. The page reads
`GET /api/bench` (`BenchReport`, fixture `fixtures/api/bench.json`). D11 (#12) will make
`make eval bench` rewrite it.

## Status

**Not measured yet.** `sutra eval` and `sutra bench` still stop with "not implemented yet
(D11)", so `make eval bench` cannot produce a report today. `fixtures/api/bench.json` has
`placeholder: true`, and the page shows no numbers until a real run sets it to `false`. Its
zeros are not results. The method below is what D11 is to implement.

## Method

- **Data**: the LogHub 2,000-line samples in `fixtures/loghub/` (Apache, OpenSSH, Hadoop,
  Zookeeper) and their `*_structured.csv` ground truth.
- **GA (grouping accuracy)**: the share of lines whose whole group is correct, meaning the set
  of lines that got the same template as this line equals the ground-truth group. This is the
  LogHub definition.
- **PA (parsing accuracy)**: the share of lines whose template text equals the ground truth.
- **Normalization**: the ground truth and our templates differ in whitespace and in adjacent
  `<*>` (`<*><*>` vs `<*>`), so both sides are normalized the same way before comparing.
- **Throughput**: lines per second through template mining, one thread for both engines, the
  same file on the same machine, median of 5 runs. Python drain3 runs with `depth=4`,
  `sim_th=0.4` and `max_children=100`, the parameters LogSutra's own Drain uses.
- Every dataset is reported, including those where drain3 is faster.

## How the page shows it

- `placeholder: true` → "Not measured yet", no tables or bars.
- Accuracy: a table of dataset, lines, GA and PA (3 decimals).
- Throughput: one bar per engine and dataset. **Every bar uses one scale that starts at zero**
  (the largest value of the run is 100%), so a short bar is never stretched to look close.
  Each dataset gets a badge saying which engine was faster and by how much, in amber when
  drain3 wins. Within 5% of each other it says "about as fast", not a win.
- The method above, and the architecture diagram.

## Machine and versions

Fill in with each run that is published, and say when the numbers on the page change.

| | |
|---|---|
| Date of the run | not measured yet |
| Machine / CPU | not measured yet |
| Cores used | 1 (single thread, both engines) |
| OS | not measured yet |
| Rust / LogSutra commit | not measured yet |
| Python / drain3 version | not measured yet |
| Command | `make eval bench` |
