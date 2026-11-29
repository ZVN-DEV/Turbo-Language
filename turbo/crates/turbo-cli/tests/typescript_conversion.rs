#[path = "../src/convert.rs"]
mod convert;

use std::fs;
use std::panic::AssertUnwindSafe;
use std::process::Command;

use convert::{convert_file, convert_source};

fn run_converted_source(name: &str, source: &str) -> String {
    let report = convert_source(std::path::Path::new(name), source).expect("source converts");
    let dir = tempfile::tempdir().expect("tempdir");
    let tb = dir.path().join("snippet.tb");
    fs::write(&tb, &report.output).expect("write converted snippet");
    let output = Command::new(env!("CARGO_BIN_EXE_turbolang"))
        .arg("--edition")
        .arg("2027")
        .arg("run")
        .arg(&tb)
        .output()
        .expect("run converted snippet");
    assert!(
        output.status.success(),
        "turbolang failed\nsource:\n{}\nconverted:\n{}\nstdout:\n{}\nstderr:\n{}",
        source,
        report.output,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("stdout is utf8")
}

#[test]
fn converts_initialized_invoice_fixture_and_generated_turbo_runs() {
    let source = include_str!("conversion/initialized_invoices.ts");
    let report = convert_source(
        std::path::Path::new("tests/conversion/initialized_invoices.ts"),
        source,
    )
    .expect("invoice fixture should convert");

    assert!(report.output.contains("function main(): void"));
    assert!(report.output.contains("print("));
    assert!(report.output.contains("__ts_number_text(summary.count)"));
    assert!(report.output.contains("summary.count"));
    assert!(report.output.contains("summary.firstDouble"));
    assert!(report
        .output
        .contains("Invoice { customer: \"Ada\", amount: 12.5, paid: true }"));
    assert!(report.output.contains("Summary {"));
    assert!(report.output.contains("firstDouble"));
    assert!(report.output.contains("status"));
    assert!(!report.output.contains("console.log"));

    let dir = tempfile::tempdir().expect("tempdir");
    let tb = dir.path().join("invoices.tb");
    fs::write(&tb, &report.output).expect("write converted fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_turbolang"))
        .arg("--edition")
        .arg("2027")
        .arg("run")
        .arg(&tb)
        .output()
        .expect("run converted fixture");
    assert!(
        output.status.success(),
        "turbolang failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "base|2|32.5|25|target\nempty|0|0|0|empty\nboundary|1|10|20|below\nbelow|2|7.75|7|below\n"
    );
}

#[test]
fn refuses_uninitialized_binding_when_no_definite_assignment_rewrite_applies() {
    let source = r#"
function run(): void {
  let status: string;
  console.log(status);
}

run();
"#;
    let err = convert_source(std::path::Path::new("bad.ts"), source).unwrap_err();
    assert!(err.message.contains("uninitialized binding `status`"));
}

#[test]
fn refuses_shared_reference_alias_that_is_mutated() {
    let source = r#"
function run(): void {
  const a: number[] = [];
  const b = a;
  a.push(1);
  console.log(b.length);
}

run();
"#;
    let err = convert_source(std::path::Path::new("alias.ts"), source).unwrap_err();
    assert!(err.message.contains("shared-reference alias `b = a`"));
}

#[test]
fn refuses_mutated_managed_parameters() {
    let source = r#"
function append(xs: number[]): void {
  xs.push(1);
}

append([], 1);
"#;
    let err = convert_source(std::path::Path::new("param.ts"), source).unwrap_err();
    assert!(err.message.contains("mutation of managed parameter `xs`"));
}

#[test]
fn refuses_loose_equality_and_js_coercion() {
    let loose = r#"
function run(): void {
  if (1 == "1") {
    console.log("bad");
  }
}

run();
"#;
    let err = convert_source(std::path::Path::new("loose.ts"), loose).unwrap_err();
    assert!(err.message.contains("loose equality"));

    let coercion = r#"
function run(): void {
  console.log(Number("1"));
}

run();
"#;
    let err = convert_source(std::path::Path::new("coercion.ts"), coercion).unwrap_err();
    assert!(err.message.contains("coercion"));
}

