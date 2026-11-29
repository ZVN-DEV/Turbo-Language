# Platform Compatibility

TurboLang targets macOS and Linux as first-class platforms. Windows support is
**experimental** and lands in tiers. This page documents what works where and,
in particular, the current shape of Windows support.

## Platform support matrix

| Capability | macOS | Linux | Windows |
|---|:---:|:---:|:---:|
| JIT (`turbolang run`) | Yes | Yes | Yes (Tier A) |
| Unit tests (`cargo test`) | Yes | Yes | Yes (Tier A) |
| Native AOT (`turbolang build`) — core language + stdlib | Yes | Yes | Yes (Tier B) |
| AOT: prints, strings/ARC, arrays, structs/enums/match | Yes | Yes | Yes |
| AOT: hashmaps, math, JSON, sorting | Yes | Yes | Yes |
| AOT: SQLite, file I/O, date/time | Yes | Yes | Yes |
| AOT: spawn / channels / mutex (threads) | Yes | Yes | Stub¹ |
| AOT: HTTP client (`http_get`/`http_get_raw`/`http_post`) | Yes | Yes | Stub¹ |
| AOT: HTTP server (`http_server`/`respond`) | Yes | Yes | Stub¹ |
| WASM target (`--target wasm`) | Yes² | Yes² | No |

¹ Compiled in as a fail-loud runtime-error stub — see "Windows AOT" below.
² Requires an LLVM/`wasm-ld` + WASI sysroot toolchain.

### Experimental 2027 source qualification

The 2027 surface and subset TypeScript converter remain unreleased source-build
features. A configured CI matrix is not proof that the current source passed on
every target; qualify the actual binaries you plan to distribute.

The installed-toolchain runner stages **both** CLI and LSP into a clean path with
spaces, verifies the generated project's edition before modifying it, and checks
JIT, native AOT, imports, file/JSON I/O, and both LSP entry points:

```bash
python3 scripts/native_qualification.py \
  --turbolang turbo/target/release/turbolang \
  --turbo-lsp turbo/target/release/turbo-lsp \
  --json native-qualification.json
```

For the bounded numeric WASI oracle, add `--require-wasi-execution` and optionally
`--wasmtime /path/to/wasmtime`. This fails if tooling, compilation, execution, or
the independent output oracle fails. Without that flag, optional WASI diagnostics
are recorded as optional/incomplete and do not certify the backend.

Fractional array/field storage and unary/conditional numeric expressions now have
native/WASI regression oracles. This is not browser integration, whole-language
WASM parity, or managed-closure ownership qualification on WASM. TypeScript
conversion's internal number-text helper is native-only and fails explicitly for
WASM. Windows networking/concurrency stubs remain unsupported as described below.

Native callback captures are immutable snapshots with retained managed values.
In AOT HTTP handlers, request-arena-backed callbacks cannot escape into a worker
or a registered route: the runtime rejects that handoff instead of retaining
memory that will disappear at request completion. Heap-backed callbacks remain
supported. `spawn` accepts at most 64 arguments, matching its ownership masks.
Active routes retain their handlers; there is no server-teardown API yet.

Array binding methods such as `items.push(value)` and assignable nested receivers
such as `box.items.push(value)` or `boxes[index].items.push(value)` return the new
length. Receivers and indices are evaluated once before the argument. Append
operates on that captured receiver; if the argument replaces its root or an
intermediate value, the replacement remains visible and the result is still the
captured receiver's new length. Alias isolation and immutable closure captures
are preserved. Non-assignable receivers are rejected. Functional free
`push(array, value)` returns a new array rather than changing its input.

Nested writeback can copy ancestor records even on an otherwise unique path;
this is not a zero-allocation or zero-copy guarantee. Shared-array copies retain
spare capacity and grow only when full, avoiding capacity growth on every copy.
The native nested-push capability is not yet implemented by the separate WASM
backend; it fails explicitly there.

### Native Unicode contract

String loops decode each visited scalar in order on native JIT and AOT. The
source string is evaluated once. Reassigning its binding inside the loop does
not change the traversal. Invalid UTF-8 encountered during traversal reports
a runtime error. An early exit leaves the remaining bytes unread. The WASM
backend rejects direct string iteration.

