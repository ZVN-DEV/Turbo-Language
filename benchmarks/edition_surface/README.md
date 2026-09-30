# Edition 2027 surface benchmark collector

This directory is a reproducible evidence collector for the TypeScript-familiar
edition work. It is not a marketing benchmark and does not qualify any G2
performance claim by itself.

The collector compares:

- `integer_legacy.tb` built by the pinned pre-change baseline compiler
- `integer_2027.tb` built by the candidate compiler with `--edition 2027`
- `float_legacy.tb` built by the pinned pre-change baseline compiler
- `number_2027.tb` built by the candidate compiler with `--edition 2027`

It rejects allocation-profile/instrumented compiler builds, builds once, validates
each binary's output against an independent oracle, then alternates timed native
executions and stores raw samples, source/compiler hashes and hardware metadata
under `benchmarks/edition_surface/results/`.

Example:

```bash
python3 benchmarks/edition_surface/run.py \
  --baseline /path/to/pinned/baseline/turbolang \
  --baseline-ref BASELINE_COMMIT \
  --candidate /path/to/candidate/turbolang \
  --samples 11
```

Interpretation rules:

- Compare raw samples only on the same machine, same checkout and same collector
  revision.
- Integer/native and binary64-number workloads are intentionally separate.
- Every timed sample is rechecked against the oracle output hash.
- The result only records evidence; it must not be converted into broad
  “Turbo is X× faster” language.
- Record the baseline build's actual source revision with `--baseline-ref`;
  candidate source provenance is the collector checkout's Git revision and diff.
  Build and pin the candidate from that same checkout before collecting samples.

## Recorded edition delivery evidence

The final [2026-09-30 run](results/20260930T194751Z/metadata.json) compares
baseline `c1ef31f` with the reviewed compiler source at `5257038`, on one arm64
macOS host. Nine samples per label (36 total) passed independent output oracles.
These are elapsed native-process timings, not isolated kernel timings.

| Matched workload | Baseline median | 2027 median | Median paired ratio |
| --- | ---: | ---: | ---: |
| Native `u32` arithmetic | 38.845 ms | 38.904 ms | 1.0001 |
| Legacy `float` / 2027 `number` | 51.763 ms | 51.808 ms | 0.9990 |

These two workloads are near baseline in this bounded measurement. No confidence
interval, cross-host/platform qualification, startup/compile-time claim, or
comparison with Rust is implied. [Raw samples](results/20260930T194751Z/samples.jsonl)
and compiler/fixture hashes remain inspectable.

The [initial run](results/20260930T191402Z/metadata.json) is retained: it exposed
a roughly 60% Number regression caused by explicit returns disabling inlining.
Safe final-return/terminal-guard lowering recovered that workload; unsupported
early-return/defer shapes conservatively use ordinary calls. The
[intermediate run](results/20260930T193742Z/metadata.json) measured that recovery
before the final nested-return safety review fix; it is not the final source
qualification.