#[test]
fn convert_file_is_dry_run_by_default_and_create_new_for_tb_destination() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ts = dir.path().join("hello.ts");
    let tb = dir.path().join("hello.tb");
    fs::write(
        &ts,
        r#"function greet(name: string): void { console.log(`hi ${name}`); }
greet("Ada");
"#,
    )
    .expect("write ts fixture");

    let dry = convert_file(&ts, None).expect("dry-run conversion");
    assert!(dry.destination.is_none());
    assert!(!tb.exists());
    assert!(dry.output.contains("function main(): void"));

    let written = convert_file(&ts, Some(&tb)).expect("write conversion");
    assert_eq!(written.destination.as_deref(), Some(tb.as_path()));
    assert_eq!(fs::read_to_string(&tb).expect("read tb"), written.output);

    let err = convert_file(&ts, Some(&tb)).unwrap_err();
    assert!(err.message.contains("refusing to overwrite"));
}

#[test]
fn refuses_source_declared_main_because_typescript_does_not_autoexecute_it() {
    let source = r#"
function main(): void {
  console.log("should not auto-run");
}
"#;
    let err = convert_source(std::path::Path::new("main.ts"), source).unwrap_err();
    assert!(err.message.contains("function main"));
    assert!(err.message.contains("JavaScript does not auto-execute"));
}

#[test]
fn console_lowering_does_not_rewrite_string_literals_or_comments() {
    let source = r#"
function say(text: string): void {
  // console.log("comment only");
  console.log(text);
}

say("console.log(");
"#;
    let report = convert_source(std::path::Path::new("literal.ts"), source).unwrap();
    assert!(report.output.contains("print(text)"));
    assert!(report.output.contains("\"console.log(\""));
    assert!(!report.output.contains("print(\"comment only\")"));
}

#[test]
fn export_stripping_does_not_mutate_string_literals() {
    let source = r#"
function say(): void {
  console.log("export keep");
}

say();
"#;
    let report = convert_source(std::path::Path::new("export_literal.ts"), source).unwrap();
    assert!(report.output.contains("\"export keep\""));
    assert!(report.output.contains("print(\"export keep\")"));
}

#[test]
fn double_quoted_ts_strings_do_not_interpolate_braces() {
    let source = r#"
function run(value: string): void {
  console.log("{value}");
}

run("x");
"#;
    let stdout = run_converted_source("literal_braces.ts", source);
    assert_eq!(stdout, "{value}\n");
}

#[test]
fn double_quoted_json_strings_keep_literal_braces_and_quotes() {
    let source = r#"
function run(): void {
  console.log("{\"a\":1}");
}

run();
"#;
    let stdout = run_converted_source("json_string.ts", source);
    assert_eq!(stdout, "{\"a\":1}\n");
}

#[test]
fn double_quoted_strings_preserve_escaped_backslashes_and_braces() {
    let source = r#"
function run(): void {
  console.log("C:\\temp\\{file\\}");
}

run();
"#;
    let stdout = run_converted_source("escaped_backslashes.ts", source);
    assert_eq!(stdout, "C:\\temp\\{file\\}\n");
}

#[test]
fn double_quoted_strings_preserve_non_ascii_comments_quotes_and_backslashes() {
    let source = r#"
// comentário with emoji 🚀 and braces {not_interpolation}
function run(): void {
  console.log("café \"quote\" C:\\temp");
}

run();
"#;
    let stdout = run_converted_source("non_ascii_string.ts", source);
    assert_eq!(stdout, "café \"quote\" C:\\temp\n");
}

#[test]
fn refuses_control_characters_decoded_from_ts_string_literals() {
    let source = r#"
function run(): void {
  console.log("\u0001");
}

run();
"#;
    let err = convert_source(std::path::Path::new("control_char.ts"), source).unwrap_err();
    assert!(err.message.contains("control character U+0001"));
}

#[test]
fn unsupported_non_ascii_identifier_reports_error_without_panicking() {
    let source = r#"
function run(): void {
  const café = 1;
  console.log(café);
}

run();
"#;
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        convert_source(std::path::Path::new("non_ascii_identifier.ts"), source)
    }));
    let err = result.expect("conversion should not panic").unwrap_err();
    assert!(err.message.contains("generated Turbo"));
    assert!(err.span.is_none());
}

#[test]
fn refuses_console_log_reference_and_null_stringification() {
    let array = r#"
function run(): void {
  console.log([1, 2]);
}

run();
"#;
    let err = convert_source(std::path::Path::new("console_array.ts"), array).unwrap_err();
    assert!(err
        .message
        .contains("console.log argument has unknown/reference"));

    let record = r#"
type Box = { items: number[] };

function run(): void {
  const box: Box = { items: [] };
  console.log(box);
}

run();
"#;
    let err = convert_source(std::path::Path::new("console_record.ts"), record).unwrap_err();
    assert!(err
        .message
        .contains("console.log argument has unknown/reference"));

    let null = r#"
function run(): void {
  console.log(null);
}

run();
"#;
    let err = convert_source(std::path::Path::new("console_null.ts"), null).unwrap_err();
    assert!(err
        .message
        .contains("console.log argument has unknown/reference"));
}

