use std::process::{Command, Output};

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn modes(source: &str, expected: &[u8]) {
    modes_with_profile(source, expected, |_| {});
}

fn modes_with_profile(source: &str, expected: &[u8], inspect: impl Fn(&serde_json::Value)) {
    modes_edition_with_profile(source, "2027", expected, inspect);
}

fn modes_edition_with_profile(
    source: &str,
    edition: &str,
    expected: &[u8],
    inspect: impl Fn(&serde_json::Value),
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("push.tb");
    std::fs::write(&path, source).unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    success(
        &Command::new(compiler)
            .args(["--edition", edition, "check"])
            .arg(&path)
            .output()
            .unwrap(),
    );
    let native = dir.path().join("push.exe");
    success(
        &Command::new(compiler)
            .args(["--edition", edition, "build"])
            .arg(&path)
            .arg("-o")
            .arg(&native)
            .output()
            .unwrap(),
    );
    let mut jit = Command::new(compiler);
    jit.args(["--edition", edition, "run"]).arg(&path);
    for mut command in [jit, Command::new(native)] {
        let output = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        success(&output);
        assert_eq!(output.stdout, expected);
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let p: serde_json::Value =
                serde_json::from_str(stderr.strip_prefix("TURBO_ALLOC_PROFILE ").unwrap().trim())
                    .unwrap();
            assert_eq!(p["valid"], true, "{p}");
            assert_eq!(p["errors"], 0, "{p}");
            assert_eq!(p["unknown_frees"], 0, "{p}");
            assert_eq!(p["live_allocations"], 0, "{p}");
            assert_eq!(p["live_data_bytes"], 0, "{p}");
            assert_eq!(p["allocations"], p["heap_frees"], "{p}");
            inspect(&p);
        } else {
            assert!(output.stderr.is_empty());
        }
    }
}

#[test]
fn field_and_index_push_return_lengths_and_preserve_aliases() {
    modes(
        r#"type Box = { items: number[]; };
function main(): void {
  const box: Box = { items: [1] };
  const alias = box;
  const leaf = box.items;
  const snapshot = () => box.items.length;
  print(box.items.push(2));
  print(box.items.length);
  print(alias.items.length);
  print(leaf.length);
  print(snapshot());
  const grid = [[[1]]];
  const old = grid;
  const length: number = grid[0][0].push(3);
  print(length);
  print(grid[0][0][1]);
  print(old[0][0].length);
  const rows: Box[] = [{ items: [5] }];
  rows[0].items.push(6);
  print(rows[0].items.length);
  const shared: Box = { items: [7] };
  const holders: Box[] = [shared];
  print(holders[0].items.push(8));
  print(shared.items.length);
  print(holders[0].items.length);
}
"#,
        b"2.0\n2.0\n1.0\n1.0\n1.0\n2.0\n3.0\n1.0\n2.0\n2.0\n1.0\n2.0\n",
    );
}

#[test]
fn repeated_unique_index_receiver_pushes_preserve_owned_child_slots() {
    modes_with_profile(
        r#"
function main(): void {
  const grid: number[][] = [[1]];
  let i = 2;
  while (i <= 33) {
    const length = grid[0].push(i);
    assert(length == i);
    assert(grid[0].length == i);
    assert(grid[0][0] == 1);
    assert(grid[0][i - 1] == i);
    i += 1;
  }
  const cube: number[][][] = [[[4]]];
  cube[0][0].push(5);
  cube[0][0].push(6);
  cube[0][0].push(7);
  cube[0][0].push(8);
  print(grid[0][32]);
  print(cube[0][0].length);
  print(cube[0][0][0]);
  print(cube[0][0][4]);
}
"#,
        b"33.0\n5.0\n4.0\n8.0\n",
        |profile| {
            assert!(
                profile["allocations"].as_u64().unwrap() < 60,
                "lost amortized leaf growth: {profile}"
            );
        },
    );
}

#[test]
fn repeated_index_push_managed_leaves_aliases_and_detachment_balance() {
    modes(
        r#"
type Box = { items: string[]; };
type Holder = { rows: string[][]; };
function main(): void {
  let iteration: u32 = 0;
  while (iteration < 100) {
    let grid: string[][] = [["seed" + "!"]];
    const snapshot = grid;
    grid[0].push("second" + "!");
    grid[0].push("third" + "!");
    grid[0].push("fourth" + "!");
    grid[0].push("fifth" + "!");
    assert(snapshot[0].length == 1);
    assert(grid[0][0] == "seed!");
    assert(grid[0][4] == "fifth!");
    const captured = grid[0];
    const n = grid[0].push({ grid = [["replacement" + "!"]]; "discard" + "!" });
    assert(n == 6);
    assert(grid[0].length == 1);
    assert(captured.length == 5);
    const boxes: Box[][] = [[{ items: ["a" + "!"] }]];
    boxes[0].push({ items: ["b" + "!"] });
    boxes[0].push({ items: ["c" + "!"] });
    boxes[0].push({ items: ["d" + "!"] });
    assert(boxes[0][0].items[0] == "a!");
    assert(boxes[0][3].items[0] == "d!");
    const mixed: Box[] = [{ items: ["field" + "!"] }];
    const mixed_snapshot = mixed;
    mixed[0].items.push("one" + "!");
    mixed[0].items.push("two" + "!");
    mixed[0].items.push("three" + "!");
    assert(mixed[0].items[3] == "three!");
    assert(mixed_snapshot[0].items.length == 1);
    const holder: Holder = { rows: [["index" + "!"]] };
    const holder_snapshot = holder;
    holder.rows[0].push("one" + "!");
    holder.rows[0].push("two" + "!");
    holder.rows[0].push("three" + "!");
    assert(holder.rows[0][3] == "three!");
    assert(holder_snapshot.rows[0].length == 1);
    iteration += 1;
  }
  print("ok");
}
"#,
        b"ok\n",
    );
}

