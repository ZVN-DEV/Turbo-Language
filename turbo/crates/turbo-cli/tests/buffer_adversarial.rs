use std::process::{Command, Output};

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn native(source: &str, expected: &[u8], inspect: impl Fn(&serde_json::Value)) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("buffer.tb");
    let binary = dir.path().join("buffer.exe");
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
        assert_eq!(output.stdout, expected);
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let record = stderr.strip_prefix("TURBO_ALLOC_PROFILE ").unwrap();
            let p: serde_json::Value = serde_json::from_str(record.trim()).unwrap();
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
fn byte_buffer_captures_receiver_before_index_and_rhs_rebinding() {
    native(
        r#"function main(): void {
  let bytes: Buffer<u8> = buffer(2);
  bytes[0] = 11 as u8;
  const snapshot = bytes;
  bytes[{ print(1); bytes = buffer(3); 0 }] = { print(2); 99 as u8 };
  assert(bytes.length == 3);
  assert(bytes[0] == 0 as u8);
  assert(snapshot[0] == 11 as u8);
  const length = bytes.push({ print(3); bytes = buffer(5); 7 as u8 });
  assert(length == 4);
  assert(bytes.length == 5);
  assert(bytes[0] == 0 as u8);
  bytes.reserve({ print(4); bytes = buffer(1); 64 });
  assert(bytes.length == 1);
  assert(bytes.capacity < 64);
  print("ok");
}
"#,
        b"1.0\n2.0\n3.0\n4.0\nok\n",
        |_| {},
    );
}

#[test]
fn byte_buffer_alias_churn_keeps_reserved_storage_and_snapshots_independent() {
    native(
        r#"function main(): void {
  let iteration: u32 = 0;
  while (iteration < 128) {
    const bytes = buffer(0);
    bytes.reserve(64);
    let i = 0;
    while (i < 64) { bytes.push(i as u8); i += 1; }
    const snapshot = bytes;
    bytes[0] = 255 as u8;
    bytes.push(127 as u8);
    assert(snapshot.length == 64);
    assert(snapshot[0] == 0 as u8);
    assert(snapshot[63] == 63 as u8);
    assert(bytes.length == 65);
    assert(bytes[0] == 255 as u8);
    assert(bytes[64] == 127 as u8);
    iteration += 1;
  }
  print("ok");
}
"#,
        b"ok\n",
        |_| {},
    );
}

#[test]
fn byte_buffer_fixed_payload_is_compact_not_an_eight_byte_array() {
    native(
        r#"function main(): void {
  const bytes = buffer(33554432);
  bytes[0] = 17 as u8;
  bytes[33554431] = 255 as u8;
  assert(bytes.length == 33554432);
  assert(bytes[0] == 17 as u8);
  assert(bytes[33554431] == 255 as u8);
  print("ok");
}
"#,
        b"ok\n",
        |p| {
            assert!(
                p["peak_live_data_bytes"].as_u64().unwrap() <= 33_554_432 + 64,
                "a unique byte buffer must not allocate eight-byte slots or a write copy: {p}"
            );
        },
    );
}

#[test]
fn byte_buffer_scope_exits_release_crossed_scopes_not_outer_owners() {
    native(
        r#"function make(flag: boolean): Buffer<u8> {
  const scratch = buffer(1024);
  assert(scratch.length == 1024);
  const result = buffer(2);
  result[0] = 77 as u8;
  if (flag) { const inner = buffer(256); assert(inner.length == 256); return result; }
  return buffer(1);
}
function main(): void {
  const outer = buffer(2);
  outer[0] = 31 as u8;
  const localBuffer: () => number = () => { const bytes = buffer(1); return bytes.length; };
  assert(localBuffer() == 1);
  let round = 0;
  while (round < 64) {
    buffer(24);
    const returned = make(true);
    assert(returned[0] == 77 as u8);
    const fresh = make(false);
    assert(fresh.length == 1);
    let i = 0;
    while (i < 20) {
      const local = buffer(16);
      assert(local.length == 16);
      i += 1;
      if (i % 2 == 0) { const skipped = buffer(12); assert(skipped.length == 12); continue; }
      { const inner = buffer(32); assert(inner.length == 32); if (i == 19) { break; } }
    }
    assert(outer[0] == 31 as u8);
    { const outer = buffer(5); assert(outer.length == 5); }
    assert(outer.length == 2);
    {
      const shadow = buffer(7); assert(shadow.length == 7);
      const shadow = buffer(8); assert(shadow.length == 8);
    }
    const values = [1, 2, 3];
    for (const value of values) {
      const local = buffer(9); assert(local.length == 9);
      if (value == 1) { continue; }
      if (value == 2) { break; }
    }
    round += 1;
  }
  print("ok");
}
"#,
        b"ok\n",
        |_| {},
    );
}