#[test]
fn refuses_closure_captures_inside_mutating_forms() {
    let source = r#"
function run(values: number[], sink: number[], outer: number): void {
  const out = values.map((x) => {
    sink.push(outer);
    return x;
  });
  console.log("done");
}

run([1], [], 2);
"#;
    let err = convert_source(std::path::Path::new("closure_capture_push.ts"), source).unwrap_err();
    assert!(err
        .message
        .contains("closures that capture outer variables"));
    assert!(err.message.contains("outer"));
    assert!(err.message.contains("sink"));
}

#[test]
fn permits_closure_local_bindings_without_treating_them_as_captures() {
    let source = r#"
function run(values: number[]): void {
  const out = values.map((x) => {
    const local = x + 1;
    return local;
  });
  console.log("done");
}

run([1]);
"#;
    let report = convert_source(std::path::Path::new("closure_local.ts"), source).unwrap();
    assert!(report.output.contains("const local = x + 1"));
}

#[test]
fn refuses_unknown_identifiers_inside_closure_fail_closed() {
    let source = r#"
function run(values: number[]): void {
  const out = values.map((x) => missing + x);
  console.log("done");
}

run([1]);
"#;
    let err = convert_source(std::path::Path::new("closure_unknown.ts"), source).unwrap_err();
    assert!(err
        .message
        .contains("closures that capture outer variables"));
    assert!(err.message.contains("missing"));
}

#[test]
fn generated_turbo_parse_errors_do_not_report_fake_source_spans() {
    let err = convert_source(std::path::Path::new("bad_syntax.ts"), "const x =;\n").unwrap_err();
    assert!(err.span.is_none(), "unexpected fake source span: {err:?}");
    assert!(err.message.contains("generated Turbo after synthetic"));
}

#[test]
fn refuses_indirect_alias_when_root_is_mutated() {
    let source = r#"
type Box = { items: number[] };

function run(): void {
  const box: Box = { items: [] };
  const alias = box.items;
  box.items.push(1);
  console.log(alias.length);
}

run();
"#;
    let err = convert_source(std::path::Path::new("indirect_alias.ts"), source).unwrap_err();
    assert!(err.message.contains("shared-reference alias `alias = box`"));
}

#[test]
fn refuses_loose_equality_without_requiring_spaces() {
    let source = r#"
function run(a: number, b: number): void {
  if (a==b) {
    console.log("bad");
  }
}

run(1, 1);
"#;
    let err = convert_source(std::path::Path::new("loose_no_spaces.ts"), source).unwrap_err();
    assert!(err.message.contains("loose equality"));
}

#[test]
fn refuses_outer_alias_mutation_inside_child_scope() {
    let source = r#"
function run(flag: boolean): void {
  const a: number[] = [];
  const b = a;
  if (flag) {
    a.push(1);
  }
  console.log(b.length);
}

run(true);
"#;
    let err = convert_source(std::path::Path::new("child_alias.ts"), source).unwrap_err();
    assert!(err.message.contains("shared-reference alias `b = a`"));
}

#[test]
fn refuses_outer_alias_assignment_created_inside_branch_then_root_mutates() {
    let source = r#"
function run(flag: boolean): void {
  const a: number[] = [];
  let b: number[] = [];
  if (flag) {
    b = a;
  }
  a.push(1);
  console.log(b.length);
}

run(true);
"#;
    let err =
        convert_source(std::path::Path::new("branch_assignment_alias.ts"), source).unwrap_err();
    assert!(err.message.contains("shared-reference alias `b = a`"));
}

#[test]
fn inner_shadow_alias_assignment_does_not_erase_outer_alias_fact() {
    let source = r#"
function run(flag: boolean): void {
  const a: number[] = [];
  const b = a;
  if (flag) {
    let b: number[] = [];
    b = [];
  }
  a.push(1);
  console.log(b.length);
}

run(true);
"#;
    let err = convert_source(std::path::Path::new("shadow_alias.ts"), source).unwrap_err();
    assert!(err
        .message
        .contains("shadows a reference-tracked outer binding"));
}

#[test]
fn refuses_inner_shadow_alias_that_would_clobber_outer_alias_fact() {
    let source = r#"
function run(flag: boolean): void {
  const a: number[] = [];
  const c: number[] = [];
  const b = a;
  if (flag) {
    const b = c;
    console.log(b.length);
  }
  a.push(1);
  console.log(b.length);
}

run(true);
"#;
    let err = convert_source(std::path::Path::new("shadow_alias_clobber.ts"), source).unwrap_err();
    assert!(err
        .message
        .contains("shadows a reference-tracked outer binding"));
}

