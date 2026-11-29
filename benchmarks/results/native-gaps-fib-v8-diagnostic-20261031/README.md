# Native-gap checkpoint: v8 Fibonacci diagnostic

This is a one-host diagnostic from the 2026-10-31/11-01 delivery session, not
performance qualification or a matched before/after improvement claim.

Compiler source: `4a8349937ac81a33a662c90578a37734a7081454`. A fresh locked release
build in a pristine worktree produced SHA256
`d526021f3e78207c11673db81e1d7f4f9d8815e7df543bbfdde6c1bd7e4d2455`.
The complete local build receipt, tracked-file fingerprints, Cargo artifact,
commands, tool versions and raw build output are embedded in [report.json](report.json).
The receipt is unsigned and nonhermetic; it does not attest host isolation.

## Observed result

The v8 fixture performs sixteen dependent recursive calls with inputs38..40 in
each process. An independent iterative oracle checks its digest, rounds and
base. Both Turbo and Rust samples exceeded200ms. One warmup pair and three
measured pairs ran after our builds/tests stopped; host power and other system
load were not independently controlled.

The recorded median **paired** Turbo/Rust elapsed ratio is **1.3573**. This is not
the ratio of the separately reported medians and is not a general language-speed
claim. The observed subset misses the1.15× geometric-mean target. Three pairs
and one batch are below the acceptance protocol; the retained bootstrap interval
does not qualify the run. Overall qualification is **incomplete**: other frozen
cases, controlled profiles, allocation coverage, required sample counts and
native cross-host evidence remain open. [Raw events](samples.jsonl) are retained.

The changed v8 workload and method cannot establish an improvement over the
older unbatched Fibonacci reports. No Rust-parity or regression-recovery claim
is inferred from this diagnostic.

## Installed toolchain

[native-qualification.json](native-qualification.json) records the same compiler
binary plus the source-matched LSP staged into Unicode/spaced paths. All44
required Mac checks pass, including repeated indexed append, COW aliases,
Unicode, formatter refusal/nonmutation, deliberate errors, SQLite reopening,
both LSP entry points and the bounded WASI numeric oracle. The actual-Windows
stub check is explicitly not run. Linux, Windows, browser and whole-language
WASM ownership/Unicode support are not certified by this report.

## Reproduce the diagnostic

Use fresh, unused source/build/output paths. Existing ignored benchmark binaries
or Python caches in a development tree correctly cause the strict source check
to refuse; use a pristine checkout rather than deleting someone else's files.

```sh
git worktree add --detach /tmp/turbo-measure-4a 4a83499
cd /tmp/turbo-measure-4a
PYTHONDONTWRITEBYTECODE=1 python3 benchmarks/evaluator.py \
  --build-attestation /tmp/turbo-measure-4a-receipt.json \
  --attestation-target-dir /tmp/turbo-measure-4a-build
PYTHONDONTWRITEBYTECODE=1 python3 benchmarks/evaluator.py \
  --cases fib --samples 3 --batches 1 --warmups 1 --bootstrap 500 \
  --compiler /tmp/turbo-measure-4a-build/release/turbolang \
  --compiler-attestation /tmp/turbo-measure-4a-receipt.json \
  --output /tmp/turbo-measure-4a-results
```

Run measurement from the same source worktree that created its receipt. This
diagnostic intentionally does not pass the evaluator's full `--check` gate.
