use std::process::{Command, Output};

fn success(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn fixture() -> (tempfile::TempDir, std::path::PathBuf, String) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("fallible_text.tb");
    // Return Results across a function boundary, then handle each payload.
    // Repeating the reads also exercises cleanup of rejected native buffers.
    let mut program = String::from(
        "fn read(path: str) -> str ! str { return try_read_file(path) }\nfn main() {\nlet mut i = 0\nwhile i < 8 {\n",
    );
    let mut expected = String::new();
    for (name, contents, reason) in [
        ("nul_start", b"\0{\"order\":1}".as_slice(), "NUL"),
        ("nul_middle", b"{\"order\":\0 1}".as_slice(), "NUL"),
        (
            "nul_after_json",
            b"{\"order\":1}\n\0ignored".as_slice(),
            "NUL",
        ),
        ("invalid_byte", b"\xff".as_slice(), "UTF-8"),
        ("truncated_two", b"text\xc3".as_slice(), "UTF-8"),
        ("truncated_three", b"text\xe2\x82".as_slice(), "UTF-8"),
        ("truncated_four", b"text\xf0\x9f\x92".as_slice(), "UTF-8"),
        ("overlong", b"\xc0\xaf".as_slice(), "UTF-8"),
        ("surrogate", b"\xed\xa0\x80".as_slice(), "UTF-8"),
        ("out_of_range", b"\xf4\x90\x80\x80".as_slice(), "UTF-8"),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, contents).unwrap();
        program.push_str(&format!(
            "match read({path:?}) {{ ok(s) => print(\"unexpected success: {name}\") err(e) => {{ assert(contains(e, \"{reason}\")) print(\"{name}\") }} }}\n"
        ));
        expected.push_str(name);
        expected.push('\n');
    }
    for (name, contents) in [
        ("empty", ""),
        ("unicode", "é𐐀é👩‍💻\n"),
        ("ordinary", "{\"order\":1}\n\t\r"),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, contents).unwrap();
        let literal = serde_json::to_string(contents)
            .unwrap()
            .replace('{', "\\{")
            .replace('}', "\\}");
        program.push_str(&format!(
            "match read({path:?}) {{ ok(s) => {{ assert(s == {literal}) print(\"{name}\") }} err(e) => print(\"unexpected error: {name}\") }}\n"
        ));
        expected.push_str(name);
        expected.push('\n');
    }
    let missing = dir.path().join("missing");
    program.push_str(&format!(
        "match read({missing:?}) {{ ok(s) => print(\"unexpected success: missing\") err(e) => {{ assert(len(e) > 0) print(\"missing\") }} }}\n"
    ));
    expected.push_str("missing\n");
    let directory = dir.path();
    program.push_str(&format!(
        "match read({directory:?}) {{ ok(s) => print(\"unexpected success: directory\") err(e) => {{ assert(len(e) > 0) print(\"directory\") }} }}\ni = i + 1\n}}\n}}\n"
    ));
    expected.push_str("directory\n");
    std::fs::write(&source, program).unwrap();
    (dir, source, expected.repeat(8))
}

fn check_output(mut command: Command, expected: &str) {
    let output = success(command.env("TURBO_ALLOC_PROFILE", "1"));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
        let stderr = String::from_utf8(output.stderr).unwrap();
        let profile: serde_json::Value =
            serde_json::from_str(stderr.strip_prefix("TURBO_ALLOC_PROFILE ").unwrap().trim())
                .unwrap();
        assert_eq!(profile["valid"], true, "{profile}");
        for key in [
            "errors",
            "unknown_frees",
            "live_allocations",
            "live_data_bytes",
        ] {
            assert_eq!(profile[key], 0, "{key}: {profile}");
        }
    } else {
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn jit_fallible_text_reads_reject_unrepresentable_contents() {
    let (_dir, source, expected) = fixture();
    let mut command = Command::new(env!("CARGO_BIN_EXE_turbolang"));
    command.arg("run").arg(source);
    check_output(command, &expected);
}

#[test]
fn aot_fallible_text_reads_reject_unrepresentable_contents() {
    let (dir, source, expected) = fixture();
    let binary = dir.path().join("fallible_text.exe");
    success(
        Command::new(env!("CARGO_BIN_EXE_turbolang"))
            .env_remove("TURBO_ALLOC_PROFILE")
            .arg("build")
            .arg(source)
            .arg("-o")
            .arg(&binary),
    );
    check_output(Command::new(binary), &expected);
}

#[cfg(unix)]
#[test]
fn native_fallible_text_reads_reject_injected_io_failures() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../turbo-codegen-cranelift/runtime/turbo_rt.c");
    let object = dir.path().join("runtime.o");
    // Replace stdio only in the runtime object, leaving the harness's real
    // stdio available for deterministic short-read/error/growth/close faults.
    success(
        Command::new("cc")
            .args([
                "-DRT_TEST_BUILD",
                "-Dfread=probe_fread",
                "-Dferror=probe_ferror",
                "-Dfgetc=probe_fgetc",
                "-Dfclose=probe_fclose",
                "-c",
            ])
            .arg(runtime)
            .arg("-o")
            .arg(&object),
    );
    let harness = dir.path().join("probe.c");
    std::fs::write(
        &harness,
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
void *rt_try_read_file(const char *);
long long rt_result_tag(const void *);
long long rt_result_value(const void *);
void rt_release(void *);
static int mode;
static int read_called;
size_t probe_fread(void *buffer, size_t size, size_t count, FILE *file) {
    read_called = 1;
    return fread(buffer, size, mode == 1 && count > 0 ? count - 1 : count, file);
}
int probe_ferror(FILE *file) {
    return (mode == 2 && read_called) || ferror(file);
}
int probe_fgetc(FILE *file) { return mode == 3 ? 'x' : fgetc(file); }
int probe_fclose(FILE *file) {
    int result = fclose(file);
    return mode == 4 ? EOF : result;
}
int main(int argc, char **argv) {
    assert(argc == 2);
    for (mode = 1; mode <= 4; mode++) {
        read_called = 0;
        void *result = rt_try_read_file(argv[1]);
        assert(rt_result_tag(result) == 1);
        char *message = (char *)(intptr_t)rt_result_value(result);
        assert(strstr(message, "file") != NULL);
        rt_release(message);
        rt_release(result);
    }
    return 0;
}
"#,
    )
    .unwrap();
    let binary = dir.path().join("probe");
    success(
        Command::new("cc")
            .arg(harness)
            .arg(object)
            .args(["-lm", "-lpthread", "-o"])
            .arg(&binary),
    );
    let contents = dir.path().join("contents");
    std::fs::write(&contents, b"valid text").unwrap();
    success(Command::new(binary).arg(contents));
}