#[test]
fn refuses_for_of_binding_that_would_clobber_outer_alias_fact() {
    let source = r#"
function run(rows: number[][]): void {
  const a: number[] = [];
  const c: number[] = [];
  const b = a;
  for (let b of rows) {
    b = c;
  }
  a.push(1);
  console.log(b.length);
}

run([[0]]);
"#;
    let err = convert_source(std::path::Path::new("for_of_shadow_alias.ts"), source).unwrap_err();
    assert!(err
        .message
        .contains("shadows a reference-tracked outer binding"));
}

#[test]
fn permits_normal_for_of_binding_when_it_does_not_shadow_tracked_reference() {
    let source = r#"
function run(values: number[]): void {
  let total = 0;
  for (const value of values) {
    total += value;
  }
  console.log("done");
}

run([1, 2]);
"#;
    let report = convert_source(std::path::Path::new("normal_for_of.ts"), source).unwrap();
    assert!(report.output.contains("for (const value of values)"));
}

#[test]
fn refuses_returned_record_or_array_that_embeds_managed_parameter() {
    let record = r#"
type Box = { items: number[] };

function wrap(xs: number[]): Box {
  return { items: xs };
}

const a: number[] = [];
const box = wrap(a);
a.push(1);
console.log(box.items.length);
"#;
    let err = convert_source(std::path::Path::new("return_record_alias.ts"), record).unwrap_err();
    assert!(err
        .message
        .contains("return value embeds an existing JavaScript reference"));

    let array = r#"
function wrap(xs: number[]): number[][] {
  return [xs];
}

wrap([]);
"#;
    let err = convert_source(std::path::Path::new("return_array_alias.ts"), array).unwrap_err();
    assert!(err
        .message
        .contains("return value embeds an existing JavaScript reference"));
}

#[test]
fn refuses_record_binding_that_embeds_existing_reference_then_root_mutates() {
    let source = r#"
type Box = { items: number[] };

function run(): void {
  const a: number[] = [];
  const box: Box = { items: a };
  a.push(2);
  console.log(box.items.length);
}

run();
"#;
    let err = convert_source(std::path::Path::new("record_embed_alias.ts"), source).unwrap_err();
    assert!(err.message.contains("shared-reference alias `box = a`"));
}

#[test]
fn refuses_index_alias_for_nested_references() {
    let source = r#"
function run(): void {
  const rows: number[][] = [[1]];
  const row = rows[0];
  row[0] = 2;
  console.log(rows[0][0]);
}

run();
"#;
    let err = convert_source(std::path::Path::new("index_alias.ts"), source).unwrap_err();
    assert!(err.message.contains("shared-reference alias `row = rows`"));
}

#[test]
fn refuses_assignment_that_creates_alias_before_mutation() {
    let source = r#"
function run(): void {
  const a: number[] = [];
  let b: number[] = [];
  b = a;
  a.push(1);
  console.log(b.length);
}

run();
"#;
    let err = convert_source(std::path::Path::new("assignment_alias.ts"), source).unwrap_err();
    assert!(err.message.contains("shared-reference alias `b = a`"));
}

#[test]
fn refuses_reference_conditional_alias_that_would_diverge_under_cow() {
    let source = r#"
function run(): void {
  const a: number[] = [1];
  const b: number[] = true ? a : [2];
  b[0] = 3;
  if (a[0] === 3) {
    console.log("shared");
  }
}

run();
"#;
    let err = convert_source(std::path::Path::new("conditional_alias.ts"), source).unwrap_err();
    assert!(err
        .message
        .contains("chooses between JavaScript reference values"));
}

#[test]
fn refuses_embedded_reference_conditional_binding_that_would_diverge_under_cow() {
    let source = r#"
type Box = { items: number[] };

function run(): void {
  const a: number[] = [1];
  const box: Box = { items: true ? a : [2] };
  box.items[0] = 3;
  console.log(a[0]);
}

run();
"#;
    let err = convert_source(
        std::path::Path::new("embedded_conditional_binding.ts"),
        source,
    )
    .unwrap_err();
    assert!(err
        .message
        .contains("chooses between JavaScript reference values"));
}

#[test]
fn refuses_embedded_reference_null_coalescing_binding_that_would_diverge_under_cow() {
    let source = r#"
type Box = { items: number[] };

function run(): void {
  const a: number[] = [1];
  const box: Box = { items: a ?? [2] };
  box.items[0] = 3;
  console.log(a[0]);
}

run();
"#;
    let err =
        convert_source(std::path::Path::new("embedded_nullish_binding.ts"), source).unwrap_err();
    assert!(err
        .message
        .contains("chooses between JavaScript reference values"));
}

