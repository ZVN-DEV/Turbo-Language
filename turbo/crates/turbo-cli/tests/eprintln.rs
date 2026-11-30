use std::process::Command;

#[test]
fn eprintln_writes_utf8_lines_to_stderr_in_jit_and_aot() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("diagnostics.tb");
    let binary = dir.path().join("diagnostics.exe");
    std::fs::write(
        &source,
        r#"
import { eprintln } from "std/io"
fn main() {
    let message = "café " + "☕"
    eprintln(message)
    eprintln(message + "!")
    eprintln("")
    print(message)
}
"#,
    )
    .unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    let build = Command::new(compiler)
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let mut jit = Command::new(compiler);
    jit.arg("run").arg(&source);
    for mut command in [jit, Command::new(&binary)] {
        let out = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{command:?}: {out:?}");
        assert_eq!(out.stdout, "café ☕\n".as_bytes());
        let stderr = String::from_utf8(out.stderr).unwrap();
        let rest = stderr.strip_prefix("café ☕\ncafé ☕!\n\n").expect(&stderr);
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let report: serde_json::Value =
                serde_json::from_str(rest.strip_prefix("TURBO_ALLOC_PROFILE ").unwrap().trim())
                    .unwrap();
            assert_eq!(report["valid"], true, "{report}");
            assert_eq!(report["live_allocations"], 0, "{report}");
        } else {
            assert!(rest.is_empty(), "{rest}");
        }
    }
}
