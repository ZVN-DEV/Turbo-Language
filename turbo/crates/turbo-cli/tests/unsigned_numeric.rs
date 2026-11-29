use std::path::Path;
use std::process::Command;

#[test]
fn unsigned_scalars_match_expected_in_both_native_modes() {
    check_native_output("unsigned_scalar");
}

#[test]
fn unsigned_values_keep_their_type_across_native_boundaries() {
    check_native_output("unsigned_boundaries");
}

fn check_native_output(name: &str) {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/regression");
    let source = fixtures.join(format!("{name}.tb"));
    let expected = std::fs::read_to_string(fixtures.join(format!("{name}.expected"))).unwrap();
    #[cfg(windows)]
    let expected = expected.replace("\r\n", "\n");
    let dir = tempfile::tempdir().unwrap();
    let native = dir.path().join(format!("{name}.exe"));
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    let build = Command::new(compiler)
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&native)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{name} failed to build: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    let mut jit = Command::new(compiler);
    jit.arg("run").arg(&source);
    for (mode, mut command) in [("JIT", jit), ("AOT", Command::new(&native))] {
        let output = command.env_remove("TURBO_ALLOC_PROFILE").output().unwrap();
        assert!(
            output.status.success(),
            "{name} failed in {mode}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let actual = String::from_utf8(output.stdout).unwrap();
        #[cfg(windows)]
        let actual = actual.replace("\r\n", "\n");
        assert_eq!(actual, expected, "{name} in {mode}");
    }
}
