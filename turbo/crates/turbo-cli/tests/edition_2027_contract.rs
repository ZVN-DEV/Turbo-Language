use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn fixture_root() -> PathBuf {
    repo().join("tests/edition2027")
}

fn compiler() -> &'static str {
    env!("CARGO_BIN_EXE_turbolang")
}

fn read_expected(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("read expected {}: {e}", path.display()))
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
    assert!(
        needles
            .iter()
            .any(|needle| haystack.contains(&needle.to_lowercase())),
        "{context} did not mention any of {needles:?}\n{haystack}"
    );
}

fn assert_positive_fixture(source: &Path, expected: &Path) {
    assert_source_modes_output(source, "2027", &read_expected(expected));
}

fn assert_source_modes_output(source: &Path, edition: &str, expected: &[u8]) {
    let src = source.to_str().expect("utf8 fixture path");

    let check = run_turbo(&["--edition", edition, "check", src]);
    assert_success(&check, &format!("check {}", source.display()));

    let run = run_turbo(&["--edition", edition, "run", src]);
    assert_success(&run, &format!("run {}", source.display()));
    assert_eq!(run.stdout, expected, "JIT stdout for {}", source.display());

    let dir = tempfile::tempdir().expect("tempdir");
    let native = dir.path().join("program.exe");
    let native_arg = native.to_str().expect("utf8 temp path");
    let build = run_turbo(&["--edition", edition, "build", src, "-o", native_arg]);
    assert_success(&build, &format!("build {}", source.display()));

    let aot = Command::new(&native)
        .output()
        .unwrap_or_else(|e| panic!("execute {}: {e}", native.display()));
    assert_success(&aot, &format!("AOT {}", source.display()));
    assert_eq!(aot.stdout, expected, "AOT stdout for {}", source.display());
}

macro_rules! positive_fixture_test {
    ($name:ident, $source:literal, $expected:literal) => {
        #[test]
        fn $name() {
            let root = fixture_root();
            assert_positive_fixture(&root.join($source), &root.join($expected));
        }
    };
}

positive_fixture_test!(
    edition2027_entry_matches_oracle,
    "positive/entry.tb",
    "positive/entry.expected"
);
positive_fixture_test!(
    edition2027_const_binding_matches_oracle,
    "positive/constant-binding.tb",
    "positive/constant-binding.expected"
);
positive_fixture_test!(
    edition2027_let_reassignment_matches_oracle,
    "positive/mutable-binding.tb",
    "positive/mutable-binding.expected"
);
positive_fixture_test!(
    edition2027_primitive_aliases_match_oracle,
    "positive/primitive-names.tb",
    "positive/primitive-names.expected"
);
positive_fixture_test!(
    edition2027_number_defaults_to_binary64,
    "positive/number-default.tb",
    "positive/number-default.expected"
);
positive_fixture_test!(
    edition2027_number_modulo_matches_oracle,
    "positive/number-modulo.tb",
    "positive/number-modulo.expected"
);
positive_fixture_test!(
    edition2027_array_type_and_length_match_oracle,
    "positive/array-types.tb",
    "positive/array-types.expected"
);
positive_fixture_test!(
    edition2027_split_infers_string_array,
    "positive/split-inference.tb",
    "positive/split-inference.expected"
);
positive_fixture_test!(
    edition2027_function_declaration_matches_oracle,
    "positive/function-declaration.tb",
    "positive/function-declaration.expected"
);
positive_fixture_test!(
    edition2027_function_call_matches_oracle,
    "positive/function-calls.tb",
    "positive/function-calls.expected"
);
positive_fixture_test!(
    edition2027_early_return_matches_oracle,
    "positive/early-return.tb",
    "positive/early-return.expected"
);
positive_fixture_test!(
    edition2027_arrow_function_matches_oracle,
    "positive/arrow-functions.tb",
    "positive/arrow-functions.expected"
);
positive_fixture_test!(
    edition2027_callback_type_matches_oracle,
    "positive/function-values.tb",
    "positive/function-values.expected"
);
positive_fixture_test!(
    edition2027_if_else_matches_oracle,
    "positive/if-else.tb",
    "positive/if-else.expected"
);
positive_fixture_test!(
    edition2027_ternary_matches_oracle,
    "positive/conditional-value.tb",
    "positive/conditional-value.expected"
);
positive_fixture_test!(
    edition2027_while_loop_matches_oracle,
    "positive/while-loop.tb",
    "positive/while-loop.expected"
);
positive_fixture_test!(
    edition2027_classic_for_matches_oracle,
    "positive/counting-loop.tb",
    "positive/counting-loop.expected"
);
positive_fixture_test!(
    edition2027_for_of_matches_oracle,
    "positive/for-of.tb",
    "positive/for-of.expected"
);
positive_fixture_test!(
    edition2027_string_for_of_yields_unicode_scalars,
    "positive/string-for-of.tb",
    "positive/string-for-of.expected"
);

