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
    let path = dir.path().join("exclusive.tb");
    let binary = dir.path().join("exclusive.exe");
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
            Err(code) => {
                assert_eq!(out.status.code(), Some(1), "{out:?}");
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains(code),
                    "{out:?}"
                );
            }
        }
    }
}

#[test]
fn exclusive_acquisition_reads_bounds_once_and_keeps_captured_binding_identity() {
    native(
        r#"function main(): void {
  const bytes = buffer(8);
  bytes.reserve(64);
  {
    const edit = bytes.viewMut({ print(1); 2 }, { print(2); bytes.length });
    assert(edit.length == 6);
    edit[0] = 41 as u8;
    edit[5] = 42 as u8;
    const bytes = buffer(1);
    bytes[0] = 99 as u8;
    assert(bytes[0] == 99 as u8);
    assert(edit[0] == 41 as u8);
  }
  assert(bytes.capacity == 64);
  const read = bytes.view();
  assert(read[1] == 0 as u8);
  assert(read[2] == 41 as u8);
  assert(read[7] == 42 as u8);
  print("ok");
}
"#,
        Ok(b"1.0\n2.0\nok\n"),
    );
}

#[test]
fn mutable_parameter_and_owning_aliases_remain_isolated_from_existing_reads() {
    native(
        r#"function edit(mut bytes: Buffer<u8>): Buffer<u8> {
  { const window = bytes.viewMut(); window[0] = 17 as u8; }
  return bytes;
}
function main(): void {
  const original = buffer(4);
  const changed = edit(original);
  const alias = changed;
  {
    const old = alias.view();
    { const window = changed.viewMut(); window[0] = 23 as u8; }
    assert(old[0] == 17 as u8);
  }
  const a = original.view();
  const b = changed.view();
  assert(a[0] == 0 as u8);
  assert(b[0] == 23 as u8);
  print("ok");
}
"#,
        Ok(b"ok\n"),
    );
}

#[test]
fn unqualified_exclusive_aliases_escapes_and_owner_access_are_rejected() {
    for (name, source, code) in [
        ("owner-length", "function main(): void { const b = buffer(4); const w = b.viewMut(); print(b.length); print(w.length); }", "E0532"),
        ("owner-index", "function main(): void { const b = buffer(4); const w = b.viewMut(); print(b[0]); print(w.length); }", "E0532"),
        ("owner-capacity", "function main(): void { const b = buffer(4); const w = b.viewMut(); print(b.capacity); print(w.length); }", "E0532"),
        ("owner-copy", "function main(): void { const b = buffer(4); const w = b.viewMut(); const copy = b; print(w.length); print(copy.length); }", "E0532"),
        ("owner-write", "function main(): void { const b = buffer(4); const w = b.viewMut(); b[0] = 1 as u8; print(w.length); }", "E0532"),
        ("owner-reserve", "function main(): void { const b = buffer(4); const w = b.viewMut(); b.reserve(0); print(w.length); }", "E0532"),
        ("shared-then-exclusive", "function main(): void { const b = buffer(4); const r = b.view(); const w = b.viewMut(); print(r.length); print(w.length); }", "E0532"),
        ("exclusive-then-shared", "function main(): void { const b = buffer(4); const w = b.viewMut(); const r = b.view(); print(w.length); print(r.length); }", "E0532"),
        ("exclusive-then-exclusive", "function main(): void { const b = buffer(4); const w = b.viewMut(); const x = b.viewMut(); print(w.length); print(x.length); }", "E0532"),
        ("reserved-new-loan", "function main(): void { const b = buffer(4); const w = b.viewMut(0, { const r = b.view(); r.length }); print(w.length); }", "E0532"),
        ("reserved-mutation", "function main(): void { const b = buffer(4); const w = b.viewMut({ b.reserve(64); 0 }, 4); print(w.length); }", "E0532"),
        ("shadow-keeps-loan", "function main(): void { const b = buffer(4); const other = buffer(1); const w = b.viewMut(); const w = other.view(); print(w.length); print(b.length); }", "E0532"),
        ("mutable-alias", "function main(): void { const b = buffer(4); const w = b.viewMut(); const alias = w; print(alias.length); }", "E0531"),
        ("mutable-subview", "function main(): void { const b = buffer(4); const w = b.viewMut(); const sub = w.view(0, 1); print(sub.length); }", "E0531"),
        ("mutable-reborrow", "function main(): void { const b = buffer(4); const w = b.viewMut(); const sub = w.viewMut(); print(sub.length); }", "E0531"),
        ("read-reborrow", "function main(): void { const b = buffer(4); const r = b.view(); const w = r.viewMut(); print(w.length); }", "E0531"),
        ("parameter-readonly", "function f(b: Buffer<u8>): void { const w = b.viewMut(); print(w.length); } function main(): void {}", "E0501"),
        ("mutable-signature", "function f(w: MutView<u8>): void {} function main(): void {}", "E0531"),
        ("mutable-capture", "function main(): void { const b = buffer(4); const w = b.viewMut(); const f = () => w[0]; print(f()); }", "E0531"),
        ("mutable-let", "function main(): void { const b = buffer(4); let w = b.viewMut(); print(w.length); }", "E0531"),
        ("store-nonlocal-exit", "function f(): number { const b = buffer(4); const w = b.viewMut(); w[0] = { return 7; 1 as u8 }; return 8; } function main(): void { print(f()); }", "E0531"),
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
fn mutable_window_stores_and_bounds_fail_before_memory_access() {
    for operation in [
        "const w = b.viewMut(0, 5); print(w.length);",
        "const w = b.viewMut(2, 1); print(w.length);",
        "const w = b.viewMut(0.5, 2); print(w.length);",
        "const w = b.viewMut(4, 4); w[0] = 1 as u8;",
        "const w = b.viewMut(1, 3); w[2] = 1 as u8;",
        "const w = b.viewMut(); w[-1] = 1 as u8;",
        "const w = b.viewMut(); w[(-1 as u64)] = 1 as u8;",
        "const w = b.viewMut(); w[0.5] = 1 as u8;",
    ] {
        native(
            &format!("function main(): void {{ const b = buffer(4); b.reserve(64); {operation} }}"),
            Err("E0602"),
        );
    }
}

#[test]
fn mutable_and_buffer_store_errors_preserve_rhs_effect_order() {
    for source in [
        "function main(): void { const b = buffer(1); b[-1] = { print(9); 7 as u8 }; }",
        "function main(): void { const b = buffer(1); const w = b.viewMut(); w[-1] = { print(9); 7 as u8 }; }",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store-order.tb");
        let binary = dir.path().join("store-order.exe");
        std::fs::write(&path, source).unwrap();
        let compiler = env!("CARGO_BIN_EXE_turbolang");
        success(&Command::new(compiler).args(["--edition", "2027", "build"]).arg(&path).arg("-o").arg(&binary).output().unwrap());
        let mut jit = Command::new(compiler);
        jit.args(["--edition", "2027", "run"]).arg(&path);
        for mut command in [jit, Command::new(binary)] {
            let out = command.env_remove("TURBO_ALLOC_PROFILE").output().unwrap();
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert_eq!(out.stdout, b"9.0\n");
            assert!(String::from_utf8_lossy(&out.stderr).contains("E0602"), "{out:?}");
        }
    }
}