#[test]
fn push_captures_receiver_and_indices_before_rhs_replacements() {
    modes(
        r#"type Box = { items: number[]; };
function main(): void {
  let box: Box = { items: [1] };
  const before = box;
  const result = box.items.push({ box = { items: [9, 8, 7] }; 2 });
  print(result);
  print(box.items.length);
  print(before.items.length);
  let grid = [[[1]]];
  const old = grid;
  const length = grid[{ print(10); 0 }][{ print(20); 0 }].push({
    print(30);
    grid[0] = [[9, 8, 7]];
    2
  });
  print(length);
  print(grid[0][0].length);
  print(old[0][0].length);
  let values = [1];
  print(values.push({ values = [9, 8, 7]; 2 }));
  print(values.length);
}
"#,
        b"2.0\n3.0\n1.0\n10.0\n20.0\n30.0\n2.0\n3.0\n1.0\n2.0\n3.0\n",
    );
}

#[test]
fn push_does_not_reattach_after_index_replaces_root_or_leaf() {
    modes(
        r#"function main(): void {
  let grid = [[1]];
  print(grid[{ grid = [[9, 8, 7]]; 0 }].push(2));
  print(grid[0].length);
  const cube = [[[1]]];
  print(cube[0][{ cube[0][0] = [9, 8, 7]; 0 }].push(2));
  print(cube[0][0].length);
}
"#,
        b"2.0\n3.0\n2.0\n3.0\n",
    );
}

#[test]
fn nested_push_and_tail_value_statement_forms_agree() {
    modes(
        r#"type Box = { items: number[]; };
function append(): number {
  const local: Box = { items: [1] };
  const result = { let value = 2; local.items.push(value) };
  return result;
}
function main(): void {
  const box: Box = { items: [1] };
  print(append());
  print(box.items.length);
  print(box.items.push(box.items.push(5)));
  print(box.items.length);
  print(box.items[1]);
  box.items.push(7);
  print(box.items.length);
  const fresh = push(box.items, 8);
  print(fresh.length);
  print(box.items.length);
}
"#,
        b"2.0\n1.0\n2.0\n2.0\n5.0\n3.0\n4.0\n3.0\n",
    );
}

#[test]
fn managed_element_push_loops_balance_ownership() {
    modes(
        r#"type Box = { items: string[]; };
type Holder = { boxes: Box[]; };
function main(): void {
  let i: u32 = 0;
  while (i < 100) {
    let root: Holder = { boxes: [{ items: ["a" + "!"] }] };
    const alias = root;
    const text = "b" + "!";
    root.boxes[0].items.push(text);
    root.boxes[0].items.push("c" + "!");
    assert(root.boxes[0].items.length == 3);
    assert(alias.boxes[0].items.length == 1);
    const n = root.boxes[0].items.push({ root = { boxes: [{ items: ["new" + "!"] }] }; "d" + "!" });
    assert(n == 4);
    assert(root.boxes[0].items.length == 1);
    const arrays = [["x" + "!"]];
    arrays[0].push(arrays[0][0]);
    const boxes: Box[][] = [[{ items: ["z" + "!"] }]];
    boxes[0].push({ items: [text] });
    i += 1;
  }
  print("ok");
}
"#,
        b"ok\n",
    );
}

