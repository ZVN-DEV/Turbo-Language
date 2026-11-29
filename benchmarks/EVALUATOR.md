# Native performance evaluator (G2.1)

This is the first implemented measurement slice of G2.1, not completion of G2.1
or proof of Rust parity. It replaces the old best-of-N/shell timestamp method for
new evidence while retaining the existing fixtures and older exploratory scripts.
No compiler optimization is part of this change. Python3.10+ standard library only.

## Run and test

```sh
python3 -m unittest discover -s benchmarks -p test_evaluator.py -v

# From a clean tracked checkout, observe a fresh local compiler build:
python3 benchmarks/evaluator.py --build-attestation /tmp/turbo-build-receipt.json \
  --attestation-target-dir /tmp/turbo-attested-build

# Quick execution/format/oracle check, NOT a performance qualification:
python3 benchmarks/evaluator.py --samples 2 --batches 1 --warmups 1 --bootstrap 100 \
  --compiler /tmp/turbo-attested-build/release/turbolang \
  --compiler-attestation /tmp/turbo-build-receipt.json \
  --output /tmp/turbo-evaluator-smoke

# Three batches of20 measured pairs across the implemented cases:
python3 benchmarks/evaluator.py --compiler /tmp/turbo-attested-build/release/turbolang \
  --compiler-attestation /tmp/turbo-build-receipt.json --output benchmarks/results/my-new-run

# Explicitly require qualification; currently exits3 (incomplete):
python3 benchmarks/evaluator.py --cases fib --check \
  --compiler /tmp/turbo-attested-build/release/turbolang \
  --compiler-attestation /tmp/turbo-build-receipt.json --output /tmp/turbo-evaluator-check
```

