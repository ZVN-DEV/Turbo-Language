# Native catalog label audit

On fjord, the Edition 2027 catalog audit processed 200,000 labels in a median of **107.896 ms**, down from **293.375 ms** with the baseline compiler. That is a **2.72× speedup** for this workload. The comparison covers fresh AOT process startup, reading the catalog, auditing every label, and capturing the TSV report on this shared Linux host. [Raw samples, commands, and hashes](fjord-20261129.json)

| Release compiler | Median of seven runs | Range |
| --- | ---: | ---: |
| `4704f257` baseline | 293.375 ms | 282.242–311.806 ms |
| `38c0a498` optimized | 107.896 ms | 103.926–116.102 ms |

The same Edition 2027 application audits a catalog of localized product labels against a 48-scalar limit. It splits each label into Unicode scalars and reports the status, scalar count, and first and last scalar. The deterministic input includes ASCII labels, mixed-language labels, combining marks, emoji, empty labels, and labels on both sides of the limit.

The Python oracle calculates the report by indexing and counting Unicode code points directly. The harness compares every output byte with the oracle in a warmup and after each timed run. Both compilers build the same application once. Paired runs alternate which compiler goes first and share one logical CPU.

## Reproduce

From this repository on Linux, use Python 3.9 or later, Rust, and `cc`. The commands build the exact revisions in the table. Set `cpu` to an available logical CPU. The recorded run used CPU 29.

```sh
baseline=$(mktemp -d)
candidate=$(mktemp -d)
cpu=29
git worktree add --detach "$baseline" 4704f257d58cab595a03c4a5881a8f9c4835dc14
git worktree add --detach "$candidate" 38c0a498c7f197d968a5fac055e16f0b7939d4f8
cargo build --release --locked --manifest-path "$baseline/turbo/Cargo.toml"
cargo build --release --locked --manifest-path "$candidate/turbo/Cargo.toml"
LC_ALL=C taskset -c "$cpu" python3 benchmarks/native_string_scans/measure.py \
  --baseline "$baseline" --candidate "$candidate" --rows 200000 --pairs 7 \
  --output /tmp/native-string-scans.json
```

The output path must be new. The JSON records the exact build and run commands, raw elapsed times, CPU affinity, and hashes for both compilers, the native executables, input, application, harness, and verified output. Run both sets of samples on the same host.

## Direct string iteration

Revision `939691c` added native Unicode scalar iteration. Both implementations
below used the same release compiler, the same 200,000 labels and the same
independent Python oracle. Each cell is the median of seven fresh processes
pinned to one logical CPU on Fjord. Each of the 28 outputs matched byte for byte.

| Task | Split into scalars | Direct loop | Difference in elapsed time |
| --- | ---: | ---: | ---: |
| Fit each label into a 16-byte UTF-8 field | 149.1 ms | 105.7 ms | 29.1% less |
| Count all scalars and report both endpoints | 105.6 ms | 124.9 ms | 18.3% more |

The preview loop breaks at the first scalar that would exceed the byte budget.
For the full audit, the split implementation reads the array length and indexes
the first and last elements. The direct implementation counts and updates the
last saved string on every iteration. Use the appropriate algorithm for the job.
[Preview samples](fjord-preview-20261129.json) · [Full-audit samples](fjord-iteration-20261129.json)

To repeat these two comparisons, check out the measured revision, build the
release compiler, and run the harness from that checkout. Select a CPU available
on your host.

```sh
cargo build --release --locked --manifest-path turbo/Cargo.toml
for workload in preview iteration; do
  LC_ALL=C taskset -c 29 python3 benchmarks/native_string_scans/measure.py \
    --case "$workload" --baseline . --candidate . --rows 200000 --pairs 7 \
    --output "/tmp/label-$workload.json"
done
```

## Candidate CPU sample

A separate GNU gprofng 2.47 run audited 4,000,000 labels with the measured candidate executable. Three of the six samples inside the audit's scalar split landed in allocation for non-ASCII strings. Retain and release also accounted for five of the 21 exclusive samples across the program. The sample count and a collector timer warning make this exploratory. [Function attribution and hashes](cpu-functions.txt)

```sh
work=$(mktemp -d)
python3 -c 'import sys; from pathlib import Path; from benchmarks.native_string_scans.measure import generate; generate(Path(sys.argv[1]), 4000000)' "$work/catalog.txt"
"$candidate/turbo/target/release/turbolang" --edition 2027 build benchmarks/native_string_scans/label_audit.tb -o "$work/audit"
LC_ALL=C taskset -c "$cpu" gprofng collect app -p hi -o "$work/audit.er" "$work/audit" "$work/catalog.txt" > "$work/profiled-with-banner.txt"
tail -n +2 "$work/profiled-with-banner.txt" > "$work/profiled.tsv"
LC_ALL=C gprofng display text -functions -calltree "$work/audit.er"
```
