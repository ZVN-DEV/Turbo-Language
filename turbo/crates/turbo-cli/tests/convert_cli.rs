use std::process::Command;

fn compiler() -> Command {
    Command::new(env!("CARGO_BIN_EXE_turbolang"))
}

#[test]
fn conversion_cli_is_dry_run_or_exclusive_new_output_and_runs_in_native_modes() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("example.ts");
    let output = dir.path().join("example.tb");
    let source =
        "function greet(name: string): void { console.log(`hello ${name}`); }\ngreet(\"Ada\");\n";
    std::fs::write(&input, source).unwrap();
    let dry = compiler().arg("convert-ts").arg(&input).output().unwrap();
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert!(String::from_utf8_lossy(&dry.stdout).contains("function main(): void"));
    assert!(!output.exists());
    assert_eq!(std::fs::read_to_string(&input).unwrap(), source);

    let written = compiler()
        .arg("convert-ts")
        .arg(&input)
        .arg("-o")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        written.status.success(),
        "{}",
        String::from_utf8_lossy(&written.stderr)
    );
    let generated = std::fs::read(&output).unwrap();
    let repeated = compiler()
        .arg("convert-ts")
        .arg(&input)
        .arg("-o")
        .arg(&output)
        .output()
        .unwrap();
    assert!(!repeated.status.success());
    assert_eq!(std::fs::read(&output).unwrap(), generated);
    let jit = compiler()
        .args(["--edition", "2027", "run"])
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        jit.status.success(),
        "{}",
        String::from_utf8_lossy(&jit.stderr)
    );
    assert_eq!(jit.stdout, b"hello Ada\n");
    let binary = dir.path().join("native.exe");
    let build = compiler()
        .args(["--edition", "2027", "build"])
        .arg(&output)
        .arg("-o")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let native = Command::new(binary).output().unwrap();
    assert!(native.status.success());
    assert_eq!(native.stdout, jit.stdout);
}

#[test]
fn conversion_refuses_colliding_local_native_names_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("reserved.ts");
    let output = dir.path().join("reserved.tb");
    // `abs` is not in the old converter's hand-written six-name reserved list.
    std::fs::write(
        &input,
        "function run(abs: number): void { console.log(abs); }\nrun(2);\n",
    )
    .unwrap();
    let result = compiler()
        .arg("convert-ts")
        .arg(input)
        .arg("-o")
        .arg(&output)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("reserved"));
    assert!(!output.exists());
}
