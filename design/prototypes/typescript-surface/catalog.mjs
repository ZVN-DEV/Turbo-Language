// THROWAWAY LANGUAGE-SURFACE PROTOTYPE — not an implemented language edition.
// Question: can ordinary Turbo use one TypeScript-familiar visual vocabulary
// while retaining an explicit path to native precision and memory control?
// This is the single catalogue used by the terminal viewer and compiler probes.

export const rules = [
  "Draft only: current snippets are compiler-probed; proposed snippets are NOT compiler support claims.",
  "One proposed formatter: 2 spaces, expanded braces, double quotes, semicolons, backticks for interpolation.",
  "function/const/let; colon types; T[]; parenthesized conditions; for (... of ...).",
  "The proposed edition prints ===/!== for strict noncoercing equality; legacy ==/!= keep their legacy edition meaning.",
  "Block functions return explicitly; concise expression arrows return implicitly; no silent any.",
  "const prevents rebinding, not deep mutation; readonly is the separate data-mutation contract.",
  "number means binary64 in this proposal; native integer types remain explicit. This changes integer defaults.",
  "map/filter/string transforms are pure in every position; push mutates the receiver binding's logical array and returns its new length.",
  "Managed copy-on-write/value isolation is a deliberate difference from JS reference aliasing, not TS compatibility.",
  "Beginner records use closed structural shapes (same field names/types); nominal/layout-controlled types remain an explicit expert choice. Full TS structural subtyping is not promised.",
  "Named imports/exports; explicit relative .tb paths; bare names are pinned packages, not local-file guesses.",
  "Compiler, formatter, LSP, docs and package loader must share one edition and resolver contract.",
  "The native launcher still invokes main; no automatic import-time application startup or JS host globals.",
  "A new edition and AST-aware migration are required before changing defaults. Legacy projects retain their meaning.",
];

