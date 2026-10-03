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
fn nested_cow_assignments_update_full_parent_path_in_native_modes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/phase1");
    let dir = tempfile::tempdir().unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");

    for name in [
        "ownership_nested_struct_field",
        "ownership_nested_struct_array_field",
        "ownership_nested_array_index",
        "ownership_nested_rebind_rhs_root",
        "ownership_nested_rebind_final_index_root",
        "ownership_nested_rebind_intermediate_index_root",
        "ownership_nested_rebind_child_slot",
        "ownership_nested_detach_rhs_owned_str",
        "ownership_nested_detach_final_index_owned_str",
        "ownership_nested_detach_borrowed_str",
        "ownership_nested_detach_owned_array",
        "ownership_nested_detach_owned_record",
        "ownership_generic_field_assign",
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

        for (mode, mut command) in [("jit", jit), ("aot", Command::new(&native))] {
            let out = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
            assert!(
                out.status.success(),
                "{name} {mode}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.stdout, expected, "{name} {mode}");
            if let Some(p) = profile_json(&out.stderr) {
                assert_eq!(p["valid"], true, "{name} {mode}: {p}");
                assert_eq!(p["errors"], 0, "{name} {mode}: {p}");
                assert_eq!(p["unknown_frees"], 0, "{name} {mode}: {p}");
                assert_eq!(p["live_allocations"], 0, "{name} {mode}: {p}");
                assert_eq!(p["live_data_bytes"], 0, "{name} {mode}: {p}");
                assert_eq!(p["allocations"], p["heap_frees"], "{name} {mode}: {p}");
                assert!(p["allocations"].as_u64().unwrap() > 0, "{name} {mode}: {p}");
            }
        }
    }
}

#[test]
fn nested_cow_rejects_unknown_generic_field_storage() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/phase1");
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    for name in [
        "ownership_generic_nested_field_reject",
        "ownership_generic_nested_float_write_int_reject",
        "ownership_generic_nested_str_write_int_reject",
    ] {
        let source = root.join(format!("{name}.tb"));
        let out = Command::new(compiler)
            .arg("run")
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{name}: generic nested field write unexpectedly succeeded: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("generic field"),
            "{name}: missing generic field diagnostic: {stderr}"
        );
    }
}

#[test]
fn direct_unique_field_writes_do_not_clone_on_every_assignment() {
    if !turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
        return;
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/phase1");
    let compiler = env!("CARGO_BIN_EXE_turbolang");

    let run_profile = |name: &str| {
        let source = root.join(format!("{name}.tb"));
        let out = Command::new(compiler)
            .arg("run")
            .arg(&source)
            .env("TURBO_ALLOC_PROFILE", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            out.stdout,
            std::fs::read(root.join(format!("{name}.expected"))).unwrap(),
            "{name}"
        );
        profile_json(&out.stderr).unwrap()
    };

    let unique = run_profile("ownership_unique_point_repeated_writes");
    let aliased = run_profile("ownership_aliased_point_repeated_writes");

    assert_eq!(unique["valid"], true, "unique profile: {unique}");
    assert_eq!(unique["errors"], 0, "unique profile: {unique}");
    assert_eq!(unique["unknown_frees"], 0, "unique profile: {unique}");
    assert_eq!(unique["live_allocations"], 0, "unique profile: {unique}");
    assert_eq!(unique["live_data_bytes"], 0, "unique profile: {unique}");
    assert_eq!(
        unique["allocations"], unique["heap_frees"],
        "unique profile: {unique}"
    );
    assert_eq!(unique["allocations"], 1, "unique profile: {unique}");

    assert_eq!(aliased["valid"], true, "aliased profile: {aliased}");
    assert_eq!(aliased["errors"], 0, "aliased profile: {aliased}");
    assert_eq!(aliased["unknown_frees"], 0, "aliased profile: {aliased}");
    assert_eq!(aliased["live_allocations"], 0, "aliased profile: {aliased}");
    assert_eq!(aliased["live_data_bytes"], 0, "aliased profile: {aliased}");
    assert_eq!(
        aliased["allocations"], aliased["heap_frees"],
        "aliased profile: {aliased}"
    );
    assert_eq!(aliased["allocations"], 2, "aliased profile: {aliased}");
}
