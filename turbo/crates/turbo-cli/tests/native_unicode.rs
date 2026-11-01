use std::process::{Command, Output};

fn success(command: &mut Command) -> Output {
    let out = command.env_remove("TURBO_ALLOC_PROFILE").output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[test]
fn evaluator_unicode_counterexamples_have_fixed_native_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("unicode.tb");
    let binary = dir.path().join("unicode.exe");
    std::fs::write(&source, "fn main() { print(upper(\"Straße\")) print(lower(\"É\")) print(len(trim(\" x \"))) print(len(split(\"é\", \"\"))) }").unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    success(
        Command::new(compiler)
            .arg("build")
            .arg(&source)
            .arg("-o")
            .arg(&binary),
    );
    let expected = b"STRASSE\n\xc3\xa9\n1\n3\n";
    for out in [
        success(Command::new(compiler).arg("run").arg(&source)),
        success(&mut Command::new(binary)),
    ] {
        assert_eq!(out.stdout, expected);
    }
}

#[test]
fn pinned_unicode_expansions_context_boundaries_and_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("unicode.tb");
    let binary = dir.path().join("unicode.exe");
    let mut text = String::from("fn main() {\n");
    let mut expected = String::new();
    for (operation, input, output) in [
        ("upper", "Straße ﬃ 𐐨 é é", "STRASSE FFI 𐐀 É É"),
        ("lower", "İ 𐐀 É É", "i̇ 𐐨 é é"),
        (
            "lower",
            "ΟΣ ΟΣΑ ΟΣ́ ΟΣ' ΟΣ'A 漢Σ A漢Σ AΣ漢 AΣ́A",
            "ος οσα ος́ ος' οσ'a 漢σ a漢σ aς漢 aσ́a",
        ),
        ("lower", "ͅΣ AͅΣ AΣͅ AΣͅA A^Σ A`Σ", "ͅσ aͅς aςͅ aσͅa a^ς a`ς"),
        ("trim", "\u{a0}\u{2003} é 👩‍💻 \u{202f}\u{3000}", "é 👩‍💻"),
        ("trim", "\u{200b}x\u{feff}", "\u{200b}x\u{feff}"),
        ("upper", "", ""),
        ("lower", "", ""),
        ("trim", "", ""),
    ] {
        text.push_str(&format!("print({operation}(\"{input}\"))\n"));
        expected.push_str(output);
        expected.push('\n');
    }
    // All 25 White_Space scalars from the pinned PropList, not Rust's table.
    let whitespace = "\t\n\u{b}\u{c}\r \u{85}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}";
    text.push_str(&format!("print(len(trim(\"{whitespace}\")))\n"));
    expected.push_str("0\n");
    for (input, separator, parts) in [
        ("é𐐀é👩‍💻", "", vec!["", "é", "𐐀", "e", "́", "👩", "‍", "💻", ""]),
        ("", "", vec!["", ""]),
        ("a", "", vec!["", "a", ""]),
        ("é||𐐀|", "|", vec!["é", "", "𐐀", ""]),
        ("", "|", vec![""]),
    ] {
        text.push_str(&format!("{{ let parts = split(\"{input}\", \"{separator}\") print(len(parts)) let mut i = 0 while i < len(parts) {{ print(parts[i]) i = i + 1 }} }}\n"));
        expected.push_str(&format!("{}\n", parts.len()));
        for part in parts {
            expected.push_str(part);
            expected.push('\n');
        }
    }
    text.push_str("let mut i = 0 while i < 128 { let s = lower(upper(\"Straße ﬃ İ ΟΣ𐐨\")) let pieces = split(s, \"\") let t = trim(s) assert(len(pieces) > 2) assert(len(t) > 1) i = i + 1 }\n print(len(\"é𐐀é\"))\n}\n");
    expected.push_str("9\n");
    std::fs::write(&source, text).unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    success(
        Command::new(compiler)
            .arg("build")
            .arg(&source)
            .arg("-o")
            .arg(&binary),
    );
    let mut jit = Command::new(compiler);
    jit.arg("run").arg(&source);
    for mut command in [jit, Command::new(binary)] {
        let out = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, expected.as_bytes());
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8(out.stderr).unwrap();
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
            assert!(out.stderr.is_empty());
        }
    }
}
