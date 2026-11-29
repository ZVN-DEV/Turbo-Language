use std::path::Path;
use std::process::Command;

fn profile_json(stderr: &[u8]) -> Option<serde_json::Value> {
    if !turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
        assert!(stderr.is_empty());
        return None;
    }
    let stderr = String::from_utf8_lossy(stderr);
    let record = stderr
        .strip_prefix("TURBO_ALLOC_PROFILE ")
        .expect("profile record missing");
    Some(serde_json::from_str(record.trim()).unwrap())
}

#[test]
fn escaping_managed_closure_captures_balance_in_native_modes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/phase1");
    let dir = tempfile::tempdir().unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");

    for name in [
        "ownership_closure_str_escape",
        "ownership_closure_array_record_escape",
        "ownership_closure_alias_reassign",
        "ownership_closure_builtin_callbacks",
        "ownership_closure_immediate_call",
        "ownership_closure_explicit_return",
        "ownership_closure_callee_rebind",
        "ownership_closure_named_arg",
        "ownership_closure_named_tail",
        "ownership_closure_spawn_escape",
        "ownership_closure_spawn_borrowed_owner",
    ] {
        let source = root.join(format!("{name}.tb"));
        let expected = std::fs::read(root.join(format!("{name}.expected"))).unwrap();
        let native = dir.path().join(format!("{name}.exe"));
        let built = Command::new(compiler)
            .arg("build")
            .arg(&source)
            .arg("-o")
            .arg(&native)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&built.stderr)
        );

        let mut jit = Command::new(compiler);
        jit.arg("run").arg(&source);

        for mut command in [jit, Command::new(&native)] {
            let out = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
            assert!(
                out.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.stdout, expected, "{name}");
            if let Some(p) = profile_json(&out.stderr) {
                assert_eq!(p["valid"], true, "{name}: {p}");
                assert_eq!(p["errors"], 0, "{name}: {p}");
                assert_eq!(p["unknown_frees"], 0, "{name}: {p}");
                assert_eq!(p["live_allocations"], 0, "{name}: {p}");
                assert_eq!(p["live_data_bytes"], 0, "{name}: {p}");
                assert_eq!(p["allocations"], p["heap_frees"], "{name}: {p}");
                assert!(p["allocations"].as_u64().unwrap() > 0, "{name}: {p}");
            }
        }
    }
}

#[test]
fn captured_closure_bindings_are_read_only_snapshots() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/phase1");
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    for name in [
        "ownership_closure_capture_mutation_reject",
        "ownership_closure_capture_field_mutation_reject",
        "ownership_closure_capture_index_mutation_reject",
        "ownership_closure_capture_push_reject",
        "ownership_closure_capture_compound_reject",
        "ownership_closure_capture_update_reject",
    ] {
        let source = if name == "ownership_closure_capture_update_reject" {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/usability/captured-update/main.tb")
        } else {
            root.join(format!("{name}.tb"))
        };
        let wasm_dir = tempfile::tempdir().unwrap();
        let wasm = wasm_dir.path().join(format!("{name}.wasm"));
        let edition_args: &[&str] = if name == "ownership_closure_capture_update_reject" {
            &["--edition", "2027"]
        } else {
            &[]
        };
        for mut command in [
            {
                let mut command = Command::new(compiler);
                command.args(edition_args);
                command.arg("check").arg(&source);
                command
            },
            {
                let mut command = Command::new(compiler);
                command.args(edition_args);
                command.arg("run").arg(&source);
                command
            },
            {
                let mut command = Command::new(compiler);
                command.args(edition_args);
                command
                    .arg("build")
                    .arg(&source)
                    .arg("--target")
                    .arg("wasm")
                    .arg("--output")
                    .arg(&wasm);
                command
            },
        ] {
            let out = command.output().unwrap();
            assert!(
                !out.status.success(),
                "{name}: mutation unexpectedly compiled"
            );
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("cannot assign to captured variable"),
                "{name}: {stderr}"
            );
        }
    }
}

#[test]
fn closure_local_shadow_can_still_mutate() {
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("closure_shadow_mutation.tb");
    std::fs::write(
        &source,
        r#"
fn main() {
    let text = "outer"
    let f = || -> str {
        let mut text = "inner"
        text = text + "!"
        text
    }
    print(f())
    print(text)
}
"#,
    )
    .unwrap();
    let out = Command::new(compiler)
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "inner!\nouter\n");
}

#[test]
fn spawn_rejects_argument_count_that_exceeds_mask_width() {
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("spawn_65_args.tb");
    let params = (0..65)
        .map(|i| format!("a{i}: int"))
        .collect::<Vec<_>>()
        .join(", ");
    let args = (0..65)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    std::fs::write(
        &source,
        format!(
            "async fn many({params}) -> int {{ a0 }}\nasync fn main() {{ let h = spawn many({args})\n print(await h) }}\n"
        ),
    )
    .unwrap();

    let out = Command::new(compiler)
        .arg("check")
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "spawn with 65 args unexpectedly compiled"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("spawn supports at most 64 arguments, found 65"),
        "{stderr}"
    );
}
