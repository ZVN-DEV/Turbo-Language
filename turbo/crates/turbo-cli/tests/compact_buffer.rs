use std::process::Command;

fn native_modes(program: &str) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("buffer.tb");
    std::fs::write(&source, program).unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    let native = dir.path().join("buffer.exe");
    let build = Command::new(compiler)
        .args(["--edition", "2027", "build"])
        .arg(&source)
        .arg("-o")
        .arg(&native)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let mut jit = Command::new(compiler);
    jit.args(["--edition", "2027", "run"]).arg(&source);
    for mut command in [jit, Command::new(&native)] {
        let output = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"ok\n");
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let record = stderr
                .lines()
                .find_map(|line| line.strip_prefix("TURBO_ALLOC_PROFILE "))
                .expect("missing allocation profile");
            let p: serde_json::Value = serde_json::from_str(record).unwrap();
            assert_eq!(p["valid"], true, "{p}");
            assert_eq!(p["errors"], 0, "{p}");
            assert_eq!(p["unknown_frees"], 0, "{p}");
            assert_eq!(p["live_allocations"], 0, "{p}");
            assert_eq!(p["allocations"], p["heap_frees"], "{p}");
        }
    }
}

#[test]
fn native_byte_buffer_is_zeroed_cow_and_capacity_preserving() {
    native_modes(
        r#"
function identity(bytes: Buffer<u8>): Buffer<u8> { return bytes; }
function main(): void {
  let bytes: Buffer<u8> = buffer(3);
  assert(bytes.length == 3);
  assert(bytes.capacity == 3);
  assert(bytes[0] == (0 as u8));
  bytes[1] = 255 as u8;
  const alias = identity(bytes);
  bytes[1] = 7 as u8;
  assert(alias[1] == (255 as u8));
  bytes.reserve(20);
  assert(bytes.length == 3);
  assert(bytes.capacity >= 20);
  assert(bytes.push(8 as u8) == 4);
  assert(bytes[3] == (8 as u8));
  assert(alias.length == 3);
  bytes[1] = 9 as u8;
  assert(alias[1] == (255 as u8));
  print("ok");
}
"#,
    );
}

#[test]
fn concrete_parameters_returns_temporaries_and_rebinding_balance() {
    native_modes(
        r#"
function alias(bytes: Buffer<u8>): Buffer<u8> { return bytes; }
function fresh(): Buffer<u8> { return buffer(3); }
function changed(mut bytes: Buffer<u8>): Buffer<u8> {
  bytes[0] = 42 as u8;
  bytes = buffer(5);
  bytes[4] = 99 as u8;
  return bytes;
}

function size(bytes: Buffer<u8>): number { return bytes.length; }
function choose(a: Buffer<u8>, b: Buffer<u8>, flag: boolean): Buffer<u8> {
  if (flag) { return a; }
  return b;
}
function main(): void {
  let round = 0;
  while (round < 64) {
    const original = buffer(2);
    original[0] = 7 as u8;
    const returned = changed(original);
    assert(returned.length == 5);
    assert(returned[4] == 99 as u8);
    assert(original[0] == 7 as u8);
    const tempAlias = alias(fresh());
    assert(tempAlias.length == 3);
    assert(size(buffer(4)) == 4);
    const selected = choose(buffer(6), buffer(7), true);
    assert(selected.length == 6);
    const chosen = choose(buffer(6), buffer(7), false);
    assert(chosen.length == 7);
    assert(type_of(buffer(0)) == "buffer");
    const local: () => number = () => { const bytes = buffer(8); return bytes.length; };
    assert(local() == 8);
    round += 1;
  }
  print("ok");
}
"#,
    );
}

#[test]
fn unsupported_ownership_boundaries_fail_closed() {
    for program in [
        "function main(): void { const b = buffer(1); const alias = b as Buffer<u8>; }",
        "function main(): void { const b = buffer(1); const alias = await b; }",
        "function main(): void { const b = buffer(1); const f = () => b.length; }",
        "function main(): void { const values = [buffer(1)]; }",
        "type Holder = { bytes: Buffer<u8>; }; function main(): void {}",
        "function main(): void { print(to_json(buffer(1))); }",
        "function consume(bytes: Buffer<u8>): void { print(bytes.length); } function main(): void { spawn consume(buffer(1)); }",
        "function f(): number { const b = buffer(1); b.reserve({ return 7; 32 }); return 8; } function main(): void { print(f()); }",
        "function f(): number { const b = buffer(1); print(b[{ return 7; 0 }]); return 8; } function main(): void { print(f()); }",
        "function consume(bytes: Buffer<u8>, values: number[]): void { print(bytes.length); print(values.length); } function f(): number { consume(buffer(1), { if (true) { return 7; } [32] }); return 8; } function main(): void { print(f()); }",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("rejected.tb");
        std::fs::write(&source, program).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_turbolang")).args(["--edition", "2027", "check"]).arg(source).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "accepted or crashed: {program}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("Buffer"), "{program}: {output:?}");
    }
}
