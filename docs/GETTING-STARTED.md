# Getting Started with Turbo

This guide walks through the current source-build workflow for the experimental 2027 edition.

The 2027 edition is **unreleased and experimental**. It is available in this
checkout through `turbolang init`, `turbo.toml`, and `--edition 2027`. Published
package-manager releases may still use only the stable 2026 surface.

---

## 1. Build the compiler from source

Build the CLI and language server from this repository:

```bash
git clone https://github.com/ZVN-DEV/Turbo-Language.git
cd Turbo-Language/turbo
cargo build --release -p turbo-cli -p turbo-lsp
export PATH="$PWD/target/release:$PATH"
```

Verify the binaries:

```bash
turbolang --version
command -v turbo-lsp
```

`turbolang build` links a native binary, so it needs a C compiler named `cc` on
your `PATH`. On macOS, install Xcode Command Line Tools. On Linux, install
`gcc` or `clang`.

---

## 2. Create a 2027 project

`turbolang init` creates a project with `edition = "2027"` in `turbo.toml`.

```bash
turbolang init hello-turbo
cd hello-turbo
```

This creates:

```text
turbo.toml
src/main.tb
tests/main_test.tb
.gitignore
```

Run the generated program:

```bash
turbolang run
```

Because the project manifest selects edition 2027, you do not need to pass
`--edition 2027` inside this project.

For a CLI that reads a filename, specify the entry point when forwarding
arguments. From the project directory, run `turbolang run src/main.tb -- labels.txt`.
The program sees `["labels.txt"]` in `args()`. With the entry point omitted,
the CLI treats the first positional argument as a Turbo source file.
The [label preview CLI](../examples/labels12/) shows a complete project.

For a standalone file outside a project, pass the edition explicitly:

```bash
turbolang --edition 2027 run hello.tb
```

Unversioned standalone files still default to the legacy 2026 edition.

---

## 3. Hello world

Replace `src/main.tb` with:

```turbo
function main(): void {
  const name: string = "Turbo";
  print(`Hello, ${name}!`);
}
```

Run it:

```bash
turbolang run
```

Output:

```text
Hello, Turbo!
```

Every 2027 program has a `function main(): void` entry point. `print` writes a
value followed by a newline. Template strings use backticks and `${...}`.

---

## 4. Variables and types

Use `const` for bindings you do not reassign, and `let` for bindings you update.

```turbo
function main(): void {
  const name: string = "Turbo";
  const ready: boolean = true;
  const years: number[] = [2026, 2027];

  let count: number = 0;
  count += 1;
  count += 1;

  print(`Language: ${name}`);
  print(`Ready: ${ready}`);
  print(`Years: ${years.length}`);
  print(`Count: ${count}`);
}
```

Common 2027 types:

| Type | Meaning | Example |
|---|---|---|
| `number` | Default numeric type, backed by binary64 floating point | `3.5` |
| `string` | UTF-8 string | `"hello"` |
| `boolean` | Boolean | `true`, `false` |
| `T[]` | Array of `T` | `number[]` |
| `T \| null` | Nullable value | `string \| null` |
| `void` | No returned value | `function main(): void` |

Native numeric types such as `i64`, `u32`, and `f64` are still available when
you need integer division, fixed-width storage, or native ABI control.

`number` output uses native floating-point rendering: integral values such as
`2` print as `2.0`, including in template strings. Native integers print without
that suffix. Numeric values can match JavaScript without byte-identical text.

Note: `const` freezes the binding, not the value. Turbo arrays still use Turbo's
copy-on-write alias isolation rather than JavaScript object identity semantics.

---

## 5. Functions

Functions use TypeScript-style spelling, but block-bodied functions return
explicitly.

```turbo
function add(a: number, b: number): number {
  return a + b;
}

function label(score: number): string {
  if (score >= 60) {
    return "pass";
  }
  return "retry";
}

function main(): void {
  const total = add(3, 7);
  print(total);
  print(label(80));
}
```

