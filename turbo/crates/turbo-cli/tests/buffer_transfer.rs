use std::process::{Command, Output};

fn success(out: &Output) {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn native(source: &str, expected: &[u8], exact: Option<(u64, u64, u64)>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transfer.tb");
    let binary = dir.path().join("transfer.exe");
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
        success(&out);
        assert_eq!(out.stdout, expected);
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let p: serde_json::Value =
                serde_json::from_str(stderr.strip_prefix("TURBO_ALLOC_PROFILE ").unwrap().trim())
                    .unwrap();
            assert_eq!(p["valid"], true, "{p}");
            assert_eq!(p["errors"], 0, "{p}");
            assert_eq!(p["unknown_frees"], 0, "{p}");
            assert_eq!(p["live_allocations"], 0, "{p}");
            assert_eq!(p["allocations"], p["heap_frees"], "{p}");
            if let Some((allocations, retains, releases)) = exact {
                assert_eq!(p["allocations"], allocations, "{p}");
                assert_eq!(p["retain_calls"], retains, "{p}");
                assert_eq!(p["release_calls"], releases, "{p}");
            }
        }
    }
}

#[test]
fn transfer_chain_hands_off_one_reference_without_rc_or_copy() {
    native(
        r#"function main(): void {
  const source = buffer(16);
  const middle: Buffer<u8> = source.transfer();
  const target = middle.transfer();
  { const edit = target.viewMut(); edit[0] = 17 as u8; }
  const view = target.view();
  print(view[0] as i64);
}"#,
        b"17\n",
        Some((1, 0, 1)),
    );
}

#[test]
fn transfer_preserves_existing_cow_aliases_and_plain_assignment() {
    native(
        r#"function main(): void {
  const source = buffer(4);
  const snapshot = source;
  const target = source.transfer();
  { const edit = target.viewMut(); edit[0] = 19 as u8; }
  const current = target.view();
  const old = snapshot.view();
  print(current[0] as i64);
  print(old[0] as i64);
}"#,
        b"19\n0\n",
        Some((2, 1, 3)),
    );
    native(
        "function main(): void { const a = buffer(4); const b = a; print(b.length); }",
        b"4.0\n",
        Some((1, 1, 2)),
    );
}

#[test]
fn local_transfer_exits_shadowing_and_ordinary_function_boundaries_balance() {
    native(
        r#"function identity(bytes: Buffer<u8>): Buffer<u8> { return bytes; }
function choose(flag: boolean): number {
  const original = buffer(4);
  if (flag) { return original.length; }
  const target = original.transfer();
  if (!flag) { return target.length; }
  return 0;
}
function first(): Buffer<u8> {
  const a = buffer(2);
  const b = a.transfer();
  return b;
}
function main(): void {
  const source = buffer(3);
  const target = source.transfer();
  const source = buffer(5);
  assert(source.length == 5);
  const returned = identity(target);
  assert(returned.length == 3);
  const fresh = buffer(1);
  let live = fresh.transfer();
  live = buffer(2);
  assert(live.length == 2);
  assert(first().length == 2);
  assert(choose(true) == 4);
  assert(choose(false) == 4);
  let i = 0;
  while (i < 8) {
    const local = buffer(8);
    i += 1;
    if (i == 1) { continue; }
    const moved = local.transfer();
    assert(moved.length == 8);
    if (i == 2) { continue; }
    if (i == 4) { break; }
  }
  let j = 0;
  while (j < 8) {
    const local = buffer(1);
    j += 1;
    if (j == 2) { break; }
    const moved = local.transfer();
    assert(moved.length == 1);
  }
  if (true) { const local = buffer(7); const moved = local.transfer(); assert(moved.length == 7); }
  print("ok");
}"#,
        b"ok\n",
        None,
    );
}

#[test]
fn transfer_formatter_keeps_method_syntax() {
    let source = "function main(): void { const bytes = buffer(4); const target: Buffer<u8> = bytes.transfer(); print(target.length); }";
    let formatted =
        turbo_formatter::format_source_with_edition(source, turbo_ast::Edition::TypeScript2027);
    assert!(formatted.contains("bytes.transfer()"), "{formatted}");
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
fn transfer_intrinsic_preserves_free_calls_and_unrelated_methods() {
    native(
        r#"function transfer(bytes: Buffer<u8>): number { return bytes.length; }
function main(): void {
  const source = buffer(3);
  print(transfer(source));
  assert(source.length == 3);
  const target = source.transfer();
  {
    const transfer: (number) => number = (n: number) => n + 2;
    print((3).transfer());
    const local = buffer(2);
    const moved = local.transfer();
    assert(moved.length == 2);
  }
  print(target.length);
}"#,
        b"3.0\n5.0\n3.0\n",
        None,
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy-transfer.tb");
    std::fs::write(&path, "struct Buffer { value: i64 } fn transfer(b: Buffer) -> i64 { b.value + 1 } fn main() { let b = Buffer { value: 7 } print(b.transfer()) }").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_turbolang"))
        .args(["run"])
        .arg(path)
        .env_remove("TURBO_ALLOC_PROFILE")
        .output()
        .unwrap();
    success(&out);
    assert_eq!(out.stdout, b"8\n");
}

#[test]
fn transfer_remaining_contexts_fail_without_poisoning_an_invalid_source() {
    for source in [
        "function main(): void { const b = buffer(1); const m = b.transfer(0); }",
        "function main(): void { const b = buffer(1); const m = b.transfer().transfer(); }",
        "function main(): void { const b = buffer(1); const m = [b.transfer()]; }",
        "function main(): void { const b = buffer(1); const m = b.transfer() as Buffer<u8>; }",
        "function identity<T>(v: T): T { return v; } function main(): void { const b = buffer(1); const m = identity(b.transfer()); }",
        "function main(): void { const f = () => { const b = buffer(1); const m = b.transfer(); return m.length; }; }",
        "async function main(): void { const b = buffer(1); const m = b.transfer(); }",
        "function main(): void { const b = buffer(1); const method = b.transfer; }",
        "function main(): void { let b = buffer(1); const m = b.transfer(); b += 1; }",
        "function main(): void { let b = buffer(1); const m = b.transfer(); b++; }",
    ] {
        let checked = check(source);
        assert!(checked.errors.iter().any(|error| error.code == turbo_ast::ErrorCode::E0533), "{source}: {:?}", checked.errors);
    }
    let checked = check("function main(): void { const b = buffer(1); { const invalid = b.transfer(); } print(b.length); }");
    assert_eq!(checked.errors.len(), 1, "{:?}", checked.errors);
    assert!(!checked.errors[0].message.contains("unavailable"));
}

fn check(source: &str) -> turbo_sema::SemaResult {
    let (tokens, errors) = turbo_lexer::tokenize(source);
    assert!(errors.is_empty());
    let (module, errors) =
        turbo_parser::parse_with_edition(tokens, turbo_ast::Edition::TypeScript2027);
    assert!(errors.is_empty(), "{source}: {errors:?}");
    turbo_sema::prepare(&module, false).1
}