export const cases = [
  {
    id: "entry", title: "Native entry point", kind: "surface", scope: "program",
    before: 'fn main() {\n    print("Hello")\n}',
    after: 'function main(): void {\n  print("Hello");\n}',
    expected: "Hello\n",
    note: "Keep the native main convention; change the function spelling and layout, not the startup lifecycle.",
  },
  {
    id: "constant-binding", title: "Immutable binding", kind: "surface",
    before: 'let name = "Ava"', after: 'const name = "Ava";',
    observe: "print(name)", expected: "Ava\n",
    note: "Legacy local let maps to const. Existing top-level compile-time const needs its own edition migration rule.",
  },
  {
    id: "mutable-binding", title: "Reassignable binding", kind: "surface",
    before: "let mut count = 0\ncount += 1", after: "let count = 0;\ncount += 1;",
    observe: "print(count)", expected: "1\n",
    note: "Use the ordinary TS let spelling for rebinding; keep lexical scope and no var.",
  },
  {
    id: "primitive-names", title: "Common type names", kind: "surface",
    before: 'let name: str = "Ava"\nlet ready: bool = true',
    after: 'const name: string = "Ava";\nconst ready: boolean = true;',
    observe: "print(name)\nprint(ready)", expected: "Ava\ntrue\n",
    note: "Friendly aliases do not change UTF-8 storage or boolean representation.",
  },
  {
    id: "number-default", title: "Default numeric meaning", kind: "meaning",
    before: "let value = 7 / 2\nprint(value)",
    after: "const value = 7 / 2;\nprint(value); // 3.5 with the proposed number default",
    expected: "3\n", proposedOutput: "3.5",
    note: "Current int division gives 3. Proposed JS-shaped number gives 3.5. This is NOT a spelling-only migration; preserve integer intent with explicit native types and checked conversions.",
  },
  {
    id: "array-types", title: "Array type spelling and length", kind: "capability",
    before: 'let names: [str] = ["Ava", "Bo"]\nprint(len(names))',
    after: 'const names: string[] = ["Ava", "Bo"];\nprint(names.length);',
    observe: "print(names[1])", expected: "2\nBo\n",
    note: "T[] is the common spelling; array.length is a new readonly element-count property. String length/Unicode is a separate contract, as is packed buffer storage.",
  },
  {
    id: "function-declaration", title: "Function declaration and return", kind: "surface", scope: "item",
    before: "fn add(a: float, b: float) -> float {\n    a + b\n}",
    after: "function add(a: number, b: number): number {\n  return a + b;\n}",
    observe: "print(add(2.0, 3.0))", expected: "5.0\n",
    note: "Colon return types and explicit block returns. Start with known annotations; return inference is a separately bounded capability.",
  },
  {
    id: "function-calls", title: "Ordinary calls", kind: "keep",
    top: "fn add(a: float, b: float) -> float { a + b }",
    before: "let result = add(2.0, 3.0)\nprint(result)",
    after: "const result = add(2, 3);\nprint(result);", expected: "5.0\n",
    note: "Calls already have the right shape. Preserve left-to-right, once-only argument evaluation and lexical name resolution.",
  },
  {
    id: "early-return", title: "Guards and early returns", kind: "surface", scope: "item",
    before: 'fn label(score: int) -> str {\n    if score < 60 { return "retry" }\n    return "pass"\n}',
    after: 'function label(score: number): string {\n  if (score < 60) {\n    return "retry";\n  }\n  return "pass";\n}',
    observe: "print(label(80))", expected: "pass\n",
    note: "One return convention in block functions; do not retain surprise tail-value returns in the common surface.",
  },
  {
    id: "arrow-functions", title: "Arrow functions", kind: "surface",
    before: "let double = (x: int) => x * 2",
    after: "const double = (x: number) => x * 2;",
    observe: "print(double(3))", expected: "6\n",
    note: "Keep concise arrow returns. Correct floating callback return inference is a prerequisite: the separate current float-arrow probe is broken. No silent any or fabricated inference.",
  },
  {
    id: "function-values", title: "Function values and callback types", kind: "surface", scope: "item",
    before: "fn apply(f: fn(int) -> int, value: int) -> int {\n    f(value)\n}",
    after: "function apply(f: (value: number) => number, value: number): number {\n  return f(value);\n}",
    observe: "print(apply((x: int) => x * 2, 3))", expected: "6\n",
    note: "Use the same arrow vocabulary for callback types and values. Current floating closure/callback results have a separate reproduced gap; escaping capture lifetimes are also not qualified here.",
  },
  {
    id: "if-else", title: "If / else statements", kind: "surface",
    context: "let score = 80",
    before: 'if score >= 60 {\n    print("pass")\n} else {\n    print("retry")\n}',
    after: 'if (score >= 60) {\n  print("pass");\n} else {\n  print("retry");\n}',
    expected: "pass\n", note: "Conditions stay boolean; do not silently add JS truthiness or coercion.",
  },
  {
    id: "conditional-value", title: "Conditional values", kind: "capability",
    context: "let score = 80",
    before: 'let label = if score >= 60 { "pass" } else { "retry" }',
    after: 'const label = score >= 60 ? "pass" : "retry";',
    observe: "print(label)", expected: "pass\n",
    note: "Add a real conditional-expression grammar; postfix error propagation must remain unambiguous. If/else statements do not implicitly produce application values.",
  },
  {
    id: "while-loop", title: "While loops", kind: "surface",
    before: "let mut count = 0\nwhile count < 3 {\n    count += 1\n}",
    after: "let count = 0;\nwhile (count < 3) {\n  count += 1;\n}",
    observe: "print(count)", expected: "3\n", note: "Keep the same scoped control-flow meaning; change the visible declaration and condition forms.",
  },
  {
    id: "counting-loop", title: "Counting loops", kind: "capability",
    before: "for i in 0..3 {\n    print(i)\n}",
    after: "for (let i = 0; i < 3; i++) {\n  print(i);\n}",
    expected: "0\n1\n2\n",
    note: "New classic for headers re-evaluate their test and have per-iteration let bindings. Migration must preserve legacy range-bound evaluation by saving bounds once; unknown side-effect/capture cases require manual review.",
  },
  {
    id: "for-of", title: "Collection iteration", kind: "surface",
    context: 'let names = ["Ava", "Bo"]',
    before: "for name in names {\n    print(name)\n}",
    after: "for (const name of names) {\n  print(name);\n}",
    expected: "Ava\nBo\n", note: "of means values. Do not copy JS for...in key iteration accidentally. Define resize/mutation during iteration explicitly.",
  },
  {
    id: "break-continue", title: "Break and continue", kind: "keep",
    before: "for i in 0..5 {\n    if i == 1 { continue }\n    if i == 3 { break }\n    print(i)\n}",
    after: "for (let i = 0; i < 5; i++) {\n  if (i === 1) {\n    continue;\n  }\n  if (i === 3) {\n    break;\n  }\n  print(i);\n}",
    expected: "0\n2\n", note: "Keep control transfers. The draft's canonical equality is ===/!== with no coercion; old ==/!= remain legacy syntax. This does not import JS compound-value identity rules.",
  },
  {
    id: "template-strings", title: "Interpolation", kind: "surface",
    context: 'let name = "Ava"',
    before: 'print("Hello, {name}!")', after: 'print(`Hello, ${name}!`);',
    expected: "Hello, Ava!\n", note: "Only backticks interpolate. Ordinary quoted strings contain literal braces; old interpolated strings need an AST-aware conversion.",
  },
  {
    id: "records", title: "Typed record declarations and values", kind: "capability", scope: "program",
    before: 'struct User {\n    name: str,\n    age: int,\n}\n\nfn main() {\n    let user = User { name: "Ava", age: 30 }\n    print(user.name)\n}',
    after: 'type User = {\n  name: string;\n  age: number;\n};\n\nfunction main(): void {\n  const user: User = { name: "Ava", age: 30 };\n  print(user.name);\n}',
    expected: "Ava\n",
    note: "Proposed default: closed structural record shapes, equal by field names/types, with compiler-chosen native layout. Type aliases/contextual object construction are new capabilities. Full TS width subtyping and JS reference identity are not promised; nominal/layout-controlled records are opt-in.",
  },
  {
    id: "destructuring", title: "Field destructuring", kind: "surface",
    top: "struct User { name: str, age: int }",
    context: 'let user = User { name: "Ava", age: 30 }',
    before: "let { name, age } = user", after: "const { name, age } = user;",
    observe: "print(name)\nprint(age)", expected: "Ava\n30\n",
    note: "Flat destructuring already works. Array/rest/nested/default patterns are separate capabilities, not implied by this spelling change.",
  },
  {
    id: "pure-transforms", title: "Map/filter: pure regardless of position", kind: "meaning",
    before: "let mut values = [1, 2]\nvalues.map((x: int) => x * 2)\nprint(values[0])",
    after: "const values = [1, 2];\nvalues.map((x) => x * 2);\nprint(values[0]); // 1: the unused mapped array is discarded",
    expected: "2\n", proposedOutput: "1",
    note: "Today statement-position COW rewriting mutates values. Proposed callbacks get contextual element/result types, never any; correct float return lowering is a prerequisite. Preserve an old update with values = values.map(...), using let.",
  },
  {
    id: "push", title: "Explicit array mutation", kind: "meaning",
    before: "let mut values = [1, 2]\nvalues.push(3)\nprint(len(values))",
    after: "const values = [1, 2];\nconst length = values.push(3);\nprint(length); // 3",
    expected: "3\n", proposedOutput: "3",
    note: "Proposed push mutates the receiver binding's logical array and returns length, including const arrays unless readonly. Aliases retain Turbo managed-COW isolation, not JS shared mutation. Current value-position push returns a new array; those calls need reviewed migration.",
  },
  {
    id: "modules", title: "One import/export and linking contract", kind: "linking", scope: "program",
    before: '// math.tb: fn add(a: int, b: int) -> int { a + b }\nimport { add } from "./math.tb"\n\nfn main() {\n    print(add(2, 3))\n}',
    after: '// math.tb\nexport function add(a: number, b: number): number {\n  return a + b;\n}\n\n// main.tb\nimport { add } from "./math.tb";\n\nfunction main(): void {\n  print(add(2, 3));\n}',
    files: { "math.tb": "fn add(a: int, b: int) -> int { a + b }\n" },
    expected: "5\n",
    note: "Named relative imports work now; explicit export visibility does not. Use explicit .tb relative paths and pinned bare package names; resolve identically in check/run/build/LSP. Native-library linking remains an advanced ABI boundary.",
  },
  {
    id: "nullable", title: "Nullable values and defaults", kind: "capability",
    before: 'let name: str? = none\nprint(name ?? "Guest")',
    after: 'const name: string | null = null;\nprint(name ?? "Guest");',
    expected: "Guest\n",
    note: "Lower this bounded nullable form to existing optionals, not arbitrary union support. Keep ?. and ??. Decide undefined, optional fields and narrowing before promising their TS forms.",
  },
  {
    id: "native-control", title: "Opt-in native precision, same visual grammar", kind: "advanced", scope: "item",
    before: "fn half(value: u32) -> u32 {\n    value / 2\n}",
    after: "function half(value: u32): u32 {\n  return value / 2;\n}",
    observe: "print(half(7 as u32))", expected: "3\n",
    note: "u32 is an explicit Turbo-native precision choice, not TS number. Later layers add proven borrowed views, owned buffers, regions and allocation constraints; their API spellings and guarantees are still proposals.",
  },
];

// Historical baseline counterexamples from the prototype at c1ef31f. The
// implementation fixes these; retain the original observations as evidence,
// not current failures or accepted language behavior.
export const observedGaps = [
  {
    id: "float-arrow-return", title: "Floating arrow return inference", scope: "body",
    before: "let double = (x: float) => x * 2.0\nprint(double(3.0))",
    expected: "6.0\n", observed: "4618441417868443648\n",
  },
  {
    id: "float-callback-return", title: "Floating callback call/return", scope: "body",
    top: "fn apply(f: fn(float) -> float, value: float) -> float { f(value) }",
    before: "print(apply((x: float) => x * 2.0, 3.0))",
    expected: "6.0\n", observed: "3.0\n",
  },
];

export function currentProgram(example) {
  if (example.scope === "program") return example.before + "\n";
  const top = [example.top, example.scope === "item" ? example.before : null].filter(Boolean).join("\n\n");
  const body = [example.context, example.scope === "item" ? null : example.before, example.observe].filter(Boolean).join("\n");
  return `${top}\nfn main() {\n${body.split("\n").map(line => "    " + line).join("\n")}\n}\n`;
}
