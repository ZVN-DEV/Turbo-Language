# Native catalog label audit

The same Edition 2027 application audits a catalog of localized product labels against a 48-scalar limit. It splits each label into Unicode scalars and reports the status, scalar count, and first and last scalar. The deterministic input includes ASCII labels, mixed-language labels, combining marks, emoji, empty labels, and labels on both sides of the limit.

The Python oracle calculates the report by indexing and counting Unicode code points directly. The harness compares every output byte with the oracle in a warmup and after each timed run. Both compilers build the same application once. Paired runs alternate which compiler goes first and time fresh AOT processes from startup through file input, audit, and TSV output.

## Reproduce

From the candidate checkout on Linux, use Python 3.9 or later, Rust, and `cc`.

```sh
baseline=$(mktemp -d)
git worktree add --detach "$baseline" 4704f257d58cab595a03c4a5881a8f9c4835dc14
cargo build --release --locked --manifest-path "$baseline/turbo/Cargo.toml"
cargo build --release --locked --manifest-path turbo/Cargo.toml
LC_ALL=C python3 benchmarks/native_string_scans/measure.py \
  --baseline "$baseline" --candidate . --rows 200000 --pairs 7 \
  --output /tmp/native-string-scans.json
```

The output path must be new. The JSON records the exact build and run commands, raw elapsed times, CPU affinity, and hashes for both compilers, the native executables, input, application, harness, and verified output. Run both sets of samples on the same host.
