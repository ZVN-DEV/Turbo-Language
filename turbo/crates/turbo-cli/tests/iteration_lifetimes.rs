use std::process::{Command, Output};

fn success(out: &Output) {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn native(source: &str, expected: &[u8]) {
    native_in("2027", source, expected);
}

fn native_in(edition: &str, source: &str, expected: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("iteration.tb");
    let binary = dir.path().join("iteration.exe");
    std::fs::write(&path, source).unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    success(
        &Command::new(compiler)
            .args(["--edition", edition, "build"])
            .arg(&path)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap(),
    );
    let mut jit = Command::new(compiler);
    jit.args(["--edition", edition, "run"]).arg(&path);
    for mut command in [jit, Command::new(binary)] {
        let out = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        success(&out);
        assert_eq!(out.stdout, expected);
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let record = stderr.strip_prefix("TURBO_ALLOC_PROFILE ").unwrap();
            let p: serde_json::Value = serde_json::from_str(record.trim()).unwrap();
            assert_eq!(p["valid"], true, "{p}");
            assert_eq!(p["errors"], 0, "{p}");
            assert_eq!(p["unknown_frees"], 0, "{p}");
            assert_eq!(p["live_allocations"], 0, "{p}");
            assert_eq!(p["live_data_bytes"], 0, "{p}");
            assert_eq!(p["allocations"], p["heap_frees"], "{p}");
        } else {
            assert!(
                out.stderr.is_empty(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

#[test]
fn temporary_iterables_release_after_fallthrough_break_and_continue() {
    native(
        r#"function main(): void {
  let round = 0;
  let total = 0;
  while (round < 32) {
    for (const value of [1, 2, 3]) {
      if (value == 2) { continue; }
      total += value;
      if (value == 3) { break; }
    }
    for (const word of ["a" + "!", "b" + "!"]) { assert(word == "a!" || word == "b!"); }
    round += 1;
  }
  print(total);
}

"#,
        b"128.0\n",
    );
}

#[test]
fn array_iteration_keeps_original_receiver_alive_across_rebinding() {
    native(
        r#"function main(): void {
  let values = ["first" + "!", "second" + "!"];
  for (const word of values) {
    print(word);
    values = ["replacement" + "!"];
  }
  print(values[0]);
}

"#,
        b"first!\nsecond!\nreplacement!\n",
    );
}

#[test]
fn packed_buffers_are_not_read_as_slot_array_iterables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("packed.tb");
    std::fs::write(&path, "function main(): void { const bytes = buffer(1); for (const value of bytes) { print(value); } }").unwrap();
    for action in ["check", "run", "build"] {
        let out = Command::new(env!("CARGO_BIN_EXE_turbolang"))
            .args(["--edition", "2027", action])
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("array, range, or string"),
            "{out:?}"
        );
    }
}

#[test]
fn managed_loop_elements_and_returns_have_independent_ownership() {
    native(
        r#"type Box = { text: string; };
function choose(): string {
  for (const word of ["chosen" + "!"]) { return word; }
  return "none";
}
function project(): string {
  for (const box of [Box { text: "projected" + "!" }]) { return box.text; }
  return "none";
}
function main(): void {
  let round = 0;
  while (round < 32) {
    assert(choose() == "chosen!");
    assert(project() == "projected!");
    const boxes: Box[] = [{ text: "original" + "!" }];
    for (const box of boxes) {
      box.text = "changed" + "!";
      assert(box.text == "changed!");
    }
    assert(boxes[0].text == "original!");
    round += 1;
  }
  print("ok");
}
"#,
        b"ok\n",
    );
}

#[test]
fn conditional_assignment_keeps_a_selected_scalar_after_iteration() {
    native(
        r#"function main(): void {
  let saved = "old" + "!";
  for (const scalar of "犬猫鳥") {
    if (scalar === "犬") { saved = scalar; } else { saved = saved; }
  }
  print(saved);
}
"#,
        "犬\n".as_bytes(),
    );
}

#[test]
fn strings_projected_from_temporaries_outlive_their_containers() {
    native(
        r#"type Label = { text: string; };
function label(): Label { return { text: "b" + "猫" }; }
function main(): void {
  const text = "a犬,unused";
  let saved = "";
  for (const scalar of text.split(",")[0]) { saved = scalar; }
  print(saved);
  for (const scalar of label().text) { print(scalar); }
  const nested = [label()][0].text;
  print(nested);
  print([17, 42][1]);
}
"#,
        "犬\nb\n猫\nb猫\n42.0\n".as_bytes(),
    );
}

#[test]
fn returning_from_an_index_drops_its_temporary_array() {
    native_in(
        "2026",
        r#"fn index(fail: bool) -> i64 ! str {
    if fail { err("no index") } else { ok(1) }
}
fn select(fail: bool) -> str ! str {
    let word = ["a" + "!", "b" + "!"][index(fail)?]
    ok(word)
}
fn early(fail: bool) -> str {
    ["a" + "!", "b" + "!"][{ if fail { return "early" } 0 }]
}
fn main() {
    match select(true) { ok(v) => print(v) err(e) => print(e) }
    match select(false) { ok(v) => print(v) err(e) => print(e) }
    print(early(true))
    print(early(false))
}
"#,
        b"no index\nb!\nearly\na!\n",
    );
}

#[test]
fn nested_iteration_exits_unwind_only_crossed_owners() {
    native(
        r#"function choose(): string {
  for (const row of [["chosen" + "!"], ["unused" + "!"]]) {
    for (const word of row) { return word; }
  }
  return "none";
}
function main(): void {
  let round = 0;
  while (round < 32) {
    assert(choose() == "chosen!");
    for (const word of ["first" + "!", "second" + "!"]) {
      let i = 0;
      while (i < 2) { i += 1; break; }
      assert(word == "first!" || word == "second!");
      for (const inner of ["inner" + "!"]) { assert(inner == "inner!"); break; }
      assert(word == "first!" || word == "second!");
      continue;
    }
    round += 1;
  }
  print("ok");
}
"#,
        b"ok\n",
    );
}

#[test]
fn iteration_uses_the_declared_narrow_scalar_representation() {
    native(
        r#"function take(value: u8): u8 { return value; }
function main(): void {
  const bytes: u8[] = [255 as u8, 128 as u8];
  for (const byte of bytes) { print(take(byte) as i64); }
  const signed: i16[] = [-1 as i16, 32767 as i16];
  for (const value of signed) { print(value as i64); }
  for (const flag of [true, false]) { print(flag); }
}
"#,
        b"255\n128\n-1\n32767\ntrue\nfalse\n",
    );
}

#[test]
fn transparent_cast_and_sync_await_preserve_iterable_ownership() {
    native(
        r#"function makeArray(): number[] { return [5, 6]; }
function makeString(): string { return "owned" + "!"; }
function joined(): string {
  const task = spawn makeString();
  return await task;
}
function main(): void {
  const xs = [1, 2];
  let total = 0;
  for (const x of await xs) { total += x; }
  for (const x of xs as number[]) { total += x; }
  for (const x of await [3, 4]) { total += x; }
  for (const x of [3, 4] as number[]) { total += x; }
  for (const x of await spawn makeArray()) { total += x; }
  const alias = await xs;
  assert(alias[1] == 2);
  const text = joined();
  assert(text == "owned!");
  assert(xs[0] == 1);
  assert(xs.length == 2);
  print(total);
}
"#,
        b"31.0\n",
    );
}
