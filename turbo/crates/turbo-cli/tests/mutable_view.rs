use std::process::{Command, Output};

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn native(source: &str, expected: &[u8], allocations: u64, retains: u64, releases: u64) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mutable-view.tb");
    let binary = dir.path().join("mutable-view.exe");
    std::fs::write(&path, source).unwrap();
    let compiler = env!("CARGO_BIN_EXE_turbolang");
    success(
        &Command::new(compiler)
            .args(["--edition", "2027", "build"])
            .arg(&path)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap(),
    );
    let mut jit = Command::new(compiler);
    jit.args(["--edition", "2027", "run"]).arg(&path);
    for mut command in [jit, Command::new(binary)] {
        let out = command.env("TURBO_ALLOC_PROFILE", "1").output().unwrap();
        success(&out);
        assert_eq!(out.stdout, expected);
        if turbo_codegen_cranelift::ALLOCATION_PROFILE_BUILD {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let p: serde_json::Value =
                serde_json::from_str(stderr.strip_prefix("TURBO_ALLOC_PROFILE ").unwrap().trim())
                    .unwrap();
            assert_eq!(p["valid"], true, "{p}");
            assert_eq!(p["errors"], 0, "{p}");
            assert_eq!(p["unknown_frees"], 0, "{p}");
            assert_eq!(p["live_allocations"], 0, "{p}");
            assert_eq!(p["live_data_bytes"], 0, "{p}");
            assert_eq!(p["allocations"], allocations, "{p}");
            assert_eq!(p["heap_frees"], allocations, "{p}");
            assert_eq!(p["retain_calls"], retains, "{p}");
            assert_eq!(p["release_calls"], releases, "{p}");
        } else {
            assert!(
                out.stderr.is_empty(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

#[test]
fn unique_mutable_windows_write_without_heap_or_rc_work_in_the_loop() {
    native(
        r#"function main(): void {
  const bytes = buffer(64);
  {
    const edit: MutView<u8> = bytes.viewMut();
    let i = 0;
    while (i < edit.length) { edit[i] = i as u8; i += 1; }
    assert(edit[63] == 63 as u8);
  }
  {
    const scan = bytes.view();
    print(scan[63] as i64);
  }
}
"#,
        b"63\n",
        1,
        0,
        1,
    );
}

#[test]
fn aliased_buffer_detaches_once_before_exclusive_writes() {
    native(
        r#"function main(): void {
  const bytes = buffer(4);
  const snapshot = bytes;
  {
    const edit = bytes.viewMut(1, 3);
    edit[0] = 7 as u8;
    edit[1] = 9 as u8;
  }
  {
    const scan = bytes.view();
    const old = snapshot.view();
    assert(scan.length == 4);
    assert(old.length == 4);
    print(scan[1] as i64);
    print(scan[2] as i64);
    print(old[1] as i64);
    print(old[2] as i64);
  }
}
"#,
        b"7\n9\n0\n0\n",
        2,
        1,
        3,
    );
}