#[test]
fn edition2027_string_for_of_rejects_wasm() {
    let source = fixture_root().join("positive/string-for-of.tb");
    let dir = tempfile::tempdir().unwrap();
    let wasm = dir.path().join("program.wasm");
    let out = run_turbo(&[
        "--edition",
        "2027",
        "build",
        source.to_str().unwrap(),
        "--target",
        "wasm",
        "-o",
        wasm.to_str().unwrap(),
    ]);
    assert_failure_contains(
        &out,
        "string iteration on wasm",
        &["does not support string iteration"],
    );
    assert!(!wasm.exists());
}

positive_fixture_test!(
    edition2027_break_continue_matches_oracle,
    "positive/break-continue.tb",
    "positive/break-continue.expected"
);
positive_fixture_test!(
    edition2027_template_string_matches_oracle,
    "positive/template-strings.tb",
    "positive/template-strings.expected"
);
positive_fixture_test!(
    edition2027_record_alias_matches_oracle,
    "positive/records.tb",
    "positive/records.expected"
);
positive_fixture_test!(
    edition2027_record_structural_aliases_match_oracle,
    "positive/record-structural.tb",
    "positive/record-structural.expected"
);
positive_fixture_test!(
    edition2027_destructuring_matches_oracle,
    "positive/destructuring.tb",
    "positive/destructuring.expected"
);
positive_fixture_test!(
    edition2027_discarded_map_filter_do_not_mutate,
    "positive/pure-transforms.tb",
    "positive/pure-transforms.expected"
);
positive_fixture_test!(
    edition2027_number_map_filter_values_use_number_callback_abi,
    "positive/number-map-filter-values.tb",
    "positive/number-map-filter-values.expected"
);
positive_fixture_test!(
    edition2027_map_callback_infers_helper_field_and_index_number_returns,
    "positive/callback-map-return-inference.tb",
    "positive/callback-map-return-inference.expected"
);
positive_fixture_test!(
    edition2027_number_helpers_inline_final_return_and_terminal_guard_shapes,
    "positive/number-inline-return-shapes.tb",
    "positive/number-inline-return-shapes.expected"
);
positive_fixture_test!(
    edition2027_inline_rejects_nested_return_control_flow,
    "positive/inline-rejects-nested-control-flow.tb",
    "positive/inline-rejects-nested-control-flow.expected"
);
positive_fixture_test!(
    edition2027_number_modulus_matches_binary64_remainder_contract,
    "positive/number-modulus.tb",
    "positive/number-modulus.expected"
);
positive_fixture_test!(
    edition2027_push_mutates_receiver_returns_length_and_isolates_alias,
    "positive/push.tb",
    "positive/push.expected"
);
positive_fixture_test!(
    edition2027_named_export_import_matches_oracle,
    "positive/modules/main.tb",
    "positive/modules/main.expected"
);
positive_fixture_test!(
    edition2027_cross_module_structural_record_aliases_match_by_shape,
    "positive/cross-module-structural-record/main.tb",
    "positive/cross-module-structural-record/main.expected"
);
positive_fixture_test!(
    edition2027_nullable_matches_oracle,
    "positive/nullable.tb",
    "positive/nullable.expected"
);
positive_fixture_test!(
    edition2027_optional_nonnull_string_initializer_wraps_consistently,
    "positive/optional-nonnull-string.tb",
    "positive/optional-nonnull-string.expected"
);
positive_fixture_test!(
    edition2027_native_u32_preserves_integer_division,
    "positive/native-control.tb",
    "positive/native-control.expected"
);
positive_fixture_test!(
    edition2027_arguments_evaluate_once_left_to_right,
    "positive/argument-order.tb",
    "positive/argument-order.expected"
);
positive_fixture_test!(
    edition2027_classic_for_continue_runs_step,
    "positive/classic-for-step-continue.tb",
    "positive/classic-for-step-continue.expected"
);
positive_fixture_test!(
    edition2027_classic_for_condition_reevaluates,
    "positive/classic-for-condition-reevaluates.tb",
    "positive/classic-for-condition-reevaluates.expected"
);
positive_fixture_test!(
    edition2027_object_literal_fields_evaluate_in_source_order,
    "positive/object-field-order.tb",
    "positive/object-field-order.expected"
);
positive_fixture_test!(
    edition2027_object_literal_fields_keep_source_order_even_when_layout_sorts,
    "positive/object-field-order-sorted-layout.tb",
    "positive/object-field-order-sorted-layout.expected"
);
positive_fixture_test!(
    edition2027_push_statement_mutates_receiver,
    "positive/push-statement.tb",
    "positive/push-statement.expected"
);
positive_fixture_test!(
    edition2027_push_then_index_uses_updated_array_length,
    "positive/push-index-static-length.tb",
    "positive/push-index-static-length.expected"
);
positive_fixture_test!(
    edition2027_inner_array_shadow_restore_uses_correct_binding_and_length,
    "positive/array-shadow-restore.tb",
    "positive/array-shadow-restore.expected"
);
positive_fixture_test!(
    edition2027_discarded_string_transform_does_not_mutate,
    "positive/string-transform-discard.tb",
    "positive/string-transform-discard.expected"
);
positive_fixture_test!(
    edition2027_imported_legacy_library_keeps_legacy_integer_meaning,
    "positive/imports-legacy-library/main.tb",
    "positive/imports-legacy-library/main.expected"
);
positive_fixture_test!(
    edition2027_imported_legacy_void_helper_preserves_integer_and_array_meaning,
    "positive/imports-legacy-void-helper/main.tb",
    "positive/imports-legacy-void-helper/main.expected"
);
positive_fixture_test!(
    edition2027_imported_legacy_structs_named_like_aliases_remain_struct_params,
    "positive/imports-legacy-alias-named-structs/main.tb",
    "positive/imports-legacy-alias-named-structs/main.expected"
);
positive_fixture_test!(
    edition2027_private_helpers_with_same_name_remain_module_scoped,
    "positive/two-private-helpers/main.tb",
    "positive/two-private-helpers/main.expected"
);
positive_fixture_test!(
    edition2027_private_helper_mangling_preserves_local_shadow_binding,
    "positive/private-helper-shadow/main.tb",
    "positive/private-helper-shadow/main.expected"
);
positive_fixture_test!(
    edition2027_callback_return_from_helper_call_uses_number_abi,
    "positive/callback-helper-return.tb",
    "positive/callback-helper-return.expected"
);
positive_fixture_test!(
    edition2027_final_return_helper_call_inside_loop_does_not_return_from_caller,
    "positive/final-return-helper-call-in-loop.tb",
    "positive/final-return-helper-call-in-loop.expected"
);
positive_fixture_test!(
    edition2027_callback_return_from_index_uses_number_abi,
    "positive/callback-index-return.tb",
    "positive/callback-index-return.expected"
);
positive_fixture_test!(
    edition2027_callback_return_from_field_uses_number_abi,
    "positive/callback-field-return.tb",
    "positive/callback-field-return.expected"
);
positive_fixture_test!(
    edition2027_callback_captured_number_through_apply_uses_number_abi,
    "positive/callback-captured-apply.tb",
    "positive/callback-captured-apply.expected"
);
positive_fixture_test!(
    edition2027_imported_closures_with_same_byte_offsets_keep_distinct_metadata,
    "positive/imported-closure-byte-offset/main.tb",
    "positive/imported-closure-byte-offset/main.expected"
);
positive_fixture_test!(
    edition2027_transitive_2027_leaf_through_2026_wrapper_keeps_leaf_edition,
    "positive/transitive-2027-leaf-through-2026-wrapper/main.tb",
    "positive/transitive-2027-leaf-through-2026-wrapper/main.expected"
);
positive_fixture_test!(
    edition2027_transitive_2026_leaf_through_2027_wrapper_keeps_leaf_edition,
    "positive/transitive-2026-leaf-through-2027-wrapper/main.tb",
    "positive/transitive-2026-leaf-through-2027-wrapper/main.expected"
);
positive_fixture_test!(
    edition2027_const_value_mutation_allows_fields_and_indices_and_cow_isolates_alias,
    "positive/const-value-mutation-cow.tb",
    "positive/const-value-mutation-cow.expected"
);
positive_fixture_test!(
    edition2027_native_literal_context_is_symmetric_left_and_right,
    "positive/native-literal-symmetric-context.tb",
    "positive/native-literal-symmetric-context.expected"
);
positive_fixture_test!(
    edition2027_classic_for_shadow_restores_outer_binding,
    "positive/classic-for-shadow-restore.tb",
    "positive/classic-for-shadow-restore.expected"
);
positive_fixture_test!(
    edition2027_same_shape_record_aliases_are_structurally_compatible,
    "positive/structural-same-shape-aliases.tb",
    "positive/structural-same-shape-aliases.expected"
);
positive_fixture_test!(
    edition2027_native_u32_record_field_gives_literal_native_context,
    "positive/native-u32-record-field.tb",
    "positive/native-u32-record-field.expected"
);

