# Bok Joy order worker

A real-workload Turbo 2027 dogfood project: normalize messy point-of-sale orders
using the same rules as Bok Joy's order ETL example. This is a standalone file
worker, not a replacement for Bok Joy's scheduler, database writer, or deployment
runtime. It makes no production calls and requires no package installation.

## Run

From the repository root, with Node and the source-built Turbo compiler:

```sh
cargo build --release --manifest-path turbo/Cargo.toml
node examples/bokjoy-orders/reference/generate.mjs 10000 42 > /tmp/orders-input.jsonl
turbo/target/release/turbolang build examples/bokjoy-orders/main.tb -o /tmp/bokjoy-orders
/tmp/bokjoy-orders /tmp/orders-input.jsonl > /tmp/orders-output.jsonl
```

`turbo.toml` selects edition 2027. To develop with the JIT:

```sh
turbo/target/release/turbolang run examples/bokjoy-orders/main.tb -- /tmp/orders-input.jsonl
```

Each input line contains a request, and each output line contains the converted
order or its business rejection reason:

```json
{"raw":{"id":1,"ordered_at":"1789392120","store":" Park  Slope ","sku":"sku 12","qty":"3","amount":"10,00","currency":"eur"}}
```

```json
{"ok":{"raw_id":1,"ordered_at":"2026-09-14T13:22:00.000Z","store":"park-slope","sku":"SKU-00012","qty":3,"unit_cents":1000,"currency":"EUR","total_usd_cents":3240}}
```

Object key ordering is not part of the contract. `{"rejected":"bad_quantity"}`
is a successful business outcome, not a process failure. Unknown currencies,
bad quantities, bad amounts, bad dates, missing stores and bad SKUs preserve
the original converter's precedence.

## Input boundary

- Regular UTF-8 text file; no embedded NUL or unpaired surrogate escapes.
- One JSON object per line, with `raw` an object and `id` a positive safe integer.
  `ordered_at`, `store`, `sku`, `qty`, `amount`, and `currency` are strings,
  null, or absent. This intentionally excludes the JavaScript converter's
  broader implicit coercions.
- Optional `rates` object maps own currency keys to finite numbers in `0..1000`.
  Defaults are USD `1`, EUR `1.08`, GBP `1.27`. This bound keeps every possible
  converted total within JavaScript's exact integer range. Rounding follows
  the original binary64 expression, not a new decimal accounting model.
- Maximum 65,536 bytes per line, 32 nested JSON containers, 64 MiB per batch.
  The batch limit is checked **after reading**; it is not a memory sandbox.
  Split larger files before running. Unknown properties are ignored for business
  conversion but still validated as JSON and checked for unsupported text.
- Duplicate keys use the final value. CRLF and an omitted final newline work.
  Empty files produce no rows; blank lines are errors. BOM inside field text
  follows JavaScript whitespace rules; a file-leading BOM is not JSON.

Usage, read, schema, framing and encoding errors diagnose on stderr and exit
nonzero. A bad later line can leave an output prefix: **discard the entire
output on nonzero exit**. Publish output only after successful completion.
The worker reads and splits the whole batch in memory; it is not streaming.

## Verify and measure

```sh
node --test examples/bokjoy-orders/reference/oracle.test.mjs
node examples/bokjoy-orders/verify.mjs
python3 examples/bokjoy-orders/measure.py --compiler turbo/target/release/turbolang --rows 10000 --runs 5 --output /tmp/orders-diagnostic.json
```

Verification compares complete rows, not only totals: frozen edge cases,
different seeds, malformed requests, JIT and standalone native execution.
Seed 42 at 100,000 rows must yield 94,938 orders, 5,062 rejects, 332,611 units
and 730,814,283 USD cents. The frozen, dependency-free JavaScript source and
its provenance are in [reference](reference/README.md).

Measurement includes file input, validation, conversion, serialization, stdout
and fresh-process startup. It records individual alternating Node/native runs,
per-process peak RSS where supported, source/artifact hashes, and output parity.
It is a single-host diagnostic, not a Rust comparison, kernel-only benchmark,
production bill forecast, or proof of compiler-source provenance.

## What this exercises

`orders.tb` implements calendar validation and epoch conversion without locale
or timezone dependence, SKU/price parsing, Unicode casing, explicit ECMAScript
whitespace and binary64 currency conversion. `transport.tb` checks the envelope
and preserves raw JSON token types before using `json_get` to decode strings.

The adapter deliberately exposes today's costs: string-returning JSON lookup
reparses documents, scalar splitting allocates temporary strings, and UTF-8
byte lengths differ from scalar substring indices. There is no claim that this
implementation beats JavaScript. The project's tests and measurements are the
qualification gate for future improvements. Execution findings are tracked in
Circular ENG-8222 rather than a second local task list.
