use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn compiler() -> &'static str {
    env!("CARGO_BIN_EXE_turbolang")
}

fn run_turbo(args: &[&str]) -> Output {
    Command::new(compiler())
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("spawn turbolang {args:?}: {e}"))
}

fn assert_success(output: &Output, context: &str) {
    assert!(
        output.status.success(),
        "{context} failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_failure_contains(output: &Output, context: &str, needles: &[&str]) {
    assert!(
        !output.status.success(),
        "{context} unexpectedly succeeded\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let haystack = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .to_lowercase();
    for needle in needles {
        assert!(
            haystack.contains(&needle.to_lowercase()),
            "{context} did not mention `{needle}`\n{haystack}"
        );
    }
}

fn assert_source_modes_output(source: &Path, expected: &[u8]) {
    let src = source.to_str().expect("utf8 fixture path");

    let check = run_turbo(&["--edition", "2027", "check", src]);
    assert_success(&check, &format!("check {}", source.display()));

    let run = run_turbo(&["--edition", "2027", "run", src]);
    assert_success(&run, &format!("run {}", source.display()));
    assert_eq!(run.stdout, expected, "JIT stdout for {}", source.display());

    let dir = tempfile::tempdir().expect("tempdir");
    let native = dir.path().join("program.exe");
    let native_arg = native.to_str().expect("utf8 native path");
    let build = run_turbo(&["--edition", "2027", "build", src, "-o", native_arg]);
    assert_success(&build, &format!("build {}", source.display()));

    let aot = Command::new(&native)
        .output()
        .unwrap_or_else(|e| panic!("execute {}: {e}", native.display()));
    assert_success(&aot, &format!("AOT {}", source.display()));
    assert_eq!(aot.stdout, expected, "AOT stdout for {}", source.display());
}

fn assert_inline_source_modes_output(name: &str, source: &str, expected: &[u8]) {
    let dir = tempfile::tempdir().expect("tempdir");
    let source_path = dir.path().join(format!("{name}.tb"));
    std::fs::write(&source_path, source).unwrap_or_else(|e| {
        panic!(
            "write inline usability fixture {}: {e}",
            source_path.display()
        )
    });
    assert_source_modes_output(&source_path, expected);
}

fn assert_usability_fixture(stem: &str) {
    let source = repo().join(format!("tests/usability/{stem}.tb"));
    let expected = std::fs::read(repo().join(format!("tests/usability/{stem}.expected")))
        .unwrap_or_else(|e| panic!("read expected output for usability fixture {stem}: {e}"));
    assert_source_modes_output(&source, &expected);
}

#[test]
fn edition2027_lexical_callable_context_wins_over_global_signature() {
    assert_usability_fixture("shadowed-callback-record");
}

#[test]
fn edition2027_local_push_binding_shadows_statement_field_push_rewrite() {
    assert_inline_source_modes_output(
        "local-push-binding-shadow",
        r#"
type Box = {
  items: number[];
}

function apply(push: (items: number[], value: number) => void): void {
  const box: Box = { items: [] };
  push(box.items, 1);
  print(box.items.length);
}

function main(): void {
  apply((items: number[], value: number) => {
    print(value + 40);
  });
}
"#,
        b"0.0\n",
    );
}

#[test]
fn edition2027_field_receiver_method_push_value_context_is_explicitly_unsupported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source_path = dir.path().join("field-receiver-method-push-value.tb");
    std::fs::write(
        &source_path,
        r#"
type Box = {
  items: number[];
}

function main(): void {
  const box: Box = { items: [1] };
  const length = box.items.push(2);
  print(length);
  print(box.items.length);
}
"#,
    )
    .unwrap_or_else(|e| panic!("write inline field receiver push fixture: {e}"));
    let output = run_turbo(&[
        "--edition",
        "2027",
        "check",
        source_path.to_str().expect("utf8 source path"),
    ]);
    assert_failure_contains(
        &output,
        "field receiver push value context",
        &["cannot call method `push` on type `[float]`"],
    );
}

#[test]
fn edition2027_field_receiver_method_push_typed_array_value_context_is_explicitly_unsupported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source_path = dir
        .path()
        .join("field-receiver-method-push-typed-array-value.tb");
    std::fs::write(
        &source_path,
        r#"
type Box = {
  items: number[];
}

function main(): void {
  const box: Box = { items: [1] };
  const result: number[] = box.items.push(2);
  print(result.length);
  print(box.items.length);
}
"#,
    )
    .unwrap_or_else(|e| panic!("write inline field receiver typed push fixture: {e}"));
    let output = run_turbo(&[
        "--edition",
        "2027",
        "check",
        source_path.to_str().expect("utf8 source path"),
    ]);
    assert_failure_contains(
        &output,
        "field receiver push typed array value context",
        &["cannot call method `push` on type `[float]`"],
    );
}

#[test]
fn edition2027_field_receiver_statement_push_uses_safe_cow_assignment() {
    assert_inline_source_modes_output(
        "field-receiver-statement-push",
        r#"
type Box = {
  items: number[];
}

function main(): void {
  const box: Box = { items: [1] };
  box.items.push(2);
  print(box.items.length);
}
"#,
        b"2.0\n",
    );
}

#[test]
fn edition2027_raw_invoice_records_run_without_constructors_or_expanded_shorthand() {
    assert_usability_fixture("raw-invoice-records");
}

#[test]
fn edition2027_forward_declared_record_call_uses_late_signature_context() {
    assert_usability_fixture("forward-record-call");
}

#[test]
fn edition2027_forward_declared_record_call_lowers_ambiguous_singleton_and_empty_literals() {
    assert_usability_fixture("forward-ambiguous-record-call");
}

#[test]
fn edition2027_function_value_callback_record_arg_uses_callback_context() {
    assert_usability_fixture("callback-record-arg");
}

#[test]
fn edition2027_function_value_callback_lowers_ambiguous_singleton_and_empty_literals() {
    assert_usability_fixture("callback-ambiguous-record-arg");
}

#[test]
fn edition2027_imported_record_call_uses_linked_signature_context() {
    let source = repo().join("tests/usability/imported-record-call/main.tb");
    let expected = std::fs::read(repo().join("tests/usability/imported-record-call/main.expected"))
        .expect("read imported record expected output");
    assert_source_modes_output(&source, &expected);
}

#[test]
fn edition2027_imported_record_call_lowers_ambiguous_singleton_and_empty_literals() {
    let source = repo().join("tests/usability/imported-ambiguous-record-call/main.tb");
    let expected =
        std::fs::read(repo().join("tests/usability/imported-ambiguous-record-call/main.expected"))
            .expect("read imported ambiguous record expected output");
    assert_source_modes_output(&source, &expected);
}

#[test]
fn edition2027_declared_but_uninitialized_binding_is_actionable() {
    let source = repo().join("tests/usability/uninitialized-binding.tb");
    let output = run_turbo(&["--edition", "2027", "check", source.to_str().unwrap()]);
    assert_failure_contains(
        &output,
        "uninitialized binding diagnostic",
        &["requires an initializer", "status", "= <expression>"],
    );
}