Output:

```text
10.0
pass
```

Arrow functions are available for small callbacks:

Captures are immutable value snapshots. Returning or storing a callback keeps its
captured managed data alive; assigning to a captured binding or mutating a
captured field/array is refused. Use explicit inputs and returned values for
state updates. Shared mutable JavaScript closure bindings are not this contract.

```turbo
function apply(f: (value: number) => number, value: number): number {
  return f(value);
}

function main(): void {
  const doubled = apply((x: number) => x * 2, 3);
  print(doubled);
}
```

Untyped ambiguous callbacks are rejected. Add parameter types when inference
does not have enough context.

---

## 6. Control flow

Conditions must be `boolean`. Turbo does not use JavaScript truthy/falsy rules.

```turbo
function main(): void {
  const scores: number[] = [72, 91, 58];

  for (const score of scores) {
    if (score >= 60) {
      print(`pass: ${score}`);
    } else {
      print(`retry: ${score}`);
    }
  }

  for (let i = 0; i < scores.length; i++) {
    print(scores[i]);
  }
}
```

In the native source build, you can also iterate over a string. Each step
yields one Unicode scalar as a string. A combining mark gets its own step.
The loop stops reading characters as soon as you break or return.

```turbo
function main(): void {
  for (const ch of "A🍋B") {
    if (ch === "B") { break; }
    print(ch);
  }
}
```

This prints `A` and `🍋` on separate lines. An empty string runs zero iterations.
Use a classic
`for (let i = 0; i < limit; i++)` loop when you need an index.

---

## 7. Records

Edition 2027 adds structural record aliases with TypeScript-like syntax.

```turbo
type User = {
  name: string;
  age: number;
};

function birthday(user: User): User {
  return { name: user.name, age: user.age + 1 };
}

function main(): void {
  const user: User = { name: "Ava", age: 30 };
  const older = birthday(user);

  print(`${older.name}: ${older.age}`);
}
```

Record literals are checked: missing fields, extra fields, and incompatible
field types are errors. Nominal `struct` types remain nominal and are not the
same thing as 2027 record aliases.

---

## 8. Imports and exports

2027 modules use explicit named exports.

Create `src/math.tb`:

```turbo
export function add(a: number, b: number): number {
  return a + b;
}
```

Then import it from `src/main.tb`:

```turbo
import { add } from "./math.tb";

function main(): void {
  print(add(2, 3));
}
```

Only exported names can be imported from a 2027 module. Private helper names are
scoped to their module.

---

## 9. Arrays and copy-on-write behavior

Turbo infers `string[]` from `split`, so you can use the result directly.

```turbo
function main(): void {
  const colors = "red,green".split(",");
  print(colors.length);      // 2.0
  print(colors[1].upper());  // GREEN
}
```

Turbo keeps copy-on-write value semantics. This is intentionally different from
JavaScript shared-object mutation.

```turbo
function main(): void {
  const values = [1, 2];
  const alias = values;

  const length = values.push(3);

  print(length);
  print(values.length);
  print(values[2]);
  print(alias.length);
}
```

Output:

```text
3.0
3.0
3.0
2.0
```

`push` mutates the receiver and returns the new length in edition 2027. Pure
transforms such as `map`, `filter`, and string transforms return values; if you
discard the return value, the original binding does not change.

```turbo
function main(): void {
  const name = "ava";

  name.upper();
  print(name);
  print(name.upper());
}
```

Output:

```text
ava
AVA
```

---

## 10. Nullable values

Use `T | null` and `??` for nullable data.

```turbo
function displayName(name: string | null): string {
  return name ?? "Guest";
}

function main(): void {
  const name: string | null = null;
  print(displayName(name));
}
```

Output:

```text
Guest
```

---

## 11. Tests and builds

The generated project includes a test file. Run all project tests with:

```bash
turbolang test
```

