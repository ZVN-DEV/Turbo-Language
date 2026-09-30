use std::path::Path;
use std::process::Command;

#[test]
fn callback_return_semantics_match_oracle_in_native_modes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/phase1");
    let source = root.join("callback_return_semantics.tb");
    let expected = std::fs::read(root.join("callback_return_semantics.expected")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let native = dir.path().join("callback_return_semantics.exe");
    let compiler = env!("CARGO_BIN_EXE_turbolang");

    let built = Command::new(compiler)
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&native)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "AOT build failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );

    let mut jit = Command::new(compiler);
    jit.arg("run").arg(&source);

    for (mode, mut command) in [("jit", jit), ("aot", Command::new(&native))] {
        let out = command.output().unwrap();
        assert!(
            out.status.success(),
            "{mode}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, expected, "{mode}");
    }
}
