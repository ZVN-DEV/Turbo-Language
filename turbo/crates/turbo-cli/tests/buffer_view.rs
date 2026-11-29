use std::process::{Command, Output};

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn native(source: &str, exact: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("view.tb");
    let binary = dir.path().join("view.exe");
    std::fs::write(&path, source).unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    success(
        &Command::new(compiler)
            .args(["--edition", "2027", "check"])
            .arg(&path)
            .output()
            .unwrap(),
    );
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
        let output = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        success(&output);
        assert_eq!(output.stdout, b"ok\n");
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let record = stderr
                .lines()
                .find_map(|l| l.strip_prefix("TURBO_ALLOC_PROFILE "))
                .unwrap();
            let p: serde_json::Value = serde_json::from_str(record).unwrap();
            assert_eq!(p["valid"], true, "{p}");
            assert_eq!(p["live_allocations"], 0, "{p}");
            assert_eq!(p["allocations"], p["heap_frees"], "{p}");
            if exact {
                assert_eq!(p["allocations"], 1, "{p}");
                assert_eq!(p["heap_frees"], 1, "{p}");
                assert_eq!(p["retain_calls"], 0, "{p}");
                assert_eq!(p["release_calls"], 1, "{p}");
            }
        }
    }
}

#[test]
fn lexical_views_scan_alias_subview_and_empty_without_rc() {
    native(
        r#"function main(): void {
  const bytes = buffer(128);
  const all: View<u8> = bytes.view();
  const window = all.view(1, 127);
  const alias = window;
  const empty = alias.view(126, 126);
  assert(empty.length == 0);
  let i = 0;
  while (i < alias.length) {
    const nested = alias.view(i, i + 1);
    const copy = nested;
    assert(copy[0] == 0 as u8);
    i += 1;
  }
  print("ok");
}"#,
        true,
    );
}

#[test]
fn lexical_views_scope_shadow_cow_parameter_and_loop_exits() {
    native(
        r#"function first(bytes: Buffer<u8>): u8 {
  const view = bytes.view();
  return view[0];
}
function main(): void {
  const bytes = buffer(2);
  bytes[0] = 7 as u8;
  let snapshot = bytes;
  {
    const view = bytes.view();
    snapshot[0] = 9 as u8;
    assert(view[0] == 7 as u8);
    const bytes = buffer(1);
    bytes[0] = 3 as u8;
    assert(view[0] == 7 as u8);
    const bytes = buffer(3);
    bytes.push(1 as u8);
    assert(view.length == 2);
  }
  bytes[0] = 5 as u8;
  assert(first(bytes) == 5 as u8);
  let i = 0;
  while (i < 10) {
    const local = buffer(1);
    const view = local.view();
    assert(view[0] == 0 as u8);
    i += 1;
    if (i == 2) { continue; }
    if (i == 4) { break; }
  }
  print("ok");
}"#,
        false,
    );
}

#[test]
fn unrelated_user_view_function_and_method_are_unchanged() {
    native(
        r#"function view(value: number): number { return value + 1; }
function fresh(): Buffer<u8> { return buffer(2); }
function main(): void {
  const value = 3;
  assert(view(value) == 4);
  assert(value.view() == 4);
  const bytes = fresh();
  const window = bytes.view();
  assert(window[0] == 0 as u8);
  {
    const view: (number) => number = (x: number) => x + 2;
    const nested = bytes.view();
    assert(nested.length == 2);
    assert(value.view() == 5);
    assert(view(value) == 5);
  }
  print("ok");
}"#,
        false,
    );
}

#[test]
fn view_bounds_are_checked_before_byte_addressing() {
    for expression in [
        "b.view(-1, 1)",
        "b.view(0.5, 1)",
        "b.view(2, 1)",
        "b.view(0, 5)",
        "v.view(0, 3)",
        "b.view(-1 as i8, 1)",
    ] {
        rejects_at_runtime(&format!("function main(): void {{ const b = buffer(4); const v = b.view(1, 3); const bad = {expression}; print(bad.length); }}"));
    }
    for index in ["v.length", "-1", "0.5", "-1 as i8", "(-1 as i64) as u64"] {
        rejects_at_runtime(&format!("function main(): void {{ const b = buffer(4); const v = b.view(1, 3); print(v[{index}]); }}"));
    }
}