#[test]
fn push_rejects_captures_non_lvalues_wrong_types_and_arity() {
    for (source, needle) in [
        ("type Box = { items: number[]; }; function main(): void { const box: Box = { items: [1] }; const f = () => box.items.push(2); print(f()); }", "closure captures are immutable snapshots"),
        ("function main(): void { const grid = [[1]]; const f = () => grid[0].push(2); print(f()); }", "closure captures are immutable snapshots"),
        ("function main(): void { print([1].push(2)); }", "non-assignable"),
        ("function main(): void { const grid = [[1]]; grid[0].push(\"bad\"); }", "pushed value"),
        ("function main(): void { const grid = [[1]]; grid[0].push(); }", "exactly 1"),
        ("function append(grid: number[][]): void { grid[0].push(2); } function main(): void {}", "readonly array"),
        ("function main(): void { const grid = [[1]]; const result: number[] = grid[0].push(2); }", "float"),
        ("type Box = { items: number[]; }; function main(): void { const box: Box = { items: [1] }; const result: number[] = box.items.push(2); }", "float"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reject.tb");
        std::fs::write(&path, source).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_turbolang")).args(["--edition", "2027", "check"]).arg(path).output().unwrap();
        assert!(!out.status.success(), "accepted {source}");
        assert!(String::from_utf8_lossy(&out.stderr).contains(needle), "missing {needle}: {}", String::from_utf8_lossy(&out.stderr));
    }
}

#[test]
fn direct_push_keeps_amortized_growth_and_nested_copy_cost_is_explicit() {
    if !turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
        return;
    }
    modes_with_profile(
        r#"
function main(): void {
  const values: number[] = [];
  let i: u32 = 0;
  while (i < 64) { values.push(i as number); i += 1; }
  print(values.length);
}
"#,
        b"64.0\n",
        |p| {
            assert!(
                p["allocations"].as_u64().unwrap() < 10,
                "direct unique growth lost capacity fast path: {p}"
            );
            eprintln!("direct unique 64 pushes: {} allocations", p["allocations"]);
        },
    );
    for alias in ["", "const alias = box;"] {
        let alias_check = if alias.is_empty() {
            ""
        } else {
            "assert(alias.items.length == 0);"
        };
        let source = format!(
            r#"
type Box = {{ items: number[]; }};
function main(): void {{
  const box: Box = {{ items: [] }};
  {alias}
  let i: u32 = 0;
  while (i < 64) {{ box.items.push(i as number); i += 1; }}
  {alias_check}
  print(box.items.length);
}}
"#
        );
        modes_with_profile(&source, b"64.0\n", |p| {
            // Nested pins deliberately force leaf/ancestor copies for now.
            // Keep that cost visible instead of claiming nested zero-copy.
            assert!(p["allocations"].as_u64().unwrap() >= 64, "{p}");
            eprintln!(
                "nested 64 pushes ({alias:?}): {} allocations",
                p["allocations"]
            );
        });
    }
}

#[test]
fn functional_push_keeps_borrowed_values_and_owned_temporaries_balanced() {
    modes(
        r#"
type Box = { items: string[]; };
function main(): void {
  let values = ["a" + "!"];
  values.push("b" + "!");
  const fresh = push(values, "c" + "!");
  print(values.length);
  print(fresh.length);
  const result = push(values, { values = ["replacement" + "!"]; "d" + "!" });
  print(result.length);
  print(values.length);
  const temporary = push(["t" + "!"], "u" + "!");
  print(temporary.length);
  const box: Box = { items: ["x" + "!"] };
  push(box.items, "y" + "!");
  print(box.items.length);
  let explicit = [1];
  explicit = push(explicit, { explicit = [9, 8, 7]; 2 });
  print(explicit.length);
}
"#,
        b"2.0\n3.0\n3.0\n1.0\n2.0\n1.0\n2.0\n",
    );
}

#[test]
fn legacy_statement_push_and_explicit_selfassignment_keep_amortized_growth() {
    for size in [64, 32768] {
        for append in [
            "bytes.push(((i * 17 + 23) % 256) as u8)",
            "bytes = push(bytes, ((i * 17 + 23) % 256) as u8)",
        ] {
            let source = format!(
                r#"
fn main() {{
    let mut bytes: [u8] = []
    let mut i = 0
    while i < {size} {{
        {append}
        i += 1
    }}
    let mut checksum: i64 = 0
    i = 0
    while i < {size} {{ checksum += bytes[i] as i64; i += 1 }}
    print(checksum)
    print(bytes[0] as i64)
    print(bytes[{size} - 1] as i64)
}}
"#
            );
            let checksum: i64 = (0..size).map(|i| (i * 17 + 23) % 256).sum();
            let expected = format!("{checksum}\n23\n{}\n", ((size - 1) * 17 + 23) % 256);
            modes_edition_with_profile(&source, "2026", expected.as_bytes(), |p| {
                assert!(
                    p["allocations"].as_u64().unwrap() < 20,
                    "legacy unique growth lost capacity fast path: {p}"
                );
                eprintln!(
                    "legacy {size} elements ({append}): {} allocations",
                    p["allocations"]
                );
            });
        }
    }
}

#[test]
fn formatter_preserves_receiver_push_syntax_and_result_contract() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("format.tb");
    std::fs::write(&path, "function main(): void { const grid = [[1]]; const n = grid[0].push(2); print(n); print(grid[0].length); }").unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    success(
        &Command::new(compiler)
            .args(["--edition", "2027", "fmt"])
            .arg(&path)
            .output()
            .unwrap(),
    );
    let formatted = std::fs::read_to_string(&path).unwrap();
    assert!(formatted.contains("grid[0].push(2)"), "{formatted}");
    assert!(!formatted.contains("ArrayPush"));
    success(
        &Command::new(compiler)
            .args(["--edition", "2027", "fmt", "--check"])
            .arg(&path)
            .output()
            .unwrap(),
    );
    modes(&formatted, b"2.0\n2.0\n");
}
