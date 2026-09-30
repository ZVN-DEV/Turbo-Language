#!/usr/bin/env node
// THROWAWAY prototype: node design/prototypes/typescript-surface/prototype.mjs
// --all prints the catalogue; --verify runs CURRENT Turbo, never proposed syntax.
// The proposed spelling/meaning is a review draft, not a compiler or translator.
import { cases, rules, observedGaps, currentProgram } from "./catalog.mjs";
import { createInterface } from "node:readline/promises";
import { spawnSync } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

function render(index) {
  const example = cases[index];
  return [
    `${index + 1}/${cases.length} ${example.title} [${example.kind}]`,
    "CURRENT TURBO", example.before,
    "PROPOSED NEW EDITION — NOT IMPLEMENTED", example.after,
    "CONTRACT", example.note,
    "CURRENT EXPECTED OUTPUT", example.expected.trimEnd(),
    ...(example.proposedOutput ? ["PROPOSED OUTPUT", example.proposedOutput] : []),
  ].join("\n\n");
}

if (process.argv.includes("--verify")) {
  const compiler = fileURLToPath(new URL("../../../turbo/target/release/turbolang", import.meta.url));
  const scratch = mkdtempSync(join(tmpdir(), "turbo-syntax-prototype-"));
  for (const example of cases) {
    const directory = join(scratch, example.id);
    mkdirSync(directory);
    const source = join(directory, "main.tb");
    writeFileSync(source, currentProgram(example));
    for (const [name, contents] of Object.entries(example.files ?? {})) writeFileSync(join(directory, name), contents);
    const jit = spawnSync(compiler, ["run", source], { encoding: "utf8", timeout: 15000 });
    const binary = join(directory, "native");
    const build = spawnSync(compiler, ["build", source, "-o", binary], { encoding: "utf8", timeout: 30000 });
    const aot = build.status === 0 ? spawnSync(binary, [], { encoding: "utf8", timeout: 15000 }) : build;
    const passed = jit.status === 0 && build.status === 0 && aot.status === 0 && jit.stdout === example.expected && aot.stdout === example.expected;
    console.log(`${passed ? "PASS" : "FAIL"} ${example.id}: independently expected JIT/AOT output`);
    if (!passed) {
      console.error(JSON.stringify({ source, expected: example.expected, jit, build, aot }, null, 2));
      process.exitCode = 1;
    }
  }
  for (const gap of observedGaps) {
    const directory = join(scratch, gap.id);
    mkdirSync(directory);
    const source = join(directory, "main.tb");
    writeFileSync(source, currentProgram(gap));
    const jit = spawnSync(compiler, ["run", source], { encoding: "utf8", timeout: 15000 });
    const binary = join(directory, "native");
    const build = spawnSync(compiler, ["build", source, "-o", binary], { encoding: "utf8", timeout: 30000 });
    const aot = build.status === 0 ? spawnSync(binary, [], { encoding: "utf8", timeout: 15000 }) : build;
    const current = jit.status === 0 && build.status === 0 && aot.status === 0 && jit.stdout === gap.observed && aot.stdout === gap.observed;
    console.log(`${current ? "REPRODUCED GAP" : "RE-CHECK GAP"} ${gap.id}: expected correct ${JSON.stringify(gap.expected)}, observed JIT ${JSON.stringify(jit.stdout)}, AOT ${JSON.stringify(aot.stdout)}`);
  }
  console.log(`Current-program evidence retained in ${scratch}. Proposed syntax was not executed.`);
} else if (process.argv.includes("--all")) {
  console.log(rules.join("\n") + "\n\n" + cases.map((_, index) => render(index)).join("\n\n---\n\n"));
} else {
  const input = createInterface({ input: process.stdin, output: process.stdout });
  let index = 0;
  let showRules = false;
  while (true) {
    console.clear();
    console.log(showRules ? "DRAFT CONTRACT\n\n" + rules.join("\n\n") + "\n\nCURRENT COMPILER GAPS\n" + observedGaps.map(gap => gap.title + ": expected " + JSON.stringify(gap.expected) + ", observed " + JSON.stringify(gap.observed)).join("\n") : render(index));
    const action = await input.question("\n[n] next  [p] previous  [r] rules  [1–25] select  [q] quit: ");
    if (action === "q") break;
    if (action === "r") showRules = !showRules;
    else {
      showRules = false;
      if (action === "n") index = (index + 1) % cases.length;
      else if (action === "p") index = (index + cases.length - 1) % cases.length;
      else if (/^\d+$/.test(action) && Number(action) >= 1 && Number(action) <= cases.length) index = Number(action) - 1;
    }
  }
  input.close();
}