fn rejects_at_runtime(source: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bounds.tb");
    let binary = dir.path().join("bounds.exe");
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
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("E0602"),
            "{source}: {output:?}"
        );
    }
}

#[test]
fn view_escapes_and_frozen_owner_operations_are_rejected() {
    for (body, code) in [
        ("b[0] = 1 as u8;", "E0532"),
        ("b.push(1 as u8);", "E0532"),
        ("b.reserve(16);", "E0532"),
        ("b = buffer(2);", "E0532"),
        ("const copy = b;", "E0532"),
        ("print(b);", "E0532"),
        ("print(v);", "E0531"),
        ("const values = [v];", "E0531"),
        ("const result = { v };", "E0531"),
        ("const result = if (true) { v } else { v };", "E0531"),
        ("const f = () => v[0];", "E0531"),
        ("const x = v as i64;", "E0531"),
        ("const x = await v[0];", "E0531"),
        ("defer print(1);", "E0531"),
        ("const nested = b.view(0, { b.reserve(8); 1 });", "E0532"),
    ] {
        let source =
            format!("function main(): void {{ let b = buffer(4); const v = b.view(); {body} }}");
        rejected(&source, code);
    }
    for source in [
        "function main(): void { const b = buffer(4); let v = b.view(); }",
        "function main(): void { const b = buffer(4); const v = b.view(0); }",
        "function main(): void { const b = buffer(4); const v = b.view(0, 1, 2); }",
        "function main(): void { const v = buffer(4).view(); }",
        "function main(): void { const b = buffer(4); const x = b.view()[0]; }",
        "function main(): void { const b = buffer(4); defer print(1); const v = b.view(); }",
        "function main(): void { const b = buffer(4); const v = b.view(); const n = await v.length; }",
        "async function work(): void { const b = buffer(4); const v = b.view(); } function main(): void {}",
        "function bad(v: View<u8>): void {} function main(): void {}",
        "function bad(): View<u8> { const b = buffer(4); return b.view(); } function main(): void {}",
    ] { rejected(source, "E0531"); }
}

fn rejected(source: &str, needle: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rejected.tb");
    let artifact = dir.path().join("rejected.exe");
    std::fs::write(&path, source).unwrap();
    for action in ["check", "run", "build"] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_turbolang"));
        command.args(["--edition", "2027", action]).arg(&path);
        if action == "build" {
            command.arg("-o").arg(&artifact);
        }
        let output = command.output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(1),
            "{source}/{action}: {output:?}"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(needle),
            "{source}/{action}: {output:?}"
        );
        assert!(!artifact.exists());
    }
}

#[test]
fn view_formatter_roundtrips_structural_type_and_method_syntax() {
    let source = "function main(): void { const bytes = buffer(4); const window: View<u8> = bytes.view(1, 4); print(window[0]); }";
    let formatted =
        turbo_formatter::format_source_with_edition(source, turbo_ast::Edition::TypeScript2027);
    assert!(formatted.contains("View<u8>"), "{formatted}");
    assert!(formatted.contains("bytes.view(1, 4)"), "{formatted}");
    assert_eq!(
        formatted,
        turbo_formatter::format_source_with_edition(&formatted, turbo_ast::Edition::TypeScript2027)
    );
    let (tokens, errors) = turbo_lexer::tokenize(&formatted);
    assert!(errors.is_empty());
    let (module, errors) =
        turbo_parser::parse_with_edition(tokens, turbo_ast::Edition::TypeScript2027);
    assert!(errors.is_empty(), "{errors:?}");
    let (_, sema) = turbo_sema::prepare(&module, false);
    assert!(sema.errors.is_empty(), "{:?}", sema.errors);
    let (tokens, _) = turbo_lexer::tokenize("fn f(v: View<u8>) {} fn main() {}");
    let (legacy, errors) = turbo_parser::parse(tokens);
    assert!(
        errors.is_empty(),
        "legacy nominal type syntax remains valid"
    );
    let (_, checked) = turbo_sema::prepare(&legacy, false);
    assert!(
        checked.errors.iter().any(|e| e.message.contains("View")),
        "legacy has no builtin View type: {:?}",
        checked.errors
    );
}
