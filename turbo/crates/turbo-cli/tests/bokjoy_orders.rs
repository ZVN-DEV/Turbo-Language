use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/bokjoy-orders")
}

fn success(command: &mut Command) -> Output {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn rows(bytes: &[u8]) -> Vec<serde_json::Value> {
    std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn check_profile(out: &Output) {
    if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
        let stderr = std::str::from_utf8(&out.stderr).unwrap();
        let line = stderr
            .lines()
            .find_map(|line| line.strip_prefix("TURBO_ALLOC_PROFILE "))
            .expect("allocation profile");
        let profile: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(profile["valid"], true, "{profile}");
        for key in [
            "errors",
            "unknown_frees",
            "live_allocations",
            "live_data_bytes",
        ] {
            assert_eq!(profile[key], 0, "{key}: {profile}");
        }
    }
}

#[test]
fn real_order_worker_matches_frozen_edge_contract_in_jit_and_aot() {
    let example = example();
    let input = example.join("fixtures/edges.jsonl");
    let expected = rows(&std::fs::read(example.join("fixtures/edges.expected.jsonl")).unwrap());
    assert!(expected.len() >= 150);
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    let jit = success(
        Command::new(compiler)
            .args(["--edition", "2027", "run"])
            .arg(example.join("main.tb"))
            .arg("--")
            .arg(&input)
            .env("TURBO_ALLOC_PROFILE", "1"),
    );
    assert_eq!(rows(&jit.stdout), expected);
    check_profile(&jit);

    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("orders.exe");
    success(
        Command::new(compiler)
            .args(["--edition", "2027", "build"])
            .arg(example.join("main.tb"))
            .arg("-o")
            .arg(&binary)
            .env_remove("TURBO_ALLOC_PROFILE"),
    );
    let aot = success(
        Command::new(&binary)
            .arg(&input)
            .env("TURBO_ALLOC_PROFILE", "1"),
    );
    assert_eq!(rows(&aot.stdout), expected);
    check_profile(&aot);

    let invalid =
        std::fs::read_to_string(example.join("fixtures/invalid-transport.jsonl")).unwrap();
    let path = dir.path().join("invalid.jsonl");
    for case in invalid.lines() {
        let case: serde_json::Value = serde_json::from_str(case).unwrap();
        std::fs::write(&path, format!("{}\n", case["input"].as_str().unwrap())).unwrap();
        let out = Command::new(&binary).arg(&path).output().unwrap();
        assert!(!out.status.success(), "accepted {case}");
        assert!(!out.stderr.is_empty(), "no diagnostic for {case}");
    }
}

#[test]
fn real_worker_sources_format_without_ast_changes() {
    for name in ["main.tb", "orders.tb", "transport.tb"] {
        let source = std::fs::read_to_string(example().join(name)).unwrap();
        let edition = turbo_ast::Edition::TypeScript2027;
        let outcome = turbo_formatter::format_source_checked_with_edition(&source, edition);
        assert!(
            !matches!(outcome, turbo_formatter::FormatOutcome::Refused { .. }),
            "{name}: {outcome:?}"
        );
        assert_eq!(
            turbo_formatter::format_source_with_edition(outcome.output(), edition),
            outcome.output(),
            "{name}: formatter is not idempotent"
        );
    }
}

#[test]
fn typescript_void_return_runs_and_formats_without_unit_workaround() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("return.tb");
    let source =
        "function stop(): void { return; print(99); } function main(): void { stop(); print(1); }";
    std::fs::write(&path, source).unwrap();
    let formatted =
        turbo_formatter::format_source_with_edition(source, turbo_ast::Edition::TypeScript2027);
    assert!(formatted.contains("return;"), "{formatted}");
    std::fs::write(&path, formatted).unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    let out = success(
        Command::new(compiler)
            .args(["--edition", "2027", "run"])
            .arg(&path),
    );
    assert_eq!(out.stdout, b"1.0\n");
    let binary = dir.path().join("return.exe");
    success(
        Command::new(compiler)
            .args(["--edition", "2027", "build"])
            .arg(&path)
            .arg("-o")
            .arg(&binary),
    );
    assert_eq!(success(&mut Command::new(binary)).stdout, b"1.0\n");
}