Build a native binary:

```bash
turbolang build src/main.tb -o hello-turbo
./hello-turbo
```

For a standalone 2027 file, keep the edition flag:

```bash
turbolang --edition 2027 check hello.tb
turbolang --edition 2027 run hello.tb
turbolang --edition 2027 build hello.tb
```

---

## 12. Migration and legacy code

Turbo still supports the original 2026 surface. Legacy code uses `fn`, `let mut`,
`str`, `bool`, `[T]`, `{name}` string interpolation, and tail-expression
returns:

```turbo
fn main() {
    let name = "Turbo"
    print("Hello, {name}!")
}
```

Use `migrate` to preview a 2026-to-2027 rewrite:

```bash
turbolang migrate --to 2027 legacy.tb
```

The migration command is dry-run by default. Use `--write` only after reviewing
the output:

```bash
turbolang migrate --to 2027 --write legacy.tb
```

Some changes require manual review. For example, value-position `push(...)` can
be ambiguous because edition 2027 `push` returns the new length.

### Converting a bounded TypeScript file

`convert-ts` is separate from legacy Turbo migration. It accepts a conservative,
single-file subset of TypeScript; it is not the TypeScript compiler or an npm
compatibility layer.

For example, a TypeScript script can declare a typed function and call it at top
level:

```typescript
function greet(name: string): void {
  console.log(`Hello, ${name}!`);
}
greet("Ada");
```

Preview or create a new Turbo file:

```bash
turbolang convert-ts greet.ts             # prints the proposed .tb; no writes
turbolang convert-ts greet.ts -o greet.tb  # creates a new file, never overwrites
turbolang --edition 2027 run greet.tb
```

The converter wraps top-level script execution in Turbo's `main`, translates
supported `console.log` calls, and checks the resulting 2027 program. Source
functions named `main` are refused rather than silently auto-executed: rename
that source function and invoke it explicitly at top level.

Supported examples include initialized bindings, typed functions, closed record
aliases, arrays, `if`/loops, pure mapping callbacks, and primitive template
strings. Known numeric output uses an internal compatibility formatter so
converted number text follows JavaScript-style spelling without changing
ordinary Turbo `print` or `to_str`. This converted formatting path is native-only.

Imports, JavaScript host APIs, classes/interfaces, `any`, implicit coercion,
uncertain captures, and reference-sensitive alias mutation are refused with a
diagnostic. Logging arrays/records/null is also refused rather than guessing at
JavaScript console rendering. Some valid, safe TypeScript programs are deliberately
outside this first supported subset. Review the generated source before use.

For native programs that process bytes, use `u8` for values from 0 through 255. Integer division discards the remainder. Cast a byte to `int` when a calculation needs a wider result.

```turbo
fn main() {
    let samples: [u8] = [253, 251]
    print(samples[0] / 2)                      // 126
    print(samples[0] as int + samples[1] as int) // 504
}
```

---

## 13. What 2027 is not

The 2027 edition is TypeScript-familiar, not JavaScript-compatible.

- There is no `console` global. Use `print`.
- There is no `any` type.
- There is no npm compatibility layer.
- Conditions do not use truthiness. Use `boolean` expressions.
- `const` is not deep immutability.

Advanced memory-control work such as borrowed views, regions, and no-allocation
kernels is still roadmap work, not part of the current 2027 surface.

Likewise, TypeScript shared-reference mutation is not imported into Turbo. The
converter refuses cases it cannot safely preserve; using the familiar syntax
directly does not change Turbo's COW value semantics.

---

## 14. Next steps

- [Standard Library Reference](stdlib.md)
- [Error Code Reference](errors.md)
- [Safety Narrative](SAFETY.md)
- [Roadmap](ROADMAP.md)
- [Syntax Vision](../design/SYNTAX.md)
- [Memory Model](../design/MEMORY-MODEL.md)
- [Runnable Examples](../examples/README.md)