macro_rules! negative_fixture_test {
    ($name:ident, $source:literal, [$($needle:literal),+ $(,)?]) => {
        #[test]
        fn $name() {
            let path = fixture_root().join($source);
            let src = path.to_str().expect("utf8 fixture path");
            let output = run_turbo(&["--edition", "2027", "check", src]);
            assert_failure_contains(&output, &format!("check {}", path.display()), &[$($needle),+]);
        }
    };
}

negative_fixture_test!(
    edition2027_rejects_const_reassignment,
    "negative/const-reassignment.tb",
    ["const", "reassign", "immutable"]
);
negative_fixture_test!(
    edition2027_rejects_readonly_push,
    "negative/readonly-mutation.tb",
    ["readonly", "push", "mutat"]
);
negative_fixture_test!(
    edition2027_rejects_record_missing_field,
    "negative/record-missing-field.tb",
    ["missing", "age"]
);
negative_fixture_test!(
    edition2027_rejects_record_extra_field,
    "negative/record-extra-field.tb",
    ["extra", "age", "unknown field"]
);
negative_fixture_test!(
    edition2027_rejects_record_incompatible_field,
    "negative/record-incompatible-field.tb",
    ["age", "number", "string"]
);
negative_fixture_test!(
    edition2027_keeps_nominal_structs_nominal,
    "negative/record-nominal-struct.tb",
    ["type annotation", "record", "nominal"]
);
negative_fixture_test!(
    edition2027_rejects_nonboolean_condition,
    "negative/nonboolean-condition.tb",
    ["boolean", "condition"]
);
negative_fixture_test!(
    edition2027_rejects_untyped_ambiguous_callback,
    "negative/untyped-ambiguous-callback.tb",
    ["callback", "type", "ambiguous"]
);
negative_fixture_test!(
    edition2027_rejects_malformed_template,
    "negative/malformed-template.tb",
    ["template", "unterminated", "expected"]
);
negative_fixture_test!(
    edition2027_rejects_private_import,
    "negative/private-import/main.tb",
    ["export", "private", "helper"]
);
negative_fixture_test!(
    edition2027_rejects_fractional_index,
    "negative/fractional-index.tb",
    ["index", "integer", "fraction"]
);
negative_fixture_test!(
    edition2027_rejects_out_of_bounds_index,
    "negative/out-of-bounds-index.tb",
    ["bounds", "index"]
);
negative_fixture_test!(
    edition2027_rejects_nonfinite_index,
    "negative/nonfinite-index.tb",
    ["finite", "index", "nan"]
);
negative_fixture_test!(
    edition2027_rejects_infinite_index,
    "negative/infinite-index.tb",
    ["finite", "index", "infinite"]
);
negative_fixture_test!(
    edition2027_rejects_javascript_console_global,
    "negative/console-global.tb",
    ["console", "undefined", "not found"]
);
negative_fixture_test!(
    edition2027_rejects_native_integer_truthiness_in_while,
    "negative/while-native-int-truthy-next.tb",
    ["boolean", "condition", "truth"]
);

