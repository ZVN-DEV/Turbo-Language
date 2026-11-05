# Frozen Bok Joy oracle

`parse.mjs` is a byte-identical, dependency-free snapshot, not a reimplementation. `provenance.json` records its upstream revision and hashes, the extracted seeded generator, and the source of the default rates. All fixtures are synthetic; no customer records or database access are needed.

Run from the repository root with Node:

```sh
node --test examples/bokjoy-orders/reference/oracle.test.mjs
node examples/bokjoy-orders/reference/oracle.mjs examples/bokjoy-orders/fixtures/edges.jsonl
node examples/bokjoy-orders/reference/generate.mjs 100000 42
```

The generator emits request envelopes to stdout. The oracle reads a UTF-8 NDJSON file, or stdin when the filename is omitted or `-`, and emits exactly one `convertRow` result per valid request. LF and CRLF are accepted; the final newline is optional. An empty file contains no requests; a blank line is malformed JSON, not a request to skip. A file-leading BOM is not accepted as JSON framing (BOM inside a field retains JavaScript trim semantics).

## Supported transport

Each line is an object with `raw` and optional `rates`:

```json
{"raw":{"id":1,"ordered_at":"2026-09-14T13:22:00Z","store":"Red Hook","sku":"12","qty":"3","amount":"$10.00","currency":"USD"},"rates":{"USD":1,"EUR":1.08,"GBP":1.27}}
```

The file is limited to 64 MiB, each line to 65,536 UTF-8 bytes (including a CR before LF), and nesting to 32 object/array containers including the envelope. Split larger imports into batches.

- `raw` must be an object; `id` must be an integer in `1..9007199254740991`.
- `ordered_at`, `store`, `sku`, `qty`, `amount`, and `currency` must be strings, `null`, or absent. Null/absent text is passed to the source converter, which treats it as an empty string and emits its normal business rejection.
- Omitted `rates` means `{USD:1, EUR:1.08, GBP:1.27}`. Explicit `null` is invalid. Supplied rates replace the defaults completely; empty dictionaries and zero rates are accepted. Keys are matched exactly after the source uppercases the currency, not normalized themselves; only own properties count.
- Every rate must be a finite JSON number in `0..1000` inclusive. This intentionally bounded transport subset keeps the largest permitted row total below JavaScript's safe-integer limit. The frozen converter itself has no such rate bound. No decimal/fixed-point reinterpretation: the source evaluates `Math.round(qty * unitCents * rate)` with IEEE-754 arithmetic, left-to-right.
- All decoded strings and keys, including nested unused data, must be NUL-free Unicode scalar text. Invalid UTF-8 and unpaired JSON surrogate escapes are operational errors, not silently replaced characters. All numeric tokens must have finite IEEE-754 values; underflow to zero is accepted. Extra object fields are ignored after these boundary checks. Duplicate JSON object keys follow JSON.parse's last-key-wins behavior for business conversion, but invalid lexical strings, nonfinite numbers, and excessive container depth are rejected even in overwritten values.

Malformed JSON, wrong transport types, invalid strings, file errors, and unsupported rates produce a stderr diagnostic and a nonzero exit status. Processing stops on the first invalid request; prior stdout rows may already exist and must not be mistaken for a complete run. A business rejection such as `{"rejected":"bad_date"}` is ordinary successful output with exit status zero.

## Frozen fixtures

`../fixtures/edges.jsonl` contains 152 valid transport requests with an ignored `case` label; `edges.expected.jsonl` holds their corresponding exact JSON results in the same order. They cover the original parsing tests, calendar edges, all rejection-precedence levels, missing/null text, JavaScript BOM/NEL whitespace differences, Unicode case expansion/context, numeric grammar boundaries, arbitrary currencies/rates, zero values, and half-cent rounding neighbors.

`../fixtures/invalid-transport.jsonl` contains 76 objects shaped as `{case,input}`. Feed each `input` string to the oracle separately to assert an operational failure; the fixture file itself is a test manifest, not a stream of order requests. Tests additionally feed malformed UTF-8 bytes directly.

The extracted generator reproduces upstream seed 42 at 100,000 rows: 94,938 accepted orders, 5,062 rejects, 332,611 units, and 730,814,283 total USD cents. These are correctness totals, not performance claims. JavaScript Unicode casing is supplied by the executing Node version; the committed edge outputs freeze the tested examples, not every Unicode-version mapping.
