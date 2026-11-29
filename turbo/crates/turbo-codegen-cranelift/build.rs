//! Build script: compile vendored SQLite and the pinned native Unicode engine
//! into whatever binary embeds this crate (notably `turbolang`).
//!
//! # Why this exists
//!
//! The JIT runtime (`turbolang run`) executes user programs *in-process*
//! using the Rust `rt_*` functions in `src/runtime.rs`. The SQLite builtins'
//! JIT twins (`rt_sqlite_*` in `runtime.rs`) call the `sqlite3_*` C API
//! directly via FFI, so the SQLite engine must be linked into the host
//! binary. We compile the vendored amalgamation (`runtime/vendor/sqlite3.c`)
//! into a static archive and hand it to the linker here.
//!
//! The AOT path (`src/aot.rs`) links SQLite separately at `turbolang build`
//! time — it embeds the object we also drop in `OUT_DIR` (see
//! `SQLITE_AOT_OBJECT` in `src/lib.rs`).
//!
//! # No new crate dependencies
//!
//! We deliberately do NOT use the `cc` crate. Like `src/aot.rs`, we shell out
//! to the system C compiler via `std::process::Command`, keeping the
//! dependency graph unchanged.
//!
//! The compile flags below MUST stay in sync with `SQLITE_CFLAGS` in
//! `src/lib.rs` (used by the AOT/cross path) and the C ASan test harness
//! (`runtime/tests.sh`).

