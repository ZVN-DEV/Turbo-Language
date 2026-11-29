use std::process::{Command, Output};

fn success(out: &Output) {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn native(source: &str, expected: Result<&[u8], &str>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("view.tb");
    let binary = dir.path().join("view.exe");
    std::fs::write(&path, source).unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    success(
        &Command::new(compiler)
            .args(["--edition", "2027", "build"])
            .arg(&path)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap(),
    );
    let mut jit = Command::new(compiler);
    jit.args(["--edition", "2027", "run"]).arg(&path);
    for mut command in [jit, Command::new(binary)] {
        let out = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        match expected {
            Ok(stdout) => {
                success(&out);
                assert_eq!(out.stdout, stdout);
                if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let p: serde_json::Value = serde_json::from_str(
                        stderr.strip_prefix("TURBO_ALLOC_PROFILE ").unwrap().trim(),
                    )
                    .unwrap();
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
            Err(needle) => {
                assert_eq!(out.status.code(), Some(1), "{out:?}");
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains(needle),
                    "{out:?}"
                );
            }
        }
    }
}

#[test]
fn views_follow_binding_identity_not_spelling_or_allocation_aliases() {
    native(
        r#"function main(): void {
  const bytes = buffer(8);
  bytes[2] = 42 as u8;
  const owningAlias = bytes;
  {
    const all: View<u8> = bytes.view();
    const middle = all.view(2, 6);
    const empty = middle.view(4, 4);
    const alias = middle;
    assert(empty.length == 0);
    assert(alias[0] == 42 as u8);
    assert(alias[3] == 0 as u8);
    owningAlias[2] = 99 as u8;
    assert(owningAlias[2] == 99 as u8);
    assert(all[2] == 42 as u8);
    const bytes = buffer(2);
    bytes[0] = 17 as u8;
    bytes.reserve(64);
    assert(bytes[0] == 17 as u8);
    assert(all[2] == 42 as u8);
  }
  bytes.reserve(32);
  bytes[2] = 7 as u8;
  print(bytes[2] as i64);
}
"#,
        Ok(b"7\n"),
    );
}

#[test]
fn views_end_at_loop_scope_and_scalar_returns_do_not_escape() {
    native(
        r#"function scan(bytes: Buffer<u8>): u64 {
  const window = bytes.view();
  let total: u64 = 0;
  let i = 0;
  while (i < window.length) { total += window[i] as u64; i += 1; }
  return total;
}
function first(bytes: Buffer<u8>): u8 {
  const window = bytes.view();
  return window[0];
}
function main(): void {
  const bytes = buffer(4);
  bytes[0] = 3 as u8;
  bytes[3] = 9 as u8;
  let i = 0;
  while (i < 32) {
    { const window = bytes.view(); assert(window[0] == 3 as u8); }
    bytes.reserve(4);
    assert(scan(bytes) == 12 as u64);
    assert(first(bytes) == 3 as u8);
    i += 1;
  }
  print("ok");
}
"#,
        Ok(b"ok\n"),
    );
}

#[test]
fn view_is_not_a_reserved_free_function_or_unrelated_method() {
    native(
        r#"function view(bytes: Buffer<u8>): number { return bytes.length; }
function main(): void {
  const bytes = buffer(4);
  print(view(bytes));
  const window = bytes.view(1, 3);
  print(window.length);
}
"#,
        Ok(b"4.0\n2.0\n"),
    );
    native(
        r#"type Item = { value: number; };
function view(item: Item): number { return item.value; }
function main(): void { const item: Item = { value: 7 }; print(item.view()); }
"#,
        Ok(b"7.0\n"),
    );
}

#[test]
fn view_windows_and_indices_are_checked_against_live_window_not_capacity() {
    for operation in [
        "const window = bytes.view(-1, 2); print(window.length);",
        "const window = bytes.view(0.5, 2); print(window.length);",
        "const window = bytes.view(0.0 / 0.0, 2); print(window.length);",
        "const window = bytes.view(0, 1.0 / 0.0); print(window.length);",
        "const window = bytes.view(3, 2); print(window.length);",
        "const window = bytes.view(0, 5); print(window.length);",
        "const window = bytes.view(1, 3); const bad = window.view(0, 3); print(bad.length);",
        "const window = bytes.view(2, 2); print(window[0]);",
        "const window = bytes.view(1, 3); print(window[2]);",
        "const window = bytes.view(); print(window[-1]);",
        "const window = bytes.view(); print(window[0.5]);",
        "const window = bytes.view(); print(window[(-1 as u64)]);",
    ] {
        native(&format!("function main(): void {{ const bytes = buffer(4); bytes.reserve(64); {operation} }}"), Err("E0602"));
    }
}