#[test]
fn refuses_reference_conditional_return_that_would_diverge_under_cow() {
    let source = r#"
function pick(flag: boolean, a: number[]): number[] {
  return flag ? a : [];
}

function run(): void {
  const a: number[] = [1];
  const b = pick(true, a);
  b[0] = 2;
  console.log(a[0]);
}

run();
"#;
    let err = convert_source(std::path::Path::new("conditional_return.ts"), source).unwrap_err();
    assert!(err
        .message
        .contains("chooses between JavaScript reference values"));
}

#[test]
fn refuses_reference_null_coalescing_return_that_would_diverge_under_cow() {
    let source = r#"
function pick(a: number[]): number[] {
  return a ?? [];
}

function run(): void {
  const a: number[] = [1];
  const b = pick(a);
  b[0] = 2;
  console.log(a[0]);
}

run();
"#;
    let err = convert_source(std::path::Path::new("nullish_return.ts"), source).unwrap_err();
    assert!(err
        .message
        .contains("chooses between JavaScript reference values"));
}

#[test]
fn refuses_embedded_reference_conditional_return_that_would_diverge_under_cow() {
    let source = r#"
type Box = { items: number[] };

function pick(flag: boolean, a: number[]): Box {
  return { items: flag ? a : [2] };
}

function run(): void {
  const a: number[] = [1];
  const box = pick(true, a);
  box.items[0] = 3;
  console.log(a[0]);
}

run();
"#;
    let err = convert_source(
        std::path::Path::new("embedded_conditional_return.ts"),
        source,
    )
    .unwrap_err();
    assert!(err
        .message
        .contains("chooses between JavaScript reference values"));
}

#[test]
fn refuses_embedded_reference_null_coalescing_return_that_would_diverge_under_cow() {
    let source = r#"
type Box = { items: number[] };

function pick(a: number[]): Box {
  return { items: a ?? [2] };
}

function run(): void {
  const a: number[] = [1];
  const box = pick(a);
  box.items[0] = 3;
  console.log(a[0]);
}

run();
"#;
    let err =
        convert_source(std::path::Path::new("embedded_nullish_return.ts"), source).unwrap_err();
    assert!(err
        .message
        .contains("chooses between JavaScript reference values"));
}

#[test]
fn permits_numeric_conditional_alias_free_values() {
    let source = r#"
function run(flag: boolean): void {
  const a = flag ? 1 : 2;
  console.log("done");
}

run(true);
"#;
    let report = convert_source(std::path::Path::new("numeric_conditional.ts"), source).unwrap();
    assert!(report.output.contains("const a = flag ? 1 : 2"));
}

#[test]
fn refuses_multi_reference_embedding() {
    let source = r#"
type Pair = { left: number[]; right: number[] };

function run(): void {
  const a: number[] = [];
  const b: number[] = [];
  const pair: Pair = { left: a, right: b };
  console.log(pair.left.length);
}

run();
"#;
    let err = convert_source(std::path::Path::new("multi_embed.ts"), source).unwrap_err();
    assert!(err
        .message
        .contains("embeds multiple existing JavaScript references"));
}

#[test]
fn refuses_native_calls_types_and_reserved_name_collisions() {
    let native_call = r#"
function run(): void {
  print("native");
}

run();
"#;
    let err = convert_source(std::path::Path::new("native_call.ts"), native_call).unwrap_err();
    assert!(err.message.contains("native Turbo call `print()`"));

    let native_type = r#"
function run(value: i64): void {
  console.log(value);
}

run(1);
"#;
    let err = convert_source(std::path::Path::new("native_type.ts"), native_type).unwrap_err();
    assert!(err.message.contains("native Turbo type `i64`"));

    let collision = r#"
function run(): void {
  const push = 1;
  console.log(push);
}

run();
"#;
    let err = convert_source(std::path::Path::new("reserved_binding.ts"), collision).unwrap_err();
    assert!(err.message.contains("reserved by the TypeScript converter"));
}

#[test]
fn permits_primitive_aliases_and_string_returns() {
    let source = r#"
function echo(value: string): string {
  const alias = value;
  return alias;
}

console.log(echo("ok"));
"#;
    let report = convert_source(std::path::Path::new("primitive_alias.ts"), source).unwrap();
    assert!(report.output.contains("return alias"));
    assert!(report.output.contains("print(echo(\"ok\"))"));
}