#[test]
fn edition2027_project_config_selects_edition_without_cli_flag() {
    let root = fixture_root();
    let src = root.join("positive/entry.tb");
    let expected = read_expected(&root.join("positive/entry.expected"));
    let run = run_turbo(&["run", src.to_str().unwrap()]);
    assert_success(&run, "run through turbo.toml edition config");
    assert_eq!(run.stdout, expected);
}

#[test]
fn edition2027_legacy_mode_rejects_new_surface_syntax() {
    let path = fixture_root().join("positive/entry.tb");
    let output = run_turbo(&["--edition", "2026", "check", path.to_str().unwrap()]);
    assert_failure_contains(
        &output,
        "legacy check of edition2027 syntax",
        &["function", "edition", "expected"],
    );
}

#[test]
fn edition2027_unknown_cli_edition_is_rejected() {
    let path = fixture_root().join("positive/entry.tb");
    let output = run_turbo(&["--edition", "2099", "check", path.to_str().unwrap()]);
    assert_failure_contains(&output, "unknown edition", &["edition", "2099", "unknown"]);
}

#[test]
fn edition2027_global_edition_flag_is_separate_from_program_args() {
    let root = fixture_root();
    let source = root.join("positive/program-args.tb");
    let expected = read_expected(&root.join("positive/program-args.expected"));
    let src = source.to_str().unwrap();

    let check = run_turbo(&["--edition", "2027", "check", src]);
    assert_success(&check, "check program args fixture");

    let run = run_turbo(&["--edition", "2027", "run", src, "--", "alpha", "--edition"]);
    assert_success(&run, "run program args fixture");
    assert_eq!(run.stdout, expected, "JIT program args stdout");

    let dir = tempfile::tempdir().expect("tempdir");
    let native = dir.path().join("program_args.exe");
    let native_arg = native.to_str().unwrap();
    let build = run_turbo(&["--edition", "2027", "build", src, "-o", native_arg]);
    assert_success(&build, "build program args fixture");
    let aot = Command::new(&native)
        .args(["alpha", "--edition"])
        .output()
        .expect("execute program args fixture");
    assert_success(&aot, "AOT program args fixture");
    assert_eq!(aot.stdout, expected, "AOT program args stdout");
}

