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

## Lexical read-only views

Native edition 2027 supports local `View<u8>` windows over an existing buffer:

```turbo
function main(): void {
    const bytes = buffer(4);
    bytes[1] = 7 as u8;
    bytes[2] = 9 as u8;
    {
        const all: View<u8> = bytes.view();
        const middle = all.view(1, 3);
        const alias = middle;
        let total: u64 = 0;
        let i = 0;
        while (i < alias.length) {
            total += alias[i] as u64;
            i += 1;
        }
        assert(total == 16 as u64);
        // bytes.reserve(64); // E0532: owner is still borrowed
    }
    bytes.reserve(64); // the borrowing scope has ended
}
```

`.view()` covers the receiver's live window. `.view(start, end)` selects a
checked half-open range; a subview's bounds are relative to its parent view.
Empty windows are valid, including `[length, length)`. There is no clamping or
one-argument overload. Bounds and indices must be finite, nonnegative whole
numbers within the live window; invalid input reports E0602. Spare buffer
capacity is never accessible through a view.

A view is an immutable local stack descriptor, not an ARC object. Construction,
local aliases, subviews and indexed scan loops add no heap allocation or
retain/release work. The owner still has its ordinary ARC lifetime and final
release. This is a property of the view operations, not a transitive noalloc
guarantee for arbitrary code called while scanning.

Introduce views with `const` from a direct named buffer/view receiver, or from
another named view. Read with `.length` and indexed `u8` access. Use indexed
loops, not `for...of`: views are not ordinary slot arrays. A temporary receiver,
chained temporary view, view reassignment, writable view or `.capacity` is not
supported.

The root buffer binding stays frozen until every borrowing lexical scope ends,
not merely until the last read. Writing, pushing, reserving (even a no-op),
rebinding or passing/transferring the whole owner reports E0532. Owner reads and
additional views are allowed. A pre-existing owning alias may mutate through
normal COW isolation without changing the viewed bytes. Shadowing a view name
does not end its older loan; a same-spelling new buffer binding is a distinct
owner.

Views cannot cross function/signature, return, container, generic, cast, closure,
async, unsafe or FFI boundaries. View-valued block/conditional/match expressions
are rejected. A scope containing a view declaration cannot also contain `defer`
in either declaration order, and live loans cannot cross `await` or `spawn`.
These unsupported uses report E0531. Ordinary named functions may take an owned
`Buffer<u8>`, create local views, and return scalar scan results. Scalar values
read from views can be stored, returned or captured normally.

View annotations, including unused signatures and unreachable declarations,
remain native/2027-only; WASM and legacy reject them explicitly. There is no
borrowed function ABI, pointer exposure or JavaScript typed-array compatibility.
Ordinary legacy user-defined records named `View` or `Buffer` keep their nominal
meaning; they do not become the new built-in types.

## Exclusive mutable byte views

`MutView<u8>` gives one local window permission to write bytes. It uses the same
stack metadata model as a read-only view, not an owning handle:

```turbo
function main(): void {
    const bytes = buffer(4);
    const snapshot = bytes;
    {
        const edit: MutView<u8> = bytes.viewMut(1, bytes.length);
        edit[0] = 7 as u8;
        edit[1] = 9 as u8;
        // print(bytes.length); // E0532: access through the owner is frozen
    }
    const current = bytes.view();
    const before = snapshot.view();
    assert(current[1] == 7 as u8);
    assert(before[1] == 0 as u8);
}
```

`.viewMut()` covers the live buffer; `.viewMut(start, end)` selects a checked
half-open window. The source must be a direct named buffer whose contents may
be mutated, and the new binding must be `const`. Length, indexed `u8` reads and
indexed `u8` stores are supported. There are no mutable aliases, subviews,
reborrows, conversions or borrowed function boundaries in this slice.

Acquisition reserves the owner while evaluating bounds once, left-to-right.
Scalar owner reads such as `bytes.length` are allowed in bounds; mutation,
rebinding, copying/transferring the owner or creating another loan is not.
Invalid bounds report E0602 before detachment. Once the exclusive window is
active, access through the owner—including reads—is forbidden until scope exit.
Other shared or exclusive loans of that same binding conflict with acquisition.

The compiler establishes private backing once before exposing writable bytes.
Unique heap backing is reused; shared or arena-managed backing may be copied
for that acquisition, preserving length, capacity and existing owning snapshots.
The actual scan/update loop then performs checked byte loads/stores without
allocation, retain/release or repeated uniqueness checks. This does not make
all managed buffers uniquely owned, nor does it promise allocation-free
acquisition for every backing kind.

Stores evaluate receiver, index and RHS once before reporting an index failure,
matching ordinary native buffer assignment order. Nonlocal exits in a store
index/RHS are rejected. All the read-view escape/context restrictions still
apply. Mutable buffer parameters may acquire a window over their isolated
value; ordinary readonly parameters cannot. Their existing managed call ABI
and its RC/copy costs are unchanged.

## Explicit local ownership transfer

`source.transfer()` hands off that local binding's managed reference to a new
local, without a payload copy, retain or release for the handoff:

```turbo
function main(): void {
    const source = buffer(4);
    const next = source.transfer();
    // print(source.length); // E0533: source is no longer available
    {
        const edit = next.viewMut();
        edit[0] = 7 as u8;
    }
    const scan = next.view();
    assert(scan[0] == 7 as u8);
}
```

Ordinary `const next = source` still creates its usual managed COW alias, and
both bindings remain usable. Explicit transfer consumes only the source
binding's reference: pre-existing owning aliases are not detached or invalidated.
It does not prove unique backing; subsequent mutable-view acquisition still
performs the same uniqueness barrier when needed.

The first slice accepts only a direct `const`/`let` declaration initializer from
a live unborrowed `Buffer<u8>` local in the same lexical statement-list scope.
The source is then unavailable for reads, writes, borrowing, another transfer,
or same-binding reinitialization. Fresh declarations/shadows have new binding
identities and remain legal. Source and target release obligations follow
statement order through normal exit, scalar return, break and continue.

Parameters (even `mut`), temporaries, call/return/expression transfers, captures,
async/unsafe/deferred contexts, outer-source transfers inside branches/loops,
and a scope containing `defer` in either order are rejected. A branch-local or
loop-body-local buffer can hand off to another local in that same scope. General
conditional moves, loop-carried availability and consuming function parameters
need separate dataflow/ABI contracts; they are not silently supported here.
Transferred targets may subsequently use ordinary existing Buffer calls and
returns, with their existing managed costs. Invalid/unavailable transfer use
reports [E0533](errors/E0533.md); active shared/exclusive loan conflicts report
[E0532](errors/E0532.md).

## Deeper control is not implemented yet

Regions and transitive allocation/RC-effect checking remain future acceptance
slices. Keeping an ARC reference
alive is not a lexical borrow; an owning snapshot is not an exclusive view.
Regions need outward-promotion and resource-cleanup rules. No-allocation kernels
must reject hidden effects through callbacks, generics and FFI—not merely omit
an allocator call in the immediate function body.

See [the roadmap](ROADMAP.md), [current performance evidence](PERFORMANCE.md),
and the [acceptance specification](../design/TURBO-ACCEPTANCE-SPEC.md).