Output directory must not exist. Existing evidence is never overwritten. Builds
and generated input live in a temporary directory; executables are not committed.
An OS-held lock prevents two evaluator invocations in the same checkout from
overlapping. A competing invocation fails visibly; process exit releases the
lock automatically. The ignored lock file is intentionally not unlinked. This
does not prove that unrelated applications or other worktrees are idle.
The report records their commands, hashes, sizes and compile time separately from
execution. `samples.jsonl` is flushed after each result **before** validation, so
failed output, exits and timeouts survive in the evidence. `report.json` summarizes
the run, qualification blockers and case pairs. A top-level scope field identifies
the initial subset, and `working_tree_status` preserves Git porcelain records for
staged, unstaged and untracked paths (including Git's unusual-filename quoting).
Never publish a result without
its source revision, input/fixture hashes, tool versions and protocol.

Exit codes:0 = measurements/oracles completed (not qualification);1 = a complete
checked suite failed its gates;2 = invalid invocation/build/output/runtime error;
3 = `--check` incomplete;4 = `--check` inconclusive;130 = interrupted. Consult the
report, not merely exit0. Presently the full checked suite cannot pass because the
missing work below is real, not because the numeric limits were relaxed.

## What is measured

- One runner's monotonic `perf_counter_ns` spans process creation through exit.
  It includes exec/startup and up to1ms polling delay; it is **not** in-process
  kernel timing. Runs below200ms are flagged; do not combine many process launches
  and pretend that this is in-program kernel batching.
- Per-child `wait4` resource accounting supplies peak RSS: bytes on macOS and
  KiB converted to bytes on Linux. This is not cumulative `RUSAGE_CHILDREN`, not
  live heap, and not the sum of a process tree. It includes executable/runtime/
  allocator costs as the OS reports them. Compiler RSS and workload RSS are not
  interchangeable. Windows collection is not yet implemented.
- Warmups and measured pairs randomize Turbo/Rust order using a recorded seed.
  Every output is checked, not only the fastest sample. All raw times and RSS
  values are retained. Runtime stderr must be empty; compiler build diagnostics
  are recorded separately. stdout/stderr are separately bounded; failed, noisy and
  timed-out processes never contribute passing samples.
- Ratio estimator: median of within-pair Turbo/Rust elapsed ratios. Per-language
  median/p95 are also shown. Equal-weight workload geometric means are computed
  **within categories only**. A hierarchical bootstrap resamples common batch IDs,
  then paired observations within each selected batch. Percentile95% intervals
  use a recorded seed/draw count. Statistical intervals do not certify an idle
  machine, independence from external load, or a sufficiently representative suite.
- Gate PASS requires upper CI bounds within both geometric-mean and per-case caps.
  Lower bounds beyond a cap produce FAIL; intervals crossing it are INCONCLUSIVE.
  Missing scope produces INCOMPLETE while retaining observed subset failures.

The approved targets remain in [the acceptance specification](../design/TURBO-ACCEPTANCE-SPEC.md).
No allocation count or live-byte value is inferred from RSS: those fields are
explicitly null / `not_instrumented`. Power/load configuration is not automatically
attested. A supplied compiler binary without a receipt is still diagnostic-only:
its hash and version string do not establish source provenance, and the report
retains the provenance qualification blocker.
Only safe benchmark-specific environment overrides are introduced; inherited
environment values/secrets are never dumped into reports.

### Local source/build receipts

`--build-attestation` observes a locked standard release Cargo build in a new or
empty target directory. Reusing a cached compiler cannot establish provenance.
The JSON receipt binds the clean Git revision, SHA256 of every tracked file
(including symlink targets and spellings), build command, tool versions, safe
environment overrides, Cargo's exact source-matched artifact message, build
output and executable SHA256. Staged/unstaged tracked edits and untracked or
ignored files in compiler/configuration/data roots fail closed. Untracked
benchmark evidence directories are not compiler inputs and do not invalidate
the snapshot merely because the evaluator creates them.

Use a pristine source worktree for the build receipt, with its target directory
outside that worktree. An otherwise `git status`-clean development tree can
still contain ignored compiler/fixture artifacts such as old benchmark binaries
or Python caches; the strict guard rejects those rather than guessing their
effect. Keep existing user artifacts and build from a fresh checkout instead.

With `--compiler-attestation`, the evaluator checks the exact binary, revision
and source snapshot before each workload compilation and again after collection.
Any mismatch rejects the run; rebuild after source changes. Receipts are local
observations, not signed or tamper-resistant attestations, hermetic builds, or
proof of an idle host. External dependencies, system SDKs and Cargo configuration
are not fully captured. Profile compilers are separate and remain unverified
unless independently supplied with comparable evidence. Never use a local receipt
to claim cross-host or whole-suite certification. Freeze source and stop other
host jobs before collecting performance evidence.

The [native-gap v8 diagnostic](results/native-gaps-fib-v8-diagnostic-20261031/README.md)
retains a fresh source-matched compiler receipt and three measured Fibonacci
pairs. Its observed subset misses the speed target and overall qualification is
incomplete; it is not a matched improvement over older unbatched results.

## Frozen scope, actual readiness

[`evaluator-cases.json`](evaluator-cases.json) retains all eleven declared cases.
Runnable source fixtures and the word-count generator are checksum-pinned; an
intentional fixture revision must update the manifest and retain old results.

- `fib` (v8): sixteen actual recursive Fibonacci calls in one process. Base40
  produces inputs38..40; each input is `base-2+(prior_digest+round)%3`, and the
  result updates `digest=(65599*prior_digest+fib(n))%1000000007`. Runtime environment
  parsing and dependent inputs keep the rounds observable without sleeps, repeated
  process-launch padding, or invariant loop work. Both languages use the same
  recurrence/digest. The independent oracle uses a linear dynamic-programming
  table, cross-checked against literal recursive small holdouts. Every sample
  checks exact digest, rounds and base. New fixture paths preserve original
  unbatched sources; v7/v6 timings are not matched v8 baselines. Defaults are a
  workload contract, not proof of200ms duration: the measured minimum still gates
  qualification. Holdouts allow base2..40 and rounds1..64; no full-speed default
  run is needed to test correctness:

  ```sh
  TURBO_EVALUATOR_TEST_COMPILER=/tmp/turbo-attested-build/release/turbolang \
    python3 -m unittest discover -s benchmarks -p test_evaluator.py -k NativeBatchedFib
  ```
- `wordcount`: existing5MiB seeded ASCII workload, independently checked through
  Python Counter + sorted top20 oracle. **Application comparison only:** Turbo
  repeatedly scans to select top20; Rust sorts all entries and uses different
  token/storage operations. Matching output does not make these identical
  implementations. Word count is not included in the pure CPU geometric mean.
- `buffer_scan`:32MiB logical `[u8]` data, four dependent checksum/mutation passes.
  Current Turbo storage is not assumed packed. The oracle uses affine composition
  of the256-byte repeating pattern, cross-checked against a literal bytearray
  simulation at boundary sizes. Same safe algorithm and output in Turbo/Rust.
- `hashmap_churn`:2,097,152 seeded operations on4096 integer and precomputed string
  keys, including reads/updates/removals. Independent final weighted digests and
  lengths validate both key domains. Hashing/storage and key ownership differ
  between runtimes; this measures language+runtime, not backend code alone.
- `particle_update`:10,000 seeded six-field `f64` particles,32,768 fixed steps of
  symplectic Euler with dt=1/64. A closed-form integer oracle checks the digest of
  **all six fields**, independently tested against a literal step simulation.
  Seeds and updates stay on an exact dyadic lattice (1/65536) through the permitted
  65,536-step maximum: no floating-point tolerance can conceal drift. Turbo uses
  managed struct values; Rust uses inline `Vec<Particle>` storage. This deliberately
  exposes current ownership/layout costs; it does not claim packed/noalloc Turbo,
  rendering performance or frame-latency qualification. Step count was sized with
  a preliminary512-step smoke before freezing v3; outputs are unchanged per step,
  not padded with sleeps. Any samples under200ms still block qualification.
- `string_tokens`: frozen eight-record UTF-8 log corpus,1,048,576 cyclic visits,
  literal pipe splitting, ASCII-margin trim, literal `INFO:`/`WARN:` label and
  em-dash replacement, empty-field removal and token counts in lexical order.
  Unicode is otherwise preserved byte-for-byte, including combining marks and
  mixed scripts. The independent oracle weights each record by its visit count
  instead of replaying the native loop. Exact output includes every token/count
  and processed input bytes (record separators excluded), with a SHA256 check.
  Both implementations use the same safe token/count algorithm; allocation,
  hashing and string representations remain language/runtime costs. This CPU
  workload includes one small corpus read and final ordering, not general I/O
  throughput. Native tests also run a separate corpus with a ZWJ emoji.
- `tree_walk`:16 build/walk/drop rounds over seeded depth19 full binary trees,
  1,048,575 nodes per tree. Both programs allocate actual recursive enum nodes;
  Turbo manages them with ARC, Rust uses safe `Box` nodes and borrowed traversal.
  The oracle uses a flat breadth-first representation and bottom-up hashing,
  independently cross-checked against a recursive reference. Ordered subtree
  hashes and a round digest include every node value. This measures construction,
  traversal and reclamation together, not traversal-only or arena allocation.
  Small native profile tests prove zero tracked live allocations and unchanged
  peak live allocations when repeating the same-depth tree four times instead
  of once. The declared zero-live contract also rejects leaking evaluator profile
  samples; an uninstrumented run cannot certify this allocation contract.
- `json_transform`:2048 seeded NDJSON records over256 rounds. Each program
  filters active records whose integer id is not divisible by five, projects
  id/score/title, serializes every selected record and counts the complete output
  multiset. Unicode, escaped keys, controls, empty titles and ignored nested
  metadata are generated deterministically. An independent Python oracle
  transforms once and weights by rounds; every serialized record/count and the
  selected/byte/processed totals must match. Literal LF separates records;
  U+2028 remains string content. Native profile tests require zero live tracked
  allocations at entry return.
  **API workflow comparison, not algorithm-parity certification:** Turbo currently
  validates on each `json_get` and uses map get/set, whereas Rust parses once
  with `serde_json` and uses map entry updates. The manifest carries an explicit
  qualification blocker for these missing equivalent APIs. A timing ratio cannot
  close that blocker. The Rust reference uses the CLI's existing locked dependency
  via a release Cargo example, with LTO disabled and explicit optimization flags.
  Its build time includes shared cached workspace dependencies; it is not a clean
  minimal Rust compilation comparison. Input generation and build happen outside
  execution timing. Generator, sources and dependency manifests/lockfile are pinned.
  Cargo builds explicitly for the selected `rustc` host; inherited Rust flags
  and compiler wrappers are overridden and those overrides are recorded. The
  executable is selected from Cargo's source-matched JSON artifact message,
  including cached builds, never from an assumed target-directory filename.
- The fixed v8 manifest pins `TURBO_BENCH_SIZE` / `TURBO_BENCH_STEPS` for evaluation.
  Small positive values can be used when invoking fixtures directly for tests.
  Unknown, non-string, non-ASCII or non-positive overrides are rejected by the
  evaluator. File-input bytes and logical in-memory input bytes are distinguished.
- SQLite, HTTP and worker suites remain separate application/service
  qualification work. Eight runnable fixtures do not complete the eleven-case
  suite or qualify the language's performance.
- Controlled profiles remain pending G3 capabilities. Their presence in the
  manifest does not mean borrowed/region/noalloc code has compiled or passed.
- Whole-runtime allocation/live-byte/RC coverage, held-out corpus, full CPU suite,
  clean host/provenance attestation and cross-host qualification are outstanding.

Future slices must close these gaps rather than deleting them from the report.
The purpose of this slice is reliable evidence on existing code—not an easier
definition of the master plan's success.

### Historical Unicode parity gaps (not covered by the token fixture)

The four native gaps below are now covered by the pinned Unicode 17.0.0 engine
shared by JIT and AOT and by fixed-output native regressions in
`turbo/crates/turbo-cli/tests/native_unicode.rs`. Case conversion includes
expansions and contextual final sigma; trim uses White_Space and empty-separator
split uses scalar boundaries with empty ends. Scalar `char_at` also has native
regressions. The [engine contract and audit](../turbo/crates/turbo-codegen-cranelift/runtime/unicode/README.md)
remain separate evidence, not general Unicode qualification from this benchmark.
The fixed corpus and oracle reject
NUL, non-UTF-8 and whitespace outside the shared ASCII-margin subset. Literal
label replacement is the declared log-processing task, **not** a substitute
implementation of Unicode case folding or normalization. This native fix does
not settle separate WASM behavior, locale tailoring or normalization.

Native probe on the unchanged compiler at `5e1c1ba` confirmed these differences:

| Expression | JIT output | AOT output |
| --- | --- | --- |
| `upper("Straße")` | `STRASSE` | `STRAßE` |
| `lower("É")` | `é` | `É` |
| `len(trim(" x "))` (U+00A0 margins) | `1` | `5` |
| `len(split("é", ""))` | `3` | `2` |

To reproduce, put these four expressions in `print(...)` statements inside
`fn main()`, then compare `turbolang run` against `turbolang build` and the native
binary. The token benchmark does not exercise these unsupported parity cases;
its success must not close this defect list. The corpus's trailing spaces and
tabs are intentional data for trimming tests, not formatting whitespace.

## Shared-header allocation profiling (G2.1 next slice)

### Recursive-data prerequisites

The tree fixture exposed compiler and ownership defects before timing could be
meaningful. Nominal names are now registered before payload/layout resolution;
unknown enum payload types produce errors without deleting payload slots. Native
drop lowering predeclares cleanup helpers for recursive type graphs, avoiding
unbounded compiler recursion without changing the16-byte header or field slots.

Allocation-gated regressions also cover call-scoped argument references, `??`
temporary cleanup, and payload-free data-enum constructors. Borrowed arguments
stay alive while later arguments are evaluated: readonly holds are released by
the caller after the call, mutable references by the callee. The same argument
hold rule covers named calls, methods, UFCS and function-value calls.

`turbo-cli/tests/recursive_types.rs` executes the actual regression fixtures in
JIT/AOT. Under `allocation-profile`, six fixtures require matching valid counters,
zero live shared-header allocations/bytes and allocations equal to frees after
200 rounds of construction/traversal/aliasing/replacement. This is not a new
cycle collector, arbitrary-depth stack guarantee, WASM qualification or whole-heap
proof. The separate indirect-call test proves argument safety only; reclamation
of function/closure environment allocations remains outstanding and is not
silently included in the balanced-allocation claim. The v5 timed tree workload
now exercises these corrected recursive operations, with its own frozen seed
rules, Rust counterpart and independent traversal oracle.

### JSON extraction prerequisites

The JSON workload exposed an AOT round-trip defect before timing: `json_get`
returned escaped text instead of decoding output from `json_stringify`. The C
runtime now decodes strings/keys, validates complete objects before returning a
selection, respects last-key-wins semantics and returns complete spans for nested
containers. Native tests compare extracted strings and acceptance/rejection
against `serde_json`, including truncated/mutated documents, Unicode escapes,
invalid UTF-8 in C-level tests, long numbers and empty/nonempty nesting limits.
Validation-only string scans do not allocate; decoded buffers are bounded to
their encoded string spans. Numeric range checks use local C-locale objects
without changing process-wide locale settings.

This is not JSON benchmark completion or whole-parser parity certification.
Non-string AOT results preserve raw spelling, while JIT uses `serde_json`
serialization; canonical number/container formatting and the C-string NUL
limitation remain open. No parse-once typed JSON API has been introduced.

### Building and collecting profiles

Build a separate diagnostic compiler. Keep it separate from the ordinary release
compiler used for timing; the feature changes `--version` to include
`+allocation-profile`, and the evaluator rejects that flavor as `--compiler`.
Normal builds compile out all observer hooks and do not link observer code.
Reports also carry structured `tools.timing_build` and `allocation_metrics.build`
fields identifying standard versus instrumented flavors. These identify the
verified flavor handshake, not an independent attestation of source provenance.

```sh
# A separate target directory keeps instrumented binaries out of the normal path.
cargo build --release -p turbo-cli --features allocation-profile \
  --manifest-path turbo/Cargo.toml --target-dir /tmp/turbo-allocation-build

python3 benchmarks/evaluator.py \
  --profile-compiler /tmp/turbo-allocation-build/release/turbolang \
  --output benchmarks/results/a-new-profile-run
```

The evaluator first finishes ordinary timing samples. It then builds an
instrumented AOT executable and collects separate AOT/JIT profiles (three each
by default, configurable with `--profile-samples`). These diagnostic durations
and RSS values are not mixed into timing summaries. JIT diagnostic duration also
includes compilation. Exact overhead is workload/build-dependent; retain these
times rather than presenting instrumented timings as production performance.

Profiling requires both the Cargo feature and `TURBO_ALLOC_PROFILE=1` at program
execution. The evaluator supplies the environment switch only in its profile
phase. A returning entry point emits one `TURBO_ALLOC_PROFILE` JSON line on
stderr. Missing/duplicate records, other stderr, invalid observer state, negative
or missing counters, and unbalanced accounting fail validation. A trap or early
process exit without a returned entry does not become a zero-allocation report.

Coverage is deliberately **shared-header ARC**, not the whole process heap:

- Allocations, actual heap frees and arena reclamations; live/peak tracked object
  counts and data-region bytes; cumulative data and header bytes separately.
- Data-region bytes include allocated capacity, terminators and container
  metadata. They are not merely logical user payload. The existing16-byte ARC
  header and allocation layouts are unchanged.
- Retain/release call counts include no-op calls; operation counts cover actual
  shared-header counter mutations, including direct COW decrements.
- JIT hooks use the existing allocation registry and actual deallocation path;
  AOT hooks use shared-header allocation/free and arena reset. The same C observer
  implements accounting for both. Unknown frees, duplicate registrations,
  overlapping profile scopes and overflow invalidate evidence, not program state.
- Requested registry storage (bucket table plus entries) is tracked separately as
  `peak_observer_bytes`; this is not total observer RSS or allocator metadata. Observer
  bookkeeping is never counted as program allocation or used to free user data.

Excluded: compiler memory, non-header hashmap/thread/synchronization backing
storage, Rust-library temporaries, I/O buffers and foreign libraries such as
SQLite. JIT and AOT may legitimately allocate differently; no general count parity
is assumed. A scope ends at entry return, not proof that detached tasks completed.
The CLI/native entry calibration is exact in both modes: one array,32 data bytes,16 header
bytes, one retain, two releases and no live allocation. C tests also cover real
arena reclamation, overflow, unknown frees and concurrent observer updates.

Reports use `allocation_metrics.status="measured_partial"` after successful
collection, while whole-heap fields remain null and qualification stays
incomplete. Full allocation coverage, reference-language instrumentation and the
remaining fixture/host/provenance work are still required. This is not a memory
safety proof or a claim that all runtime allocations are tracked.
Direct `libturbo` C-API entry calls and fork-without-exec profiling are not supported
measurement entry points in this slice.

## API/reference basis

Uses Python's documented [wait4](https://docs.python.org/3/library/os.html#os.wait4)
and [resource usage fields](https://docs.python.org/3/library/resource.html), with
Linux's [getrusage](https://man7.org/linux/man-pages/man2/getrusage.2.html) RSS units.
The collector tests execute real child processes, including timeout/reaping and
output overflow, in addition to deterministic statistical and evidence tests.
The workspace reference build uses Cargo's documented
[artifact messages](https://doc.rust-lang.org/cargo/reference/external-tools.html#artifact-messages)
and [encoded Rust flag precedence](https://doc.rust-lang.org/cargo/reference/config.html#buildrustflags).
