use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_turbolang"))
        .args(args)
        .output()
        .expect("run turbolang")
}

fn temp_dir(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new().prefix(name).tempdir().unwrap()
}

#[test]
fn cli_rejects_unknown_edition_override() {
    let output = run(&["--edition", "2099", "check", "missing.tb"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unknown edition `2099`"),
        "stderr was: {stderr}"
    );
}

#[test]
fn project_config_rejects_unknown_edition() {
    let dir = temp_dir("turbo-edition-bad-");
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("turbo.toml"),
        "[package]\nname = \"bad\"\nedition = \"2099\"\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/main.tb"), "fn main() { print(1) }\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_turbolang"))
        .current_dir(dir.path())
        .arg("check")
        .output()
        .expect("run turbolang");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unknown edition `2099`"),
        "stderr was: {stderr}"
    );
}

#[test]
fn project_config_edition_2027_is_used_by_default() {
    let dir = temp_dir("turbo-edition-2027-");
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("turbo.toml"),
        "[package]\nname = \"next\"\nedition = \"2027\"\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/main.tb"), "fn main() { print(1) }\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_turbolang"))
        .current_dir(dir.path())
        .arg("check")
        .output()
        .expect("run turbolang");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
