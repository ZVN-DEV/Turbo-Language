# Progressive memory control

Ordinary Turbo arrays remain managed, copy-on-write values. You do not need to
learn ownership syntax to use them. Explicit memory APIs are a separate,
experimental source-checkout capability, not a published release guarantee.

## Compact byte buffers

`Buffer<u8>` owns a compact byte allocation. It uses ARC and copy-on-write, not
Rust-style exclusive ownership or a borrow checker. Assignment can share its
backing allocation; a subsequent write separates the values.

With edition 2027 (`--edition 2027` or the corresponding project setting):

```turbo
function main(): void {
  const bytes: Buffer<u8> = buffer(4);
  bytes[0] = 255 as u8;
  const snapshot = bytes;
  bytes.reserve(64);
  const length = bytes.push(7 as u8);
  bytes[0] = 9 as u8;
  assert(length == 5);
  assert(bytes[4] == 7 as u8);
  assert(snapshot.length == 4);
  assert(snapshot[0] == 255 as u8);
}
```

`buffer(length)` creates that many zero-initialized bytes. `length` counts live
bytes; `capacity` counts reserved byte slots. `reserve(minCapacity)` requests an
absolute minimum capacity without changing the length or existing bytes.
`push(value)` appends one byte and returns the new length. Indexing checks the
live length, not spare capacity. Reserving storage does not make it indexable.

The first native slice supports `u8` elements only. `Buffer<u8>` has one-byte
elements; `[u8]` / `u8[]` still use the existing eight-byte array slots. Buffer
metadata and ARC headers are additional storage. This is not a promise of
Rust-class whole-process memory usage or a zero-allocation update loop.

Mutating methods and indexed writes require a direct buffer binding in this
slice. Aliases preserve their previous values. Replacing the receiver binding
while evaluating an index or argument does not overwrite the replacement with
the captured old value. Prefer ordinary arrays for unqualified collection and
callback combinations; unsupported buffer flows are diagnosed rather than
treated as raw integer pointers.

These APIs are not Node.js `Buffer`, JavaScript `ArrayBuffer` or `Uint8Array`
compatibility. There is no implicit string/byte conversion, external-memory
wrapping, pointer exposure, legacy-2026 or WASM support in this slice.

Concrete named functions may accept and return buffers. Container storage,
erased generic arguments, closure captures/function-value signatures, async or
spawn transfer, and FFI are not qualified in this first slice. Buffer casts
(including identity casts) and synchronous `await` are rejected. Index and
mutator arguments cannot contain `return`, `break`, `continue` or `?` exits
while the receiver is pinned. Ordinary control flow outside those arguments
remains available.

Invalid lengths/capacities report [E0604](errors/E0604.md); invalid indices
report [E0602](errors/E0602.md). `type_of(bytes)` reports `"buffer"` and display
uses an opaque `[Buffer<u8>]` label, not its address or byte serialization.

## Deeper control is not implemented yet

The intended progression is compact buffers, lexical read views, exclusive
mutable views and transfer, regions, then transitive allocation/RC-effect
checking. Familiar `.view()`-style APIs are the chosen direction. No current
buffer is a borrowed view: keeping an ARC reference alive is not a proof of
zero-RC borrowing, and a snapshot is not an exclusive mutable view.

Views need explicit lifetime, resize, mutation and escape rules before they can
be used safely. Regions need outward-promotion and resource-cleanup rules.
No-allocation kernels must reject hidden allocation and RC effects through
callbacks, generics and FFI—not merely omit an allocator call in the immediate
function body. These remain acceptance gates, not delivered guarantees.

See [the roadmap](ROADMAP.md), [current performance evidence](PERFORMANCE.md),
and the [acceptance specification](../design/TURBO-ACCEPTANCE-SPEC.md).
