# Bok Joy order worker on Linux

The standalone Turbo worker matched the frozen Bok Joy converter on all 100,000 seed-42 rows. For this batch, keep Node as the throughput baseline. Turbo starts faster and uses less peak memory, but takes 29.4 times as long to complete the file on this host.

| Median of five fresh processes | Turbo AOT | Node 26.12.0 |
| --- | ---: | ---: |
| 100,000 orders, end to end | 19.257 s | 0.656 s |
| Batch peak RSS | 31.7 MiB | 103.0 MiB |
| Empty file, end to end | 0.913 ms | 19.798 ms |

The input was 13,533,742 bytes. Both workers returned 94,938 accepted orders, 5,062 rejections, 332,611 units, and 730,814,283 cents. The verifier also exercised frozen edge outputs in JIT and AOT, other seeds, and 86 invalid or boundary inputs. [Verification output](verification.json)

Fjord ran Linux x86-64 on an AMD Ryzen AI Max+ 395. The compiler was built locally in release mode from the merged branch at `c0fe90f`. The measurements include startup, file I/O, validation, conversion, serialization and writing the result file. Each timed run was checked row by row afterward. The host was shared, caches were warm, and the order of execution alternated. Turbo ranged from 19.01 to 25.86 seconds, Node from 0.574 to 0.679 seconds. Production costs, database writes, and cross-host performance require separate evidence. [Individual samples, runtime versions and hashes](measurement.json)

## First optimization

Parse each order object once and reuse the decoded fields during validation and conversion. Today each call to `rawToken` splits the object into characters and scans its properties again. In a separate GNU gprofng 2.47 sampling run of the seed-42 batch, the two compiled copies of this helper appeared on 43% and 42% of sampled stacks respectively. These are inclusive stack samples. The profiled worker was built separately with the same compiler and its stdout matched the native preflight SHA-256. [CPU function profile](cpu-functions.txt)

## Reproduce on Linux

Use the repository root, Python 3, Node, and GNU time on PATH. Choose a fresh output path for each run.

```sh
cargo build --release --locked --workspace --manifest-path turbo/Cargo.toml
node --test examples/bokjoy-orders/reference/oracle.test.mjs
node examples/bokjoy-orders/verify.mjs
LC_ALL=C python3 examples/bokjoy-orders/measure.py --rows 100000 --seed 42 --runs 5 --warmups 1 --output /tmp/orders-100k.json
```

For the separate CPU sample, use an empty temporary directory and the same source checkout.

```sh
work=$(mktemp -d)
node examples/bokjoy-orders/reference/generate.mjs 100000 42 > "$work/input.jsonl"
turbo/target/release/turbolang --edition 2027 build examples/bokjoy-orders/main.tb -o "$work/orders"
gprofng collect app -p hi -o "$work/orders.er" "$work/orders" "$work/input.jsonl" > "$work/profile-stdout.txt"
gprofng display text -functions "$work/orders.er"
```