JIT and native AOT use one pinned Unicode 17.0.0 engine and dataset, independent
of the compiler's Rust Unicode version and the process locale. `upper` and
`lower` perform full default case conversion, including expansions and contextual
Greek final sigma; `trim` uses Unicode White_Space. Empty-separator `split`
returns Unicode scalar values with leading and trailing empty elements, including
two empty elements for empty input. `char_at` indexes complete Unicode scalars;
`len` still counts UTF-8 bytes. These are not JavaScript UTF-16 or grapheme rules.

These operations require valid, NUL-free UTF-8; malformed UTF-8 is rejected at
the runtime boundary. The C-string ABI still cannot represent embedded NUL.
Locale-specific casing, normalization, case folding and whole-language WASM
Unicode parity are not implied. Pinned sources, license, generator and audit
are in the [runtime Unicode directory](../turbo/crates/turbo-codegen-cranelift/runtime/unicode/README.md).

### Native layout/lowering foundation

The first descriptor-backed native array path preserves the existing eight-byte
element slots and ARC headers. Concrete primitive reads and writes carry their
element type, source span, layout identity and scalar-copy policy through a
checked internal boundary. Managed and ambiguous erased-integer paths retain
their existing lowering. Exact object-layout and old/new bit-pattern tests cover
this bounded slice; it is not compact array storage or a new general typed IR.

Owned compact buffers, borrowing/views, regions and transitive no-allocation
checking remain separate planned capabilities. Ordinary arrays do not acquire
new lifetime annotations or a changed ABI from this foundation.

## Windows

### JIT (Tier A)

`turbolang run` executes programs through the in-process Cranelift JIT and the
pure-Rust runtime (`src/runtime.rs`). It does **not** compile the C runtime, so
it is fully supported on `x86_64-pc-windows-msvc`, including SQLite (the
vendored amalgamation is compiled with clang and archived with `llvm-lib` at
build time). If you can build the compiler on Windows, `turbolang run` works.

### Native AOT (Tier B)

`turbolang build` produces a native `.exe` for programs that use the **core
language and standard library**: prints, strings and reference counting,
arrays, structs, enums and `match`, hashmaps (legacy and generic), math, JSON,
sorting, SQLite, file I/O, and date/time.

**Toolchain requirement.** The AOT linker driver on Windows is **clang**
(`cc` does not exist under MSVC). clang ships on the GitHub `windows-latest`
runner image and with Visual Studio's "Desktop development with C++" workload.
It compiles the C runtime (`turbo_rt.c`) and links the executable through the
MSVC toolchain. Override it with the `CC` environment variable if needed. If no
usable C driver is found, `turbolang build` fails with an actionable message
naming the requirement (JIT needs no C toolchain).

**Unsupported builtins are fail-loud, not silent.** The concurrency primitives
(`spawn`, channels, `mutex`), the HTTP client/server, and process execution
(`exec`/`shell_exec`) rely on POSIX APIs (pthreads, `fork`/`exec`, BSD sockets)
that the port does not yet provide on Windows. They are **compiled in as stubs** so that any program links, but
calling one aborts immediately with, for example:

```
runtime error: spawn/async concurrency is not yet supported in Windows AOT
(`turbolang build`) binaries; use `turbolang run` (JIT) or build on a
non-Windows target
```

Use `turbolang run` (JIT) for these features on Windows, or build on macOS or
Linux.

### How it is implemented

`turbo_rt.c` is a POSIX-first C file that the JIT never touches; only AOT links
it. For Windows it compiles under clang/`windows-msvc` via a small set of
`#ifdef _WIN32` shims that keep the POSIX code byte-identical:

- BSD/POSIX string and filesystem calls are mapped to their UCRT equivalents
  (`strcasecmp` → `_stricmp`, `access` → `_access`, `mkdir` → `_mkdir`,
  `S_ISDIR`, `localtime_r` → `localtime_s` with corrected argument order).
- `gettimeofday` is replaced with `GetSystemTimeAsFileTime`; directory listing
  uses `FindFirstFile`/`FindNextFile` instead of `opendir`/`readdir`.
- The NON-CORE sections (spawn/channels/mutex, HTTP client, HTTP server) are
  `#ifndef _WIN32`-guarded and replaced by the runtime-error stubs above.

CI's advisory `test-windows` job builds and runs a core subset of the phase1
programs as native `.exe` on every push to catch regressions.
