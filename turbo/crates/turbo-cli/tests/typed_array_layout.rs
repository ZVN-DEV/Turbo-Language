use std::process::{Command, Output};

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn modes(source: &str, edition: &str, expected: Result<&[u8], &str>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("typed-array.tb");
    std::fs::write(&path, source).unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    let native = dir.path().join("typed-array.exe");
    success(
        &Command::new(compiler)
            .args(["--edition", edition, "check"])
            .arg(&path)
            .output()
            .unwrap(),
    );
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
        match expected {
            Ok(stdout) => {
                success(&output);
                assert_eq!(output.stdout, stdout);
                if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let record = stderr.strip_prefix("TURBO_ALLOC_PROFILE ").unwrap();
                    let profile: serde_json::Value = serde_json::from_str(record.trim()).unwrap();
                    assert_eq!(profile["valid"], true, "{profile}");
                    assert_eq!(profile["errors"], 0, "{profile}");
                    assert_eq!(profile["unknown_frees"], 0, "{profile}");
                    assert_eq!(profile["live_allocations"], 0, "{profile}");
                    assert_eq!(profile["live_data_bytes"], 0, "{profile}");
                    assert_eq!(profile["allocations"], profile["heap_frees"], "{profile}");
                } else {
                    assert!(
                        output.stderr.is_empty(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
            }
            Err(needle) => {
                assert!(!output.status.success());
                assert!(
                    String::from_utf8_lossy(&output.stderr).contains(needle),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
    }
}

#[test]
fn primitive_array_read_store_update_preserve_scalar_and_snapshot_contracts() {
    modes(
        r#"
fn main() {
    let mut bytes: [u8] = [0, 1, 255]
    let old = bytes
    bytes[1] = 300 as u8
    bytes[2] = bytes[1] + 1
    print(bytes[1] as i64)
    print(bytes[2] as i64)
    print(old[2] as i64)
    let mut signed: [i8] = [-1, 127]
    signed[1] = 128 as i8
    print(signed[0] as i64)
    print(signed[1] as i64)
    let mut shorts: [u16] = [1, 65535]
    shorts[0] = shorts[1]
    print(shorts[0] as i64)
    let mut signed_shorts: [i16] = [-2, 32767]
    signed_shorts[1] = 32768 as i16
    print(signed_shorts[1] as i64)
    let mut signed_words: [i32] = [0 as i32, 2147483648 as i32]
    let previous_words = signed_words
    signed_words[0] = signed_words[1]
    print(signed_words[0] as i64)
    print(previous_words[0] as i64)
    let mut words: [u32] = [1, 4294967295]
    words[0] = words[1]
    print(words[0] as u64)
    let mut wide: [u64] = [0 as u64, -1 as u64]
    wide[0] = wide[1]
    assert(wide[0] == wide[1])
    let mut flags: [bool] = [true, false]
    flags[1] = flags[0]
    print(flags[1])
    let mut floats: [f64] = [1.25, -0.0, 0.0 / 0.0]
    let float_snapshot = floats
    floats[0] = floats[0] + 2.0
    floats[1] = float_snapshot[1]
    floats[2] = float_snapshot[2]
    print(float_snapshot[0])
    print(floats[0])
    assert(floats[2] != floats[2])
    assert(1.0 / floats[1] < 0.0)
    let mut nested: [[u8]] = [[1 as u8, 2 as u8]]
    let nested_snapshot = nested
    nested[0][1] = 3 as u8
    print(nested[0][1] as i64)
    print(nested_snapshot[0][1] as i64)
}
"#,
        "2026",
        Ok(b"44\n45\n255\n-1\n-128\n65535\n-32768\n-2147483648\n0\n4294967295\ntrue\n1.25\n3.25\n3\n2\n"),
    );
}

#[test]
fn number_array_updates_and_narrow_arrays_share_current_slot_abi() {
    modes(
        r#"
function main(): void {
    const values = [1.5, 2.5];
    const before = values;
    values[1] = values[0] + values[1];
    const bytes: u8[] = [1, 255];
    bytes[0] = bytes[1];
    print(values[1]);
    print(before[1]);
    print(bytes[0] as i64);
}
"#,
        "2027",
        Ok(b"4.0\n2.5\n255\n"),
    );
}

#[test]
fn typed_array_boundaries_keep_native_bounds_errors() {
    for operation in ["print(values[index]);", "values[index] = 3 as u8;"] {
        for index in ["-1", "2", "1.5", "0.0 / 0.0"] {
            let source = format!("function main(): void {{ const values: u8[] = [1, 2]; let index = {index}; {operation} }}");
            modes(&source, "2027", Err("runtime error[E0602]"));
        }
    }
}
