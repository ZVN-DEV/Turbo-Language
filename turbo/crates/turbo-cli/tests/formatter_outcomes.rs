use std::path::Path;
use std::process::{Command, Output};

fn compiler() -> &'static str {
    env!("CARGO_BIN_EXE_turbolang")
}

fn run_turbo(args: &[&str]) -> Output {
    Command::new(compiler())
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("spawn turbolang {args:?}: {e}"))
}

fn combined_output(output: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn write(path: &Path, source: &str) {
    std::fs::write(path, source).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

#[test]
fn fmt_check_reports_unformatted_record_arrays_then_fmt_canonicalizes_them() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("record-array.tb");
    write(
        &source,
        "type Invoice = {customer:string; amount:number; paid:boolean;};\nfunction main(): void {\nreport(\"base\", [\n  Invoice { customer: \"Ada\", amount: 12.5, paid: true },\n  Invoice { customer: \"Bea\", amount: 7, paid: false },\n], 10);\n}\n",
    );

    let check = run_turbo(&[
        "--edition",
        "2027",
        "fmt",
        "--check",
        source.to_str().unwrap(),
    ]);
    assert!(
        !check.status.success(),
        "fmt --check unexpectedly succeeded\n{}",
        combined_output(&check)
    );
    assert!(
        combined_output(&check).contains("is not formatted"),
        "fmt --check should report unformatted source\n{}",
        combined_output(&check)
    );

    let fmt = run_turbo(&["--edition", "2027", "fmt", source.to_str().unwrap()]);
    assert!(
        fmt.status.success(),
        "fmt failed\n{}",
        combined_output(&fmt)
    );
    let formatted = std::fs::read_to_string(&source).expect("read formatted source");
    assert!(formatted.contains("  report(\n    \"base\",\n    [\n"));
    assert!(formatted.contains("      Invoice { customer: \"Ada\", amount: 12.5, paid: true },"));

    let check_after = run_turbo(&[
        "--edition",
        "2027",
        "fmt",
        "--check",
        source.to_str().unwrap(),
    ]);
    assert!(
        check_after.status.success(),
        "formatted file did not pass fmt --check\n{}",
        combined_output(&check_after)
    );
}

#[test]
fn fmt_refusal_exits_nonzero_instead_of_claiming_already_formatted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("block-comment.tb");
    let original = "function main(): void {\n  /* keep */\n  print(\"hello\");\n}\n";
    write(&source, original);

    let fmt = run_turbo(&["--edition", "2027", "fmt", source.to_str().unwrap()]);
    assert!(
        !fmt.status.success(),
        "formatter refusal unexpectedly succeeded\n{}",
        combined_output(&fmt)
    );
    let output = combined_output(&fmt);
    assert!(
        output.contains("was not formatted") && output.contains("file left unchanged"),
        "formatter refusal should explain that no mutation happened\n{output}"
    );
    assert!(
        !output.contains("already formatted"),
        "formatter refusal must not masquerade as a canonical no-op\n{output}"
    );
    assert_eq!(
        std::fs::read_to_string(&source).expect("read source after refused fmt"),
        original
    );
}