#[test]
fn edition2027_formatter_accepts_canonical_surface() {
    let path = fixture_root().join("format/canonical.tb");
    let output = run_turbo(&[
        "--edition",
        "2027",
        "fmt",
        "--check",
        path.to_str().unwrap(),
    ]);
    assert_success(&output, "fmt --check canonical 2027 fixture");
}

#[test]
fn edition2027_formatter_rewrites_messy_surface_to_canonical_form() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("messy.tb");
    let canonical = fixture_root().join("format/canonical.tb");
    std::fs::copy(fixture_root().join("format/messy.tb"), &source).expect("copy messy fixture");

    let check = run_turbo(&[
        "--edition",
        "2027",
        "fmt",
        "--check",
        source.to_str().unwrap(),
    ]);
    assert_failure_contains(
        &check,
        "fmt --check messy 2027 fixture",
        &["format", "check"],
    );

    let formatted = run_turbo(&["--edition", "2027", "fmt", source.to_str().unwrap()]);
    assert_success(&formatted, "fmt messy 2027 fixture");
    assert_eq!(
        std::fs::read_to_string(&source).expect("read formatted"),
        std::fs::read_to_string(canonical).expect("read canonical")
    );
}

#[test]
fn legacy2026_still_accepts_native_integer_truthiness_in_while() {
    let root = fixture_root();
    let source = root.join("legacy/while-native-int-truthy.tb");
    let expected = read_expected(&root.join("legacy/while-native-int-truthy.expected"));
    assert_source_modes_output(&source, "2026", &expected);
}