use std::path::Path;
use std::process::Command;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");

    let vendor_dir = Path::new(&manifest_dir).join("runtime").join("vendor");
    let sqlite_c = vendor_dir.join("sqlite3.c");
    let sqlite_h = vendor_dir.join("sqlite3.h");

    // Only rebuild when the vendored source, the header, or this script change.
    println!("cargo:rerun-if-changed={}", sqlite_c.display());
    println!("cargo:rerun-if-changed={}", sqlite_h.display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CC");

    let host = std::env::var("HOST").unwrap_or_default();
    let target = std::env::var("TARGET").unwrap_or_default();
    let is_windows = target.contains("windows");
    let is_msvc = target.contains("msvc");

    // `cc` (the POSIX default) is not present on Windows. Default to clang,
    // which is preinstalled and on PATH on the GitHub windows runners and, on a
    // windows-msvc host, emits COFF objects that link.exe consumes. An explicit
    // $CC override still wins on every platform.
    let cc = std::env::var("CC").unwrap_or_else(|_| {
        if is_windows {
            "clang".to_string()
        } else {
            "cc".to_string()
        }
    });

    let obj_path = Path::new(&out_dir).join("sqlite3.o");
    // rustc's `static=turbosqlite` resolves to `turbosqlite.lib` on msvc and
    // `libturbosqlite.a` everywhere else, so the archive must be named to match.
    let lib_path = if is_msvc {
        Path::new(&out_dir).join("turbosqlite.lib")
    } else {
        Path::new(&out_dir).join("libturbosqlite.a")
    };

    // Compile flags — the `-D` defines MUST stay in sync with `SQLITE_CFLAGS`
    // in src/lib.rs.
    let mut cflags: Vec<&str> = vec!["-O2"];
    // Position-independent code is required for the Unix AOT/static-link path;
    // it is irrelevant on Windows (all code is relocatable) and clang warns
    // "argument unused" if it is passed there.
    if !is_windows {
        cflags.push("-fPIC");
    }
    cflags.extend_from_slice(&[
        "-DSQLITE_THREADSAFE=1",
        "-DSQLITE_OMIT_LOAD_EXTENSION",
        "-DSQLITE_OMIT_DEPRECATED",
        "-DSQLITE_DQS=0",
        "-DSQLITE_DEFAULT_MEMSTATUS=0",
        "-DSQLITE_OMIT_SHARED_CACHE",
    ]);

    let mut target_flags = Vec::<String>::new();

    // Cross-compilation: a bare `cc` compiles for the HOST arch, but cargo
    // may be building a different TARGET (the release matrix cross-builds
    // x86_64-apple-darwin on arm64 runners). A wrong-arch object is silently
    // ignored by the linker and surfaces as undefined `_sqlite3_*` symbols.
    if !target.is_empty() && target != host {
        if target.contains("apple-darwin") {
            let arch = if target.starts_with("aarch64") {
                "arm64"
            } else {
                "x86_64"
            };
            target_flags.extend(["-arch".to_string(), arch.to_string()]);
        } else {
            // clang accepts a bare triple via --target; gcc-based cross
            // setups are expected to provide a target-specific $CC instead.
            target_flags.push(format!("--target={target}"));
        }
    }

    let mut compile = Command::new(&cc);
    compile.args(&cflags).args(&target_flags);
    compile.arg("-c").arg(&sqlite_c).arg("-o").arg(&obj_path);

    let status = compile
        .status()
        .unwrap_or_else(|e| panic!("failed to spawn C compiler '{cc}' for sqlite3.c: {e}"));
    if !status.success() {
        panic!("cc failed compiling vendored sqlite3.c (exit {status})");
    }

    let mut archive_objects = vec![obj_path.clone()];
    // Native string semantics share this tiny allocation-neutral C engine;
    // never inherit whichever Unicode tables the current rustc happens to use.
    for file in ["turbo_unicode.c", "turbo_unicode.h", "turbo_unicode_data.h"] {
        println!("cargo:rerun-if-changed=runtime/{file}");
    }
    let unicode_obj = Path::new(&out_dir).join("turbo_unicode.o");
    let status = Command::new(&cc)
        .args(&cflags)
        .args(&target_flags)
        .arg("-std=c11")
        .arg("-c")
        .arg(Path::new(&manifest_dir).join("runtime/turbo_unicode.c"))
        .arg("-o")
        .arg(&unicode_obj)
        .status()
        .expect("compile Unicode engine");
    assert!(status.success(), "Unicode engine C compilation failed");
    archive_objects.push(unicode_obj);
    if std::env::var_os("CARGO_FEATURE_ALLOCATION_PROFILE").is_some() {
        let runtime = Path::new(&manifest_dir).join("runtime");
        let profile_c = runtime.join("turbo_alloc_profile.c");
        let profile_h = runtime.join("turbo_alloc_profile.h");
        println!("cargo:rerun-if-changed={}", profile_c.display());
        println!("cargo:rerun-if-changed={}", profile_h.display());
        let profile_obj = Path::new(&out_dir).join("turbo_alloc_profile.o");
        let status = Command::new(&cc)
            .args(&cflags)
            .args(&target_flags)
            .arg("-std=c11")
            .arg("-c")
            .arg(&profile_c)
            .arg("-o")
            .arg(&profile_obj)
            .status()
            .expect("compile allocation observer");
        assert!(status.success(), "allocation observer C compilation failed");
        archive_objects.push(profile_obj);
    }

    // Archive the objects so cargo can link them as a static library. Remove any
    // stale archive first so the archiver never appends to an old member set.
    // The archiver and its argument syntax differ by toolchain:
    //   - Unix / windows-gnu: `ar crs libturbosqlite.a sqlite3.o`
    //   - windows-msvc:       `llvm-lib /OUT:turbosqlite.lib sqlite3.o`
    //     (llvm-lib ships with the clang we default to and produces a COFF
    //     archive that link.exe accepts). Honors an $AR override on either path.
    let _ = std::fs::remove_file(&lib_path);
    let ar_status = if is_msvc {
        let ar = std::env::var("AR").unwrap_or_else(|_| "llvm-lib".to_string());
        Command::new(&ar)
            .arg("/NOLOGO")
            .arg(format!("/OUT:{}", lib_path.display()))
            .args(&archive_objects)
            .status()
            .unwrap_or_else(|e| panic!("failed to spawn '{ar}' to archive sqlite3.o: {e}"))
    } else {
        let ar = std::env::var("AR").unwrap_or_else(|_| "ar".to_string());
        Command::new(&ar)
            .arg("crs")
            .arg(&lib_path)
            .args(&archive_objects)
            .status()
            .unwrap_or_else(|e| panic!("failed to spawn '{ar}' to archive sqlite3.o: {e}"))
    };
    if !ar_status.success() {
        panic!("archiver failed archiving sqlite3.o (exit {ar_status})");
    }

    println!("cargo:rustc-link-search=native={out_dir}");
    println!("cargo:rustc-link-lib=static=turbosqlite");

    // SQLite needs the C math library everywhere and dlopen/pthread on Linux.
    // (macOS provides these via libSystem; Windows provides them via the CRT
    // and kernel32, both of which rustc links automatically.)
    if target.contains("linux") {
        println!("cargo:rustc-link-lib=dylib=dl");
        println!("cargo:rustc-link-lib=dylib=pthread");
        println!("cargo:rustc-link-lib=dylib=m");
    }

    // Expose the object path so src/lib.rs can embed it for the AOT path.
    println!(
        "cargo:rustc-env=TURBO_SQLITE_AOT_OBJECT={}",
        obj_path.display()
    );
}
