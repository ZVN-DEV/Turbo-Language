use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn compiler() -> Command {
    Command::new(env!("CARGO_BIN_EXE_turbolang"))
}
fn source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/phase1/allocation_profile_probe.tb")
}
fn invoke(mut command: Command) -> Output {
    let out = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"profile-probe\n");
    out
}

#[test]
fn allocation_profile_is_explicit_and_matches_native_modes() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("probe.exe");
    let built = compiler()
        .arg("build")
        .arg(source())
        .arg("-o")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let mut jit = compiler();
    jit.arg("run").arg(source());
    let outputs = [invoke(jit), invoke(Command::new(&binary))];
    for output in &outputs {
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let encoded = stderr
                .strip_prefix("TURBO_ALLOC_PROFILE ")
                .expect("profile record missing");
            let p: serde_json::Value = serde_json::from_str(encoded.trim()).unwrap();
            assert_eq!(p["coverage"], "shared_header_arc");
            assert_eq!(p["valid"], true);
            assert_eq!(p["allocations"], 1);
            assert_eq!(p["heap_frees"], 1);
            assert_eq!(p["total_data_bytes"], 32);
            assert_eq!(p["total_header_bytes"], 16);
            assert_eq!(p["peak_live_data_bytes"], 32);
            assert_eq!(p["live_allocations"], 0);
            assert_eq!(p["live_data_bytes"], 0);
            assert_eq!(p["retain_calls"], 1);
            assert_eq!(p["retain_ops"], 1);
            assert_eq!(p["release_calls"], 2);
            assert_eq!(p["release_ops"], 2);
        } else {
            assert!(
                output.stderr.is_empty(),
                "normal build must not include profiling hooks"
            );
        }
    }
    assert_eq!(outputs[0].stderr, outputs[1].stderr);
    let without_request = Command::new(binary)
        .env_remove("TURBO_ALLOC_PROFILE")
        .output()
        .unwrap();
    assert!(without_request.status.success());
    assert!(without_request.stderr.is_empty());
    let version = compiler().arg("--version").output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).contains("+allocation-profile"),
        turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD
    );
}

#[test]
fn edition2027_managed_mutation_balances_jit_and_aot_allocations() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/edition2027/positive/managed-mutation-profile.tb");
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("mutation.exe");
    let built = compiler()
        .args(["--edition", "2027", "build"])
        .arg(&source)
        .arg("-o")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let mut jit = compiler();
    jit.args(["--edition", "2027", "run"]).arg(source);
    for mut command in [jit, Command::new(binary)] {
        let output = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"11000.0\n");
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let encoded = stderr
                .strip_prefix("TURBO_ALLOC_PROFILE ")
                .expect("profile missing");
            let profile: serde_json::Value = serde_json::from_str(encoded.trim()).unwrap();
            assert_eq!(profile["valid"], true, "{profile}");
            assert_eq!(profile["live_allocations"], 0, "{profile}");
            assert_eq!(profile["live_data_bytes"], 0, "{profile}");
            assert_eq!(profile["allocations"], profile["heap_frees"], "{profile}");
        } else {
            assert!(output.stderr.is_empty());
        }
    }
}

fn check_native_string_allocations(source: &str, expected: &str, allocations: u64) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scalars.tb");
    let binary = dir.path().join("scalars.exe");
    std::fs::write(&path, source).unwrap();
    let built = compiler()
        .arg("build")
        .arg(&path)
        .arg("-o")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let mut jit = compiler();
    jit.arg("run").arg(&path);
    for mut command in [jit, Command::new(binary)] {
        let output = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        assert!(
            output.status.success(),
            "{command:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, expected.as_bytes(), "{command:?}");
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8(output.stderr).unwrap();
            let encoded = stderr.strip_prefix("TURBO_ALLOC_PROFILE ").unwrap();
            let profile: serde_json::Value = serde_json::from_str(encoded.trim()).unwrap();
            assert_eq!(profile["valid"], true, "{command:?}: {profile}");
            for key in ["allocations", "heap_frees"] {
                assert_eq!(profile[key], allocations, "{command:?}: {key}: {profile}");
            }
            for key in [
                "errors",
                "unknown_frees",
                "live_allocations",
                "live_data_bytes",
            ] {
                assert_eq!(profile[key], 0, "{command:?}: {key}: {profile}");
            }
        } else {
            assert!(output.stderr.is_empty());
        }
    }
}

#[test]
fn split_ascii_scalars_avoid_allocations_across_source_drop_and_cow() {
    check_native_string_allocations(
        r#"
fn scalar_parts(source: str) -> [str] {
    let owned = repeat(source, 2)
    return split(owned, "")
}

fn main() {
    let mut changed = scalar_parts("aaé𐐀é\t")
    let original = changed
    changed[1] = "replacement"
    print(changed[1])
    for piece in original { print(piece) }
    let empty = split("", "")
    print(len(empty))
    print(empty[0])
    print(empty[1])
}
"#,
        "replacement\n\na\na\né\n𐐀\ne\ń\n\t\na\na\né\n𐐀\ne\ń\n\t\n\n2\n\n\n",
        // One input, two split arrays, one COW array, six non-ASCII scalars.
        10,
    );
}

#[test]
fn split_literal_separator_reuses_empty_and_one_byte_fields() {
    check_native_string_allocations(
        r#"
fn literal_parts() -> [str] {
    let owned = repeat("|a|aa|é|𐐀|", 2)
    return split(owned, "|")
}

fn main() {
    let parts = literal_parts()
    for piece in parts { print(piece) }
}
"#,
        "\na\naa\né\n𐐀\n\na\naa\né\n𐐀\n\n",
        // One input, one split array, six fields wider than one byte.
        8,
    );
}

#[test]
fn char_at_ascii_scalars_avoid_allocations_and_survive_source_drops() {
    check_native_string_allocations(
        r#"
fn scalar_at(index: i64) -> str {
    let owned = repeat("ézz𐐀", 2)
    return char_at(owned, index)
}

fn main() {
    for index in 0..8 { print(scalar_at(index)) }
}
"#,
        "é\nz\nz\n𐐀\né\nz\nz\n𐐀\n",
        // Eight inputs, four non-ASCII scalars.
        12,
    );
}

#[test]
fn scalar_loops_allocate_only_for_visited_non_ascii_and_release_on_exit() {
    check_native_string_allocations(
        r#"
fn first(text: str) -> str {
    for scalar in text {
        return scalar
    }
    return ""
}

fn main() {
    print(first(repeat("A🍋", 500)))
    print(first(repeat("é🍋", 500)))
    for scalar in "a🍋bc" {
        if scalar == "a" { continue }
        print(scalar)
        break
    }
}
"#,
        "A\né\n🍋\n",
        // Two owned inputs and the two visited non-ASCII scalars.
        4,
    );
}