fn assert_migration_dry_run(source: &str, expected: &str) {
    let root = fixture_root().join("migration");
    let source_path = root.join(source);
    let before = std::fs::read_to_string(&source_path).expect("read migration source");
    let output = run_turbo(&["migrate", "--to", "2027", source_path.to_str().unwrap()]);
    assert_success(&output, &format!("migrate dry-run {source}"));
    assert_eq!(
        std::fs::read_to_string(&source_path).expect("reread migration source"),
        before,
        "dry-run migration must not modify {source}"
    );
    let stdout = String::from_utf8(output.stdout).expect("migration stdout utf8");
    let expected_text =
        std::fs::read_to_string(root.join(expected)).expect("read expected migration");
    assert!(
        stdout.contains(&expected_text),
        "dry-run migration for {source} did not contain expected 2027 source\nstdout:\n{stdout}\nexpected:\n{expected_text}"
    );
}

fn assert_migration_output_parity(stem: &str) {
    let root = fixture_root().join("migration");
    let legacy = root.join(format!("{stem}.legacy.tb"));
    let migrated = root.join(format!("{stem}.2027.tb"));
    let expected = read_expected(&root.join(format!("{stem}.expected")));

    assert_migration_dry_run(&format!("{stem}.legacy.tb"), &format!("{stem}.2027.tb"));
    assert_source_modes_output(&legacy, "2026", &expected);
    assert_source_modes_output(&migrated, "2027", &expected);
}

#[test]
fn edition2027_migration_preserves_legacy_range_bound_once_evaluation() {
    assert_migration_dry_run("range-once.legacy.tb", "range-once.2027.tb");
}

#[test]
fn edition2027_migration_preserves_legacy_integer_division() {
    assert_migration_dry_run("integer-division.legacy.tb", "integer-division.2027.tb");
}

#[test]
fn edition2027_migration_preserves_legacy_statement_cow_map_update() {
    assert_migration_dry_run("cow-map.legacy.tb", "cow-map.2027.tb");
}

#[test]
fn edition2027_migration_preserves_top_level_integer_const_precision() {
    assert_migration_output_parity("top-const-big");
}

#[test]
fn edition2027_migration_preserves_temporary_integer_array_precision() {
    assert_migration_output_parity("temp-array-big-index");
}

#[test]
fn edition2027_migration_preserves_common_temporary_integer_array_iteration() {
    assert_migration_output_parity("temp-array-for-of");
}

#[test]
fn edition2027_migration_refuses_trait_declarations_before_write() {
    let path = fixture_root().join("migration/trait-default.legacy.tb");
    let before = std::fs::read_to_string(&path).expect("read trait migration source");
    let output = run_turbo(&["migrate", "--to", "2027", path.to_str().unwrap()]);
    assert_failure_contains(&output, "trait declaration migration", &["trait", "manual"]);
    assert_eq!(
        std::fs::read_to_string(&path).expect("reread trait migration source"),
        before,
        "failed trait migration must not modify source"
    );
}

#[test]
fn edition2027_migration_refuses_ambiguous_value_position_push() {
    let path = fixture_root().join("migration/ambiguous-push-value.legacy.tb");
    let before = std::fs::read_to_string(&path).expect("read migration source");
    let output = run_turbo(&["migrate", "--to", "2027", path.to_str().unwrap()]);
    assert_failure_contains(
        &output,
        "ambiguous push migration",
        &["ambiguous", "push", "manual"],
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("reread migration source"),
        before,
        "failed migration must not modify source"
    );
}

