use std::process::Command;

#[test]
fn inferred_record_callback_result_keeps_its_native_type_and_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("record_callback.tb");
    std::fs::write(
        &source,
        r#"
type Point = { x: number; };
function apply(transform: (point: Point) => Point, point: Point): Point {
  return transform(point);
}
function main(): void {
  const start: Point = { x: 1.5 };
  const result = apply((point) => ({ x: point.x * 2 }), start);
  print(result.x);
  print(start.x);
}
"#,
    )
    .unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    let native = dir.path().join("record_callback.exe");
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
    jit.args(["--edition", "2027", "run"]).arg(source);
    for mut command in [jit, Command::new(native)] {
        let output = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"3.0\n1.5\n");
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let json = stderr
                .strip_prefix("TURBO_ALLOC_PROFILE ")
                .expect("profile missing");
            let profile: serde_json::Value = serde_json::from_str(json.trim()).unwrap();
            assert_eq!(profile["valid"], true, "{profile}");
            assert_eq!(profile["errors"], 0, "{profile}");
            assert_eq!(profile["live_allocations"], 0, "{profile}");
            assert_eq!(profile["allocations"], profile["heap_frees"], "{profile}");
        }
    }
}
