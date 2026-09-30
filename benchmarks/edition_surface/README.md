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
  --baseline-ref <baseline-commit> \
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
