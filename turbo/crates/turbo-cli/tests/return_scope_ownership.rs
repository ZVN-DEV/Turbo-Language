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

fn native(edition: &str, source: &str, expected: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ownership.tb");
    let binary = dir.path().join("ownership.exe");
    std::fs::write(&path, source).unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    success(
        Command::new(compiler)
            .args(["--edition", edition, "build"])
            .arg(&path)
            .arg("-o")
            .arg(&binary),
    );
    let mut jit = Command::new(compiler);
    jit.args(["--edition", edition, "run"]).arg(&path);
    for mut command in [jit, Command::new(&binary)] {
        let output = success(command.env("TURBO_ALLOC_PROFILE", "1"));
        assert_eq!(output.stdout, expected);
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
}

#[test]
fn guarded_helpers_release_locals_on_explicit_returns() {
    native(
        "2026",
        r#"
fn refined(flag: bool) -> [str] {
    let mut values: [str] = []
    values.push(lower("REFINED"))
    if flag { return values }
    let values = split("shadow", "")
    return values
}
fn chars(text: str) -> [str] {
    let parts = split(text, "")
    if len(parts) < 2 { return [""] }
    let result = slice(parts, 1, len(parts) - 1)
    return result
}

fn main() {
    let mut i = 0
    while i < 10 {
        let parts = chars("abc")
        assert(parts[1] == "b")
        let returned = refined(true)
        assert(returned[0] == "refined")
        let discarded = refined(false)
        assert(len(discarded) > 0)
        i = i + 1
    }
    print("ok")
}
"#,
        b"ok\n",
    );
}

#[test]
fn json_lookup_releases_owned_input_and_key_temporaries() {
    native(
        "2026",
        r#"
fn decode(token: str) -> str {
    return json_get("\{\"value\":" + token + "\}", lower("VALUE"))
}
fn main() {
    let mut i = 0
    while i < 10 {
        assert(decode("\"hello\"") == "hello")
        i = i + 1
    }
    print("ok")
}
"#,
        b"ok\n",
    );
}

#[test]
fn mixed_inline_guard_returns_have_one_owned_reference() {
    native(
        "2026",
        r#"
fn choose(text: str, flag: bool) -> str {
    if flag { return text }
    return "pre" + lower("FIX")
}
fn main() {
    let mut i = 0
    while i < 10 {
        let input = lower("BORROWED")
        assert(choose(input, true) == "borrowed")
        assert(choose(input, false) == "prefix")
        i = i + 1
    }
    print("ok")
}
"#,
        b"ok\n",
    );
}

#[test]
fn try_success_payloads_outlive_local_and_temporary_results() {
    native(
        "2026",
        r#"
struct Holder { value: str ! str }
fn input(fail: bool) -> str ! str {
    if fail { return err(upper("error")) }
    return ok(upper("hello"))
}
fn local(fail: bool) -> str ! str {
    let result = input(fail)
    let holder = Holder { value: result }
    let text = holder.value?
    return ok(text)
}
fn temporary(fail: bool) -> str ! str {
    let text = local(fail)?
    return ok(text)
}
fn main() {
    let mut i = 0
    while i < 10 {
        match temporary(false) { ok(text) => assert(text == "HELLO") err(message) => print(message) }
        match temporary(true) { ok(text) => print(text) err(message) => assert(message == "ERROR") }
        i = i + 1
    }
    print("ok")
}
"#,
        b"ok\n",
    );
}

#[test]
fn mixed_match_returns_own_borrowed_and_allocated_arm_values() {
    native(
        "2026",
        r#"
fn input(flag: bool) -> str ! str {
    if flag { return ok(upper("hello")) }
    return err(upper("error"))
}
fn select(flag: bool) -> str {
    let result = input(flag)
    let value = match result { ok(text) => text err(message) => upper(message) }
    return value
}
fn early(flag: bool) -> str {
    match input(flag) {
        ok(text) => { return text }
        err(message) => { return message }
    }
    return "unreachable"
}
fn main() {
    let mut i = 0
    while i < 10 {
        assert(select(true) == "HELLO")
        assert(select(false) == "ERROR")
        assert(early(true) == "HELLO")
        assert(early(false) == "ERROR")
        i = i + 1
    }
    print("ok")
}
"#,
        b"ok\n",
    );
}

#[test]
fn typescript_control_flow_unwinds_locals_without_dropping_borrowed_returns() {
    native(
        "2027",
        r#"
type Box = { text: string; };
function project(flag: boolean): string {
    const box: Box = { text: lower("FIELD") };
    if (flag) { const { text } = box; return text; }
    return box.text;
}
function choose(text: string, flag: boolean): string {
    const outer = split(text, "");
    assert(len(outer) > (0 as i64));
    if (flag) {
        const outer = split("shadow", "");
        const value = outer[2];
        return value;
    }
    while (true) {
        const inner = split("inner", "");
        if (len(inner) > (1 as i64)) { return text; }
    }
    return "unreachable";
}
function stop(): void {
    const text = lower("LOCAL");
    if (len(text) > (0 as i64)) { return; }
    print("unreachable");
}
function main(): void {
    let i = 0;
    while (i < 10) {
        const kept = lower("BORROWED");
        assert(choose(kept, true) == "h");
        assert(choose(kept, false) == "borrowed");
        assert(project(true) == "field");
        assert(project(false) == "field");
        const shadow = lower("FIRST");
        assert(shadow == "first");
        const shadow = lower("SECOND");
        assert(shadow == "second");
        stop();
        let j = 0;
        while (j < 3) {
            const parts = split("loop", "");
            assert(len(parts) > (0 as i64));
            j += 1;
            if (j < 2) { const _nested = split("continue", ""); continue; }
            { const _nested = split("break", ""); break; }
        }
        for (const word of split("ab", "")) {
            const parts = split(word, "");
            assert(len(parts) > (0 as i64));
            if (word == "a") { continue; }
            if (word == "b") { break; }
        }
        i += 1;
    }
    print("ok");
}
"#,
        b"ok\n",
    );
}
