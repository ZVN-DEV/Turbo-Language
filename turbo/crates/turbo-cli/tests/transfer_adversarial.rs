use std::process::{Command, Output};

fn success(out: &Output) {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn native(source: &str, expected: &[u8], counts: Option<(u64, u64, u64)>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("handoff.tb");
    let binary = dir.path().join("handoff.exe");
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
            assert_eq!(p["live_data_bytes"], 0, "{p}");
            assert_eq!(p["allocations"], p["heap_frees"], "{p}");
            if let Some((allocations, retains, releases)) = counts {
                assert_eq!(p["allocations"], allocations, "{p}");
                assert_eq!(p["retain_calls"], retains, "{p}");
                assert_eq!(p["release_calls"], releases, "{p}");
            }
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
fn transfer_chains_and_same_name_shadows_have_one_live_owner_reference() {
    native(
        r#"function main(): void {
  const original = buffer(64);
  const next = original.transfer();
  const next = next.transfer();
  { const edit = next.viewMut(); edit[63] = 42 as u8; }
  const scan = next.view();
  print(scan[63] as i64);
}
"#,
        b"42\n",
        Some((1, 0, 1)),
    );
}

#[test]
fn transfer_preserves_existing_aliases_and_ordinary_assignment_still_copies() {
    native(
        r#"function main(): void {
  const source = buffer(4);
  const snapshot = source;
  const next = source.transfer();
  { const edit = next.viewMut(); edit[0] = 7 as u8; }
  const current = next.view();
  const old = snapshot.view();
  print(current[0] as i64);
  print(old[0] as i64);
}
"#,
        b"7\n0\n",
        Some((2, 1, 3)),
    );
    native(
        r#"function main(): void {
  const source = buffer(4);
  const next = source;
  { const edit = next.viewMut(); edit[0] = 7 as u8; }
  const current = next.view();
  const old = source.view();
  print(current[0] as i64);
  print(old[0] as i64);
}
"#,
        b"7\n0\n",
        Some((2, 1, 3)),
    );
}

#[test]
fn local_transfer_exits_drop_whichever_binding_is_live_at_that_point() {
    native(
        r#"function work(flag: boolean): number {
  const source = buffer(4);
  if (flag) { return 3; }
  const next = source.transfer();
  assert(next.length == 4);
  return 4;
}
function main(): void {
  print(work(true));
  print(work(false));
  let i = 0;
  while (i < 32) {
    const source = buffer(4);
    if (i % 3 == 0) { i += 1; continue; }
    const next = source.transfer();
    assert(next.length == 4);
    if (i % 3 == 1) { i += 1; continue; }
    i += 1;
  }
}
"#,
        b"3.0\n4.0\n",
        Some((34, 0, 34)),
    );
}

#[test]
fn transfer_rejects_unavailable_borrowed_or_unqualified_source_paths() {
    for (name, source, code) in [
        ("read-moved", "function main(): void { const b = buffer(4); const next = b.transfer(); print(b.length); print(next.length); }", "E0533"),
        ("index-moved", "function main(): void { const b = buffer(4); const next = b.transfer(); print(b[0]); print(next.length); }", "E0533"),
        ("write-moved", "function main(): void { const b = buffer(4); const next = b.transfer(); b[0] = 2 as u8; print(next.length); }", "E0533"),
        ("view-moved", "function main(): void { const b = buffer(4); const next = b.transfer(); const v = b.view(); print(v.length); print(next.length); }", "E0533"),
        ("mutable-view-moved", "function main(): void { const b = buffer(4); const next = b.transfer(); const v = b.viewMut(); print(v.length); print(next.length); }", "E0533"),
        ("transfer-moved", "function main(): void { const b = buffer(4); const next = b.transfer(); const again = b.transfer(); print(next.length); print(again.length); }", "E0533"),
        ("reinitialize", "function main(): void { let b = buffer(4); const next = b.transfer(); b = buffer(8); print(next.length); }", "E0533"),
        ("shared-borrow", "function main(): void { const b = buffer(4); const v = b.view(); const next = b.transfer(); print(v.length); print(next.length); }", "E0532"),
        ("exclusive-borrow", "function main(): void { const b = buffer(4); const v = b.viewMut(); const next = b.transfer(); print(v.length); print(next.length); }", "E0532"),
        ("outer-block", "function main(): void { const b = buffer(4); { const next = b.transfer(); print(next.length); } }", "E0533"),
        ("outer-branch", "function main(): void { const b = buffer(4); if (true) { const next = b.transfer(); print(next.length); } }", "E0533"),
        ("outer-loop", "function main(): void { const b = buffer(4); let i = 0; while (i < 1) { const next = b.transfer(); print(next.length); i += 1; } }", "E0533"),
        ("readonly-param", "function f(b: Buffer<u8>): void { const next = b.transfer(); print(next.length); } function main(): void {}", "E0533"),
        ("mutable-param", "function f(mut b: Buffer<u8>): void { const next = b.transfer(); print(next.length); } function main(): void {}", "E0533"),
        ("temporary", "function main(): void { const next = buffer(4).transfer(); print(next.length); }", "E0533"),
        ("return-expression", "function f(): Buffer<u8> { const b = buffer(4); return b.transfer(); } function main(): void {}", "E0533"),
        ("argument-expression", "function f(b: Buffer<u8>): void { print(b.length); } function main(): void { const b = buffer(4); f(b.transfer()); }", "E0533"),
        ("discard-expression", "function main(): void { const b = buffer(4); b.transfer(); }", "E0533"),
        ("defer-before", "function main(): void { const b = buffer(4); defer print(b.length); const next = b.transfer(); print(next.length); }", "E0533"),
        ("defer-after", "function main(): void { const b = buffer(4); const next = b.transfer(); defer print(next.length); }", "E0533"),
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
fn transferred_local_does_not_hide_an_unrelated_callable_namespace() {
    native(
        r#"function task(): number { return 7; }
function main(): void {
  const task = buffer(1);
  const next = task.transfer();
  print(task());
  print(next.length);
}
"#,
        b"7.0\n1.0\n",
        Some((1, 0, 1)),
    );
    native(
        r#"function main(): void {
  const print = buffer(1);
  const next = print.transfer();
  print(next.length);
}
"#,
        b"1.0\n",
        Some((1, 0, 1)),
    );
}