#[test]
fn edition2027_migration_write_mode_refusal_leaves_source_unchanged() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("ambiguous-push-value.legacy.tb");
    std::fs::copy(
        fixture_root().join("migration/ambiguous-push-value.legacy.tb"),
        &source,
    )
    .expect("copy ambiguous migration fixture");
    let before = std::fs::read_to_string(&source).expect("read copied source");

    let output = run_turbo(&[
        "migrate",
        "--to",
        "2027",
        "--write",
        source.to_str().unwrap(),
    ]);
    assert_failure_contains(
        &output,
        "ambiguous push migration write mode",
        &["ambiguous", "push", "manual"],
    );
    assert_eq!(
        std::fs::read_to_string(&source).expect("reread copied source"),
        before,
        "--write migration refusal must not modify source"
    );
}

#[test]
fn edition2027_migration_write_preserves_readonly_regular_file_permissions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("integer-division.legacy.tb");
    let root = fixture_root().join("migration");
    std::fs::copy(root.join("integer-division.legacy.tb"), &path).expect("copy legacy fixture");

    let original_permissions = std::fs::metadata(&path)
        .expect("metadata before write")
        .permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).expect("make source readonly");

    let output = run_turbo(&["migrate", path.to_str().unwrap(), "--to", "2027", "--write"]);
    assert_success(&output, "migrate --write readonly regular file");

    assert_eq!(
        std::fs::read_to_string(&path).expect("read migrated readonly file"),
        std::fs::read_to_string(root.join("integer-division.2027.tb"))
            .expect("read expected migration")
    );
    assert!(
        std::fs::metadata(&path)
            .expect("metadata after write")
            .permissions()
            .readonly(),
        "migration should preserve readonly source permissions"
    );

    std::fs::set_permissions(&path, original_permissions).expect("restore original cleanup mode");
}

#[cfg(unix)]
#[test]
fn edition2027_migration_write_refuses_symlink_without_modifying_target() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().expect("tempdir");
    let root = fixture_root().join("migration");
    let target = dir.path().join("target.tb");
    let link = dir.path().join("link.tb");
    std::fs::copy(root.join("integer-division.legacy.tb"), &target).expect("copy target fixture");
    symlink(&target, &link).expect("create symlink");
    let before = std::fs::read_to_string(&target).expect("read target before migration");

    let output = run_turbo(&["migrate", link.to_str().unwrap(), "--to", "2027", "--write"]);
    assert_failure_contains(&output, "migrate --write symlink", &["symlink", "target"]);

    assert_eq!(
        std::fs::read_to_string(&target).expect("read target after migration"),
        before,
        "failed symlink migration must not modify the symlink target"
    );
    assert!(
        std::fs::symlink_metadata(&link)
            .expect("symlink metadata after migration")
            .file_type()
            .is_symlink(),
        "failed symlink migration must not replace the link itself"
    );
}

#[test]
fn edition2027_migration_output_parity_preserves_standalone_integer_division() {
    assert_migration_output_parity("division-output");
}

#[test]
fn edition2027_migration_output_parity_preserves_numeric_literal_printing() {
    assert_migration_output_parity("numeric-literal-print");
}

#[test]
fn edition2027_migration_output_parity_preserves_native_u8_binary_literal_context() {
    assert_migration_output_parity("native-u8-binary-context");
}

#[test]
fn edition2027_migration_output_parity_uses_shadow_safe_range_temps() {
    assert_migration_output_parity("shadow-temps");
}

#[test]
fn edition2027_migration_output_parity_preserves_comments_and_integer_meaning() {
    assert_migration_output_parity("comments");
}

#[test]
fn edition2027_migration_output_parity_preserves_large_top_level_const_exactly() {
    assert_migration_output_parity("top-const-big");
}
