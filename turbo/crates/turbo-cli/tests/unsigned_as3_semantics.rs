use std::path::Path;
use std::process::Command;

#[test]
fn unsigned_as3_fixture_matches_oracle_in_native_modes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/phase1");
    let source = root.join("unsigned_as3_semantics.tb");
    let expected = std::fs::read(root.join("unsigned_as3_semantics.expected")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let native = dir.path().join("unsigned_as3_semantics.exe");
    let compiler = env!("CARGO_BIN_EXE_turbolang");

    let built = Command::new(compiler)
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&native)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "AOT build failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );

    let mut jit = Command::new(compiler);
    jit.arg("run").arg(&source);

    for (mode, mut command) in [("jit", jit), ("aot", Command::new(&native))] {
        let out = command.output().unwrap();
        assert!(
            out.status.success(),
            "{mode}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, expected, "{mode}");
    }
}

// POSIX libc symbols; Windows needs a separate WinSock linkage smoke.
#[cfg(unix)]
#[test]
fn unsigned_u32_extern_uses_real_c_abi_then_returns_internal_u64_slot() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("ffi_u32.tb");
    let native = dir.path().join("ffi_u32.exe");
    std::fs::write(
        &source,
        r#"
@unsafe
extern "C" {
    fn htonl(x: u32) -> u32
    fn ntohl(x: u32) -> u32
}

fn main() {
    let x: u32 = 305419896
    let network = htonl(x)
    let host = ntohl(network)
    print(host)
    print(type_of(host))
    print(host + (4000000000.0 as u32))
    print(host > (0 as u32))
    print(ntohl(htonl(-1 as u32)))
}
"#,
    )
    .unwrap();

    let compiler = env!("CARGO_BIN_EXE_turbolang");
    let built = Command::new(compiler)
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&native)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "AOT build failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );

    let out = Command::new(&native).output().unwrap();
    assert!(
        out.status.success(),
        "AOT run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "305419896\nu32\n10452600\ntrue\n4294967295\n"
    );
}
