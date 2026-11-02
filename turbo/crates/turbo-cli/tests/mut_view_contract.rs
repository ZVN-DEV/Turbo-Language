use std::process::Command;

fn native(source: &str, edition: &str, stdout: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("contract.tb");
    let binary = dir.path().join("contract.exe");
    std::fs::write(&path, source).unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    let built = Command::new(compiler)
        .args(["--edition", edition, "build"])
        .arg(&path)
        .arg("-o")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let mut jit = Command::new(compiler);
    jit.args(["--edition", edition, "run"]).arg(path);
    for mut command in [jit, Command::new(binary)] {
        let output = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, stdout);
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let record = stderr
                .lines()
                .find_map(|line| line.strip_prefix("TURBO_ALLOC_PROFILE "))
                .unwrap();
            let profile: serde_json::Value = serde_json::from_str(record).unwrap();
            assert_eq!(profile["valid"], true, "{profile}");
            assert_eq!(profile["live_allocations"], 0, "{profile}");
            assert_eq!(profile["allocations"], profile["heap_frees"], "{profile}");
        }
    }
}

#[test]
fn mutable_view_structural_type_roundtrips_and_checks() {
    let source = "function main(): void { const bytes = buffer(4); const edit: MutView<u8> = bytes.viewMut(0, bytes.length); edit[0] = 7 as u8; print(edit[0]); }";
    let formatted =
        turbo_formatter::format_source_with_edition(source, turbo_ast::Edition::TypeScript2027);
    assert!(formatted.contains("MutView<u8>"));
    assert_eq!(
        formatted,
        turbo_formatter::format_source_with_edition(&formatted, turbo_ast::Edition::TypeScript2027)
    );
    let (tokens, errors) = turbo_lexer::tokenize(&formatted);
    assert!(errors.is_empty());
    let (module, errors) =
        turbo_parser::parse_with_edition(tokens, turbo_ast::Edition::TypeScript2027);
    assert!(errors.is_empty(), "{errors:?}");
    let (_, checked) = turbo_sema::prepare(&module, false);
    assert!(checked.errors.is_empty(), "{:?}", checked.errors);
}

#[test]
fn mutable_capability_does_not_reserve_free_functions_or_unrelated_methods() {
    let source = "function viewMut(n: number): number { return n + 1; } function main(): void { const n = 7; print(viewMut(n)); print(n.viewMut()); const bytes = buffer(1); const edit = bytes.viewMut(); edit[0] = 9 as u8; print(edit[0] as i64); }";
    native(source, "2027", b"8.0\n8.0\n9\n");
}

#[test]
fn mutable_views_cross_only_scalar_return_and_loop_exit_boundaries() {
    native(
        r#"function first(flag: boolean): u8 {
  const b = buffer(2);
  { const w = b.viewMut(); w[0] = 7 as u8; if (flag) { return w[0]; } }
  return b[0];
}
function main(): void {
  const b = buffer(4);
  {
    const w = b.viewMut({ const b = buffer(8); b.length - 8 }, 4);
    w[0] = 11 as u8;
    const empty = buffer(0);
    const zero = empty.viewMut();
    assert(zero.length == 0);
    const w = buffer(1);
    w[0] = 99 as u8;
  }
  assert(b[0] == 11 as u8);
  let i = 0;
  while (i < 10) {
    const local = buffer(4);
    const w = local.viewMut(1, 3);
    w[0] = i as u8;
    i += 1;
    if (i == 2) { continue; }
    if (i == 4) { break; }
  }
  assert(first(true) == 7 as u8);
  assert(first(false) == 7 as u8);
  print("ok");
}"#,
        "2027",
        b"ok\n",
    );
}

#[test]
fn mutable_views_fail_closed_at_all_remaining_escape_boundaries() {
    for source in [
        "function main(): void { const b = buffer(4); const v = b.viewMut(); const values = [v]; }",
        "function main(): void { const b = buffer(4); const v = b.viewMut(); const result = { v }; }",
        "function main(): void { const b = buffer(4); const v = b.viewMut(); const result = if (true) { v } else { v }; }",
        "function main(): void { const b = buffer(4); const v = b.viewMut(); const copy = v as MutView<u8>; }",
        "function bad(): MutView<u8> { const b = buffer(4); return b.viewMut(); } function main(): void {}",
        "function identity<T>(v: T): T { return v; } function main(): void { const b = buffer(4); const v = b.viewMut(); const copy = identity(v); }",
        "type Box<T> { Value(T) } function main(): void { const b = buffer(4); const v = b.viewMut(); const boxed = Box.Value(v); }",
        "function main(): void { const b = buffer(4); defer b.reserve(64); const v = b.viewMut(); }",
        "function main(): void { const b = buffer(4); const v = b.viewMut(); defer print(v[0]); }",
        "function main(): void { const b = buffer(4); const v = b.viewMut(); print(await 1); }",
        "function work(): number { return 1; } function main(): void { const b = buffer(4); const v = b.viewMut(); spawn work(); }",
        "async function main(): void { const b = buffer(4); const v = b.viewMut(); }",
        "function main(): void { const v = buffer(4).viewMut(); }",
        "function main(): void { const b = buffer(4); const v = b.viewMut()[0]; }",
    ] {
        let (tokens, errors) = turbo_lexer::tokenize(source);
        assert!(errors.is_empty());
        let (module, errors) = turbo_parser::parse_with_edition(tokens, turbo_ast::Edition::TypeScript2027);
        assert!(errors.is_empty(), "{source}: {errors:?}");
        let (_, checked) = turbo_sema::prepare(&module, false);
        assert!(checked.errors.iter().any(|error| error.code == turbo_ast::ErrorCode::E0531), "{source}: {:?}", checked.errors);
    }
}

#[test]
fn legacy_mut_view_remains_a_nominal_type() {
    native("struct MutView<T> { value: T } fn main() { let v: MutView<i64> = MutView { value: 9 } print(v.value) }", "2026", b"9\n");
}