#[test]
fn byte_buffer_unqualified_types_erasure_and_borrows_fail_closed() {
    for (name, source, needle) in [
        ("missing-element", "function main(): void { const b: Buffer = buffer(1); }", "Buffer"),
        ("extra-element", "function main(): void { const b: Buffer<u8, u8> = buffer(1); }", "Buffer"),
        ("managed-element", "function main(): void { const b: Buffer<string> = buffer(1); }", "Buffer"),
        ("different-width", "function main(): void { const b: Buffer<u16> = buffer(1); }", "Buffer"),
        ("generic-element", "function f<T>(b: Buffer<T>): void {} function main(): void {}", "Buffer"),
        ("generic-erasure", "function identity<T>(x: T): T { return x; } function main(): void { const b = identity(buffer(1)); }", "Buffer"),
        ("enum-payload-erasure", "type Envelope<T> { Wrap(T) } function main(): void { const wrapped = Envelope.Wrap(buffer(1)); }", "Buffer"),
        ("spawn-argument", "function consume(b: Buffer<u8>): void { print(b.length); } function main(): void { const b = buffer(1); const task = spawn consume(b); await task; }", "Buffer"),
        ("await-alias", "function main(): void { let b = buffer(1); const alias = await b; b = buffer(2); print(alias.length); }", "Buffer"),
        ("pin-early-return", "function f(flag: boolean): number { const b = buffer(1); b.reserve({ if (flag) { return 7; } 32 }); return 8; } function main(): void { print(f(true)); }", "Buffer"),
        ("borrow-view", "function main(): void { const b = buffer(1); const view = b.view(); }", "view"),
        ("capture-mutation", "function main(): void { const b = buffer(1); const f = () => b.push(2 as u8); f(); }", "captur"),
        ("raw-cast", "function main(): void { const address = buffer(1) as i64; }", "cast"),
        ("identity-cast", "function main(): void { let b = buffer(1); const alias = b as Buffer<u8>; b = buffer(2); print(alias.length); }", "Buffer"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{name}.tb"));
        std::fs::write(&path, source).unwrap();
        for action in ["check", "run", "build"] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_turbolang"));
            command.args(["--edition", "2027", action]).arg(&path);
            let artifact = dir.path().join("rejected.exe");
            if action == "build" {
                command.arg("-o").arg(&artifact);
            }
            let output = command.output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{name}/{action}: accepted or crashed: {output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.to_lowercase().contains(&needle.to_lowercase()), "{name}/{action}: {stderr}");
            assert!(!artifact.exists(), "{name}: emitted an artifact after rejection");
        }
    }
}

#[test]
fn byte_buffer_unsigned_sizes_and_indices_keep_their_value() {
    native(
        r#"function main(): void {
  const bytes = buffer(255 as u8);
  bytes[254 as u8] = 201 as u8;
  assert(bytes[254 as u8] == 201 as u8);
  bytes.reserve(65535 as u16);
  assert(bytes.capacity >= 65535);
  bytes[0 as u32] = 19 as u8;
  assert(bytes[0 as u64] == 19 as u8);
  print("ok");
}
"#,
        b"ok\n",
        |_| {},
    );
}

#[test]
fn byte_buffer_invalid_numeric_inputs_and_spare_capacity_are_checked() {
    for (body, needle) in [
        ("const b = buffer(-1);", "Buffer"),
        ("const b = buffer(0.5);", "Buffer"),
        ("const b = buffer(0.0 / 0.0);", "Buffer"),
        ("const b = buffer(1.0 / 0.0);", "Buffer"),
        ("const b = buffer(1); b.reserve(-1);", "Buffer"),
        ("const b = buffer(1); print(b[-1]);", "E0602"),
        ("const b = buffer(1); b[-1] = 3 as u8;", "E0602"),
        ("const b = buffer(1); b.reserve(64); print(b[1]);", "E0602"),
        (
            "const b = buffer(1); b.reserve(64); b[1] = 3 as u8;",
            "E0602",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invalid-buffer.tb");
        let binary = dir.path().join("invalid-buffer.exe");
        std::fs::write(&path, format!("function main(): void {{ {body} }}")).unwrap();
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
            let output = command.env_remove("TURBO_ALLOC_PROFILE").output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{body}: {output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(needle),
                "{body}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[test]
fn buffer_intrinsic_does_not_hijack_existing_functions_or_local_callbacks() {
    native(
        r#"function buffer(): number { return 12; }
function main(): void { print(buffer()); }
"#,
        b"12.0\n",
        |_| {},
    );
    native(
        r#"function main(): void { const buffer = () => 7; print(buffer()); }
"#,
        b"7.0\n",
        |_| {},
    );
}

#[test]
fn byte_buffer_display_is_opaque_and_owned_temporaries_are_released() {
    native(
        r#"function main(): void {
  const bytes = buffer(2);
  print(type_of(bytes));
  print(bytes);
  print(type_of(buffer(3)));
  print(buffer(4));
  print(to_str(buffer(5)));
}
"#,
        b"buffer\n[Buffer<u8>]\nbuffer\n[Buffer<u8>]\n[Buffer<u8>]\n",
        |_| {},
    );
}
