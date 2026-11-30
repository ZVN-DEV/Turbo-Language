# A UTF-8 label preview CLI

This Edition 2027 program reads one filename and prints the longest prefix of each LF-delimited label that fits in 12 UTF-8 bytes. It preserves empty rows. A final newline terminates the last row. The input must be NUL-free UTF-8 and fit in memory.

From this directory, with the source-built compiler on your PATH:

```sh
printf '12345678901🍋\n\n東京駅前広場\n' > labels.txt
turbolang run src/main.tb -- labels.txt
turbolang build src/main.tb -o labels12
./labels12 labels.txt
```

The three output lines are `12345678901`, an empty line, and `東京駅前`. Usage errors exit 2 and read failures exit 1. This example uses `print` for diagnostics, so consumers should check the exit code before using stdout.

From the repository root, run `python3 examples/labels12/smoke.py turbo/target/release/turbolang`. To repeat the same acceptance test against a fresh docs-only submission, append the path to its entry file.

## Repeat the docs-only authoring trial

Give an agent a fresh project directory, the source-built CLI, and only
`docs/GETTING-STARTED.md` and `docs/stdlib.md` from the revision being tested.
Keep the reference implementation and smoke tests out of its initial context.

> Write an Edition 2027 CLI that accepts one filename. For each LF-delimited label,
> print the longest prefix that fits in 12 UTF-8 bytes, preserving whole Unicode
> scalars. Preserve empty interior rows, handle an optional final newline, and
> produce no output rows for an empty file. Report invalid invocations and read
> failures. Save the first source before checking, building, or running it.

Record the compiler commit, model and reasoning setting, first source hash,
diagnostics, and any edits required. Run the same acceptance harness against
each frozen first submission. For the example's exit-code checks, usage errors
use 2 and file errors use 1. In the first trial these codes were chosen independently
by both authors.