#[test]
fn views_and_borrowed_owners_fail_closed_at_all_unqualified_boundaries() {
    for (name, source, code) in [
        ("owner-write", "function main(): void { const b = buffer(4); const v = b.view(); b[0] = 2 as u8; print(v.length); }", "E0532"),
        ("owner-reserve", "function main(): void { const b = buffer(4); const v = b.view(); b.reserve(0); print(v.length); }", "E0532"),
        ("owner-push", "function main(): void { const b = buffer(4); const v = b.view(); b.push(2 as u8); print(v.length); }", "E0532"),
        ("owner-rebind", "function main(): void { let b = buffer(4); const v = b.view(); b = buffer(2); print(v.length); }", "E0532"),
        ("owner-argument", "function size(b: Buffer<u8>): number { return b.length; } function main(): void { const b = buffer(4); const v = b.view(); print(size(b)); print(v.length); }", "E0532"),
        ("range-rebind", "function main(): void { let b = buffer(4); const v = b.view(0, { b = buffer(8); 4 }); print(v.length); }", "E0532"),
        ("range-reserve", "function main(): void { const b = buffer(4); const v = b.view({ b.reserve(64); 0 }, 4); print(v.length); }", "E0532"),
        ("index-mutation", "function main(): void { const b = buffer(4); const v = b.view(); print(v[{ b[0] = 2 as u8; 0 }]); }", "E0532"),
        ("shadow-loan", "function main(): void { const b = buffer(4); const other = buffer(2); const v = b.view(); const v = other.view(); b.push(1 as u8); print(v.length); }", "E0532"),
        ("mutable-view", "function main(): void { const b = buffer(4); let v = b.view(); print(v.length); }", "E0531"),
        ("view-write", "function main(): void { const b = buffer(4); const v = b.view(); v[0] = 2 as u8; }", "E0531"),
        ("view-reassign", "function main(): void { const b = buffer(4); const v = b.view(); v = b.view(); }", "E0531"),
        ("temporary-owner", "function main(): void { const v = buffer(4).view(); print(v.length); }", "E0531"),
        ("temporary-subview", "function main(): void { const b = buffer(4); const v = b.view().view(0, 1); print(v.length); }", "E0531"),
        ("block-escape", "function main(): void { const v = { const b = buffer(4); b.view() }; print(v.length); }", "E0531"),
        ("conditional-view", "function main(): void { const b = buffer(4); const v = b.view(); const chosen = if (true) { v } else { v }; print(chosen.length); }", "E0531"),
        ("return-view", "function bad(): View<u8> { const b = buffer(4); const v = b.view(); return v; } function main(): void {}", "E0531"),
        ("view-parameter", "function bad(v: View<u8>): void {} function main(): void {}", "E0531"),
        ("array-escape", "function main(): void { const b = buffer(4); const v = b.view(); const values = [v]; print(values.length); }", "E0531"),
        ("generic-enum", "type Box<T> { Value(T) } function main(): void { const b = buffer(4); const v = b.view(); const boxed = Box.Value(v); print(type_of(boxed)); }", "E0531"),
        ("generic-call", "function identity<T>(x: T): T { return x; } function main(): void { const b = buffer(4); const v = b.view(); const copy = identity(v); print(copy.length); }", "E0531"),
        ("closure-index", "function main(): void { const b = buffer(4); const v = b.view(); const f = () => v[0]; print(f()); }", "E0531"),
        ("closure-length", "function main(): void { const b = buffer(4); const v = b.view(); const f = () => v.length; print(f()); }", "E0531"),
        ("identity-cast", "function main(): void { const b = buffer(4); const v = b.view(); const copy = v as View<u8>; print(copy.length); }", "E0531"),
        ("sync-await", "function main(): void { const b = buffer(4); const v = b.view(); const copy = await v; print(copy.length); }", "E0531"),
        ("await-while-borrowed", "function main(): void { const b = buffer(4); const v = b.view(); print(await 2); print(v[0]); }", "E0531"),
        ("spawn-while-borrowed", "function work(): number { return 2; } function main(): void { const b = buffer(4); const v = b.view(); const task = spawn work(); print(v[0]); print(await task); }", "E0531"),
        ("closure-local-view", "function main(): void { const f: () => number = () => { const b = buffer(4); const v = b.view(); return v.length; }; print(f()); }", "E0531"),
        ("async-local-view", "async function main(): void { const b = buffer(4); const v = b.view(); print(v[0]); }", "E0531"),
        ("nominal-annotation", "type Box<T> = { value: T }; function main(): void { const box: Box<View<u8>> = { value: 1 }; print(box.value); }", "E0001"),
        ("defer-before", "function main(): void { const b = buffer(4); defer b.reserve(64); const v = b.view(); print(v.length); }", "E0531"),
        ("defer-after", "function main(): void { const b = buffer(4); const v = b.view(); defer print(v[0]); }", "E0531"),
        ("view-capacity", "function main(): void { const b = buffer(4); const v = b.view(); print(v.capacity); }", "E0531"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{name}.tb"));
        let binary = dir.path().join("rejected.exe");
        std::fs::write(&path, source).unwrap();
        for action in ["check", "run", "build"] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_turbolang"));
            command.args(["--edition", "2027", action]).arg(&path);
            if action == "build" { command.arg("-o").arg(&binary); }
            let out = command.output().unwrap();
            assert_eq!(out.status.code(), Some(1), "{name}/{action}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains(code), "{name}/{action}: {out:?}");
            assert!(!binary.exists());
        }
    }
}

#[test]
fn legacy_view_and_buffer_nominal_names_keep_their_original_meaning() {
    for (source, expected) in [
        ("struct View { value: i64 } struct Buffer { value: i64 } fn add(v: View, b: Buffer) -> i64 { v.value + b.value } fn main() { print(add(View { value: 7 }, Buffer { value: 8 })) }", b"15\n".as_slice()),
        ("struct View<T> { value: T } struct Buffer<T> { value: T } fn main() { let v: View<i64> = View { value: 9 } let b: Buffer<i64> = Buffer { value: 10 } print(v.value) print(b.value) }", b"9\n10\n".as_slice()),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy-names.tb");
        let binary = dir.path().join("legacy-names.exe");
        std::fs::write(&path, source).unwrap();
        let compiler = env!("CARGO_BIN_EXE_turbolang");
        success(&Command::new(compiler).arg("check").arg(&path).output().unwrap());
        success(&Command::new(compiler).arg("build").arg(&path).arg("-o").arg(&binary).output().unwrap());
        let mut jit = Command::new(compiler);
        jit.arg("run").arg(&path);
        for mut command in [jit, Command::new(binary)] {
            let out = command.env_remove("TURBO_ALLOC_PROFILE").output().unwrap();
            success(&out);
            assert_eq!(out.stdout, expected);
        }
    }
}
