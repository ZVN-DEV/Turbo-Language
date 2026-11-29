#!/usr/bin/env python3
"""Black-box native qualification for staged Turbo CLI/LSP binaries.

This script intentionally exercises explicit executable paths supplied by the
caller. It must not fall back to a globally installed `turbolang`, because the
point of this smoke is to qualify a staged install layout.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import queue
import shutil
import stat
import subprocess
import sys
import tempfile
import textwrap
import threading
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable


TIMEOUT_SECONDS = 30


@dataclass
class Step:
    name: str
    required: bool
    ok: bool
    incomplete: bool = False
    command: list[str] | None = None
    exit_code: int | None = None
    elapsed_seconds: float | None = None
    stdout: str = ""
    stderr: str = ""
    note: str = ""

    def to_json(self) -> dict[str, object]:
        return {
            "name": self.name,
            "required": self.required,
            "incomplete": self.incomplete,
            "ok": self.ok,
            "command": self.command,
            "exit_code": self.exit_code,
            "elapsed_seconds": self.elapsed_seconds,
            "stdout": self.stdout,
            "stderr": self.stderr,
            "note": self.note,
        }


def executable(path: str) -> Path:
    resolved = Path(path).expanduser().resolve()
    if not resolved.is_file():
        raise SystemExit(f"executable not found: {resolved}")
    mode = resolved.stat().st_mode
    if os.name != "nt" and not (mode & stat.S_IXUSR):
        raise SystemExit(f"not executable: {resolved}")
    return resolved


def run_cmd(
    name: str,
    command: Iterable[os.PathLike[str] | str],
    *,
    cwd: Path,
    required: bool = True,
    expect_stdout: str | None = None,
    expect_exit: int = 0,
    expect_stderr: str | None = None,
    timeout: int = TIMEOUT_SECONDS,
) -> Step:
    cmd = [str(part) for part in command]
    started = time.monotonic()
    try:
        proc = subprocess.run(
            cmd,
            cwd=cwd,
            text=True,
            capture_output=True,
            timeout=timeout,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        def decoded(output: str | bytes | None) -> str:
            return output.decode("utf-8", "replace") if isinstance(output, bytes) else output or ""
        return Step(name, required, False, command=cmd,
                    elapsed_seconds=round(time.monotonic() - started, 6),
                    stdout=decoded(exc.stdout), stderr=decoded(exc.stderr),
                    note=f"timed out after {timeout}s; child killed and reaped")
    except OSError as exc:  # pragma: no cover - defensive OS failure path
        return Step(
            name,
            required,
            False,
            command=cmd,
            elapsed_seconds=round(time.monotonic() - started, 6),
            note=f"spawn failed: {exc}",
        )

    ok = proc.returncode == expect_exit
    note = "" if ok else f"exit mismatch: expected {expect_exit}, got {proc.returncode}"
    if ok and expect_stderr is not None:
        ok = expect_stderr in proc.stderr
        if not ok:
            note = f"stderr missing required diagnostic: {expect_stderr!r}"
    if ok and expect_stdout is not None:
        got = normalize_newlines(proc.stdout)
        want = normalize_newlines(expect_stdout)
        ok = got == want
        if not ok:
            note = f"stdout mismatch: expected {want!r}, got {got!r}"

    return Step(
        name=name,
        required=required,
        ok=ok,
        command=cmd,
        exit_code=proc.returncode,
        elapsed_seconds=round(time.monotonic() - started, 6),
        stdout=proc.stdout,
        stderr=proc.stderr,
        note=note,
    )


def normalize_newlines(value: str) -> str:
    return value.replace("\r\n", "\n")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def command_text(command: list[str], cwd: Path) -> dict[str, object]:
    step = run_cmd("probe", command, cwd=cwd, required=False, timeout=10)
    return {
        "command": command,
        "exit_code": step.exit_code,
        "stdout": step.stdout.strip(),
        "stderr": step.stderr.strip(),
        "elapsed_seconds": step.elapsed_seconds,
    }


def json_rpc_frame(payload: dict[str, object]) -> bytes:
    body = json.dumps(payload, separators=(",", ":")).encode("utf-8")
    return b"Content-Length: " + str(len(body)).encode("ascii") + b"\r\n\r\n" + body


def _read_lsp_message_blocking(stream) -> dict[str, object]:
    headers: dict[str, str] = {}
    while True:
        line = stream.readline()
        if line in (b"\r\n", b"\n"):
            break
        if not line:
            raise EOFError("LSP stream closed before headers completed")
        key, _, value = line.decode("ascii").partition(":")
        headers[key.lower()] = value.strip()

    length = int(headers.get("content-length", "0"))
    if length <= 0:
        raise ValueError(f"missing LSP content length in headers {headers}")
    body = stream.read(length)
    if len(body) != length:
        raise EOFError(f"LSP stream closed after {len(body)} of {length} body bytes")
    return json.loads(body.decode("utf-8"))


def read_lsp_message(stream, timeout: float = 5.0, on_timeout=None) -> dict[str, object]:
    result: queue.Queue[tuple[str, object]] = queue.Queue(maxsize=1)

    def reader() -> None:
        try:
            result.put(("ok", _read_lsp_message_blocking(stream)))
        except Exception as exc:  # pragma: no cover - exercised through caller paths
            result.put(("err", exc))

    thread = threading.Thread(target=reader, name="lsp-message-reader", daemon=True)
    thread.start()
    try:
        status, payload = result.get(timeout=timeout)
    except queue.Empty:
        if on_timeout is not None:
            on_timeout()
        thread.join(timeout=1.0)
        raise TimeoutError(f"timed out reading LSP message after {timeout:.2f}s")
    if status == "err":
        raise payload
    return payload  # type: ignore[return-value]


def kill_and_reap(proc: subprocess.Popen[bytes], timeout: float = 5.0) -> bool:
    if proc.poll() is None:
        proc.kill()
    try:
        proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        return False
    return True


def close_process_pipes(proc: subprocess.Popen[bytes]) -> None:
    for pipe in (proc.stdin, proc.stdout, proc.stderr):
        if pipe is None or pipe.closed:
            continue
        try:
            pipe.close()
        except OSError:
            pass


def lsp_initialize_shutdown(
    command: list[Path | str],
    root: Path,
    name: str,
    timeout: float = 5.0,
) -> Step:
    rendered_command = [str(part) for part in command]
    started = time.monotonic()
    try:
        proc = subprocess.Popen(
            rendered_command, cwd=root, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
    except OSError as exc:
        return Step(name, True, False, command=rendered_command, note=f"spawn failed: {exc}")
    assert proc.stdin is not None
    assert proc.stdout is not None
    # Drain stderr concurrently so a noisy server cannot deadlock its handshake.
    stderr_chunks: list[bytes] = []
    def drain_stderr() -> None:
        assert proc.stderr is not None
        while chunk := proc.stderr.read(65536):
            stderr_chunks.append(chunk)
    stderr_reader = threading.Thread(target=drain_stderr, name="lsp-stderr-reader", daemon=True)
    stderr_reader.start()
    deadline = started + timeout
    def remaining() -> float:
        return max(0.001, deadline - time.monotonic())
    timeout_note = ""
    try:
        initialize = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": None,
                "rootUri": root.as_uri(),
                "capabilities": {},
            },
        }
        proc.stdin.write(json_rpc_frame(initialize))
        proc.stdin.flush()
        def kill_after_timeout() -> None:
            nonlocal timeout_note
            reaped = kill_and_reap(proc)
            timeout_note = "process killed and reaped after LSP timeout" if reaped else "process kill timed out"

        response = read_lsp_message(proc.stdout, timeout=remaining(), on_timeout=kill_after_timeout)
        ok = response.get("id") == 1 and "result" in response
        note = "" if ok else f"bad initialize response: {response!r}"

        initialized = {"jsonrpc": "2.0", "method": "initialized", "params": {}}
        shutdown = {"jsonrpc": "2.0", "id": 2, "method": "shutdown", "params": None}
        exit_notification = {"jsonrpc": "2.0", "method": "exit", "params": None}
        for payload in (initialized, shutdown):
            proc.stdin.write(json_rpc_frame(payload))
            proc.stdin.flush()
        shutdown_response = read_lsp_message(proc.stdout, timeout=remaining(), on_timeout=kill_after_timeout)
        if ok:
            ok = shutdown_response.get("id") == 2 and "result" in shutdown_response
            if not ok:
                note = f"bad shutdown response: {shutdown_response!r}"
        proc.stdin.write(json_rpc_frame(exit_notification))
        proc.stdin.flush()
        proc.stdin.close()
        try:
            proc.wait(timeout=remaining())
        except subprocess.TimeoutExpired:
            kill_and_reap(proc)
            ok = False
            note = "LSP did not exit after shutdown/exit"
        stderr_reader.join(timeout=1)
        stderr = b"".join(stderr_chunks).decode("utf-8", "replace")
        close_process_pipes(proc)
        return Step(
            name,
            True,
            ok and proc.returncode == 0,
            command=rendered_command,
            exit_code=proc.returncode,
            elapsed_seconds=round(time.monotonic() - started, 6),
            stderr=stderr,
            note=note,
        )
    except Exception as exc:
        kill_and_reap(proc)
        stderr_reader.join(timeout=1)
        stderr = b"".join(stderr_chunks).decode("utf-8", "replace")
        close_process_pipes(proc)
        return Step(
            name,
            True,
            False,
            command=rendered_command,
            exit_code=proc.returncode,
            elapsed_seconds=round(time.monotonic() - started, 6),
            stderr=stderr,
            note=f"{exc}; {timeout_note}" if timeout_note else str(exc),
        )


def stage_install(turbolang: Path, lsp: Path, workspace: Path) -> tuple[Path, Path]:
    install = workspace / "staged café install with spaces"
    install.mkdir()
    exe_suffix = ".exe" if os.name == "nt" else ""
    staged_cli = install / f"turbolang{exe_suffix}"
    staged_lsp = install / f"turbo-lsp{exe_suffix}"
    shutil.copy2(turbolang, staged_cli)
    shutil.copy2(lsp, staged_lsp)
    return staged_cli, staged_lsp


def write(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(textwrap.dedent(content).lstrip(), encoding="utf-8")


def qualify_edition2027_project(cli: Path, workspace: Path) -> list[Step]:
    project = workspace / "clean café project with spaces"
    steps: list[Step] = []
    steps.append(run_cmd("init 2027 project path", [cli, "init", str(project)], cwd=workspace))
    if not steps[-1].ok:
        return steps

    manifest = project / "turbo.toml"
    generated_manifest = manifest.read_text(encoding="utf-8")
    if 'edition = "2027"' not in generated_manifest:
        steps.append(
            Step(
                "init generated 2027 edition manifest",
                True,
                False,
                note=f"generated turbo.toml did not declare edition 2027:\n{generated_manifest}",
            )
        )
        return steps
    steps.append(
        Step(
            "init generated 2027 edition manifest",
            True,
            True,
            note="generated turbo.toml declares edition 2027 before qualification tweaks",
        )
    )
    tweaked_manifest = "\n".join(
        'name = "native-smoke"' if line.strip().startswith("name = ") else line
        for line in generated_manifest.splitlines()
    )
    manifest.write_text(tweaked_manifest + "\n", encoding="utf-8")
    write(
        project / "src" / "math.tb",
        """
        export function bonus(value: number): number {
          return value + 7;
        }
        """,
    )
    write(
        project / "src" / "main.tb",
        r'''
        import { bonus } from "./math.tb";

        function main(): void {
          const raw = "\{\"name\":\"Turbo\",\"kind\":\"native\"\}";
          print(json_get(raw, "name"));
          write_file("native-output.txt", json_stringify("result", "ok"));
          print(json_get(read_file("native-output.txt"), "result"));
          print(bonus(5));
          print(1.5);
          print(true);
        }
        ''',
    )
    write(
        project / "tests" / "main_test.tb",
        """
        @test
        function additionWorks() {
          assert(2 + 2 == 4);
        }
        """,
    )

    expected = "Turbo\nok\n12.0\n1.5\ntrue\n"
    steps.extend(
        [
            run_cmd("check 2027 staged project", [cli, "--edition", "2027", "check"], cwd=project),
            run_cmd(
                "run 2027 staged project",
                [cli, "--edition", "2027", "run"],
                cwd=project,
                expect_stdout=expected,
            ),
            run_cmd("test 2027 staged project", [cli, "--edition", "2027", "test"], cwd=project),
            run_cmd("fmt --check 2027 staged project", [cli, "--edition", "2027", "fmt", "--check"], cwd=project),
        ]
    )

    binary = project / ("native-smoke.exe" if os.name == "nt" else "native-smoke")
    steps.append(run_cmd("build 2027 staged project", [cli, "--edition", "2027", "build", "-o", binary], cwd=project))
    if steps[-1].ok:
        steps.append(
            run_cmd(
                "execute 2027 AOT binary",
                [binary],
                cwd=project,
                expect_stdout=expected,
            )
        )
    return steps


def qualify_legacy_control(cli: Path, workspace: Path) -> list[Step]:
    project = workspace / "legacy café control with spaces"
    project.mkdir()
    write(project / "math.tb", "fn legacy_bonus(value: i64) -> i64 {\n    value + 4\n}\n")
    write(
        project / "main.tb",
        """
        import { legacy_bonus } from "./math.tb"

        fn main() {
            let x = 3
            print(legacy_bonus(x))
        }
        """,
    )
    binary = project / ("legacy-control.exe" if os.name == "nt" else "legacy-control")
    write(project / "tests" / "legacy_test.tb", "@test\nfn legacy_addition() {\n    assert(2 + 2 == 4)\n}\n")
    steps = [
        run_cmd("check legacy control", [cli, "--edition", "2026", "check", "main.tb"], cwd=project),
        run_cmd(
            "run legacy control",
            [cli, "--edition", "2026", "run", "main.tb"],
            cwd=project,
            expect_stdout="7\n",
        ),
        run_cmd("test legacy control", [cli, "--edition", "2026", "test"], cwd=project),
        run_cmd("fmt --check legacy control", [cli, "--edition", "2026", "fmt", "--check", "main.tb"], cwd=project),
        run_cmd(
            "build legacy control",
            [cli, "--edition", "2026", "build", "main.tb", "-o", binary],
            cwd=project,
        ),
    ]
    if steps[-1].ok:
        steps.append(run_cmd("execute legacy AOT binary", [binary], cwd=project, expect_stdout="7\n"))
    return steps


def qualify_formatter_refusal(cli: Path, workspace: Path) -> list[Step]:
    source = workspace / "formatter café refusal.tb"
    write(source, 'function main(): void {\n  /* keep */\n  print("hello");\n}\n')
    original = source.read_bytes()
    steps = []
    for mode in ([], ["--check"]):
        label = "fmt --check" if mode else "fmt"
        step = run_cmd(
            f"{label} 2027 refusal", [cli, "--edition", "2027", "fmt", *mode, source],
            cwd=workspace, expect_exit=1, expect_stderr="file left unchanged",
        )
        steps.append(step)
        steps.append(Step(f"{label} refusal left bytes unchanged", True,
                          source.is_file() and source.read_bytes() == original))
    return steps


def qualify_errors(cli: Path, workspace: Path) -> list[Step]:
    steps = []
    for edition, content in [("2027", "function main(): void { print(missing_qualification_value); }"),
                             ("2026", "fn main() { print(missing_qualification_value) }")]:
        source = workspace / f"deliberate error {edition}.tb"
        write(source, content)
        for verb in ("check", "run", "build"):
            output = workspace / f"must-not-exist-{edition}"
            command = [cli, "--edition", edition, verb, source]
            if verb == "build":
                command.extend(["-o", output])
            steps.append(run_cmd(f"{verb} {edition} deliberate semantic error", command,
                                 cwd=workspace, expect_exit=1, expect_stderr="missing_qualification_value"))
            if verb == "build":
                steps.append(Step(f"{edition} failed build emitted no binary", True, not output.exists()))
    return steps


def qualify_sqlite(cli: Path, workspace: Path) -> list[Step]:
    """Verify typed SQLite values survive close and a fresh OS process, JIT/AOT."""
    project = workspace / "sqlite café persistence with spaces"
    project.mkdir()
    write(project / "write.tb", '''
        fn qualification_store() -> i64 ! str {
            let db = sqlite_open("persist café.db")?
            sqlite_exec(db, "CREATE TABLE t (n INTEGER, label TEXT, ratio REAL)")?
            let stmt = sqlite_prepare(db, "INSERT INTO t VALUES (?, ?, ?)")?
            sqlite_bind_int(stmt, 1, 7)
            sqlite_bind_str(stmt, 2, "seven café")
            sqlite_bind_float(stmt, 3, 3.5)
            sqlite_step(stmt)
            sqlite_finalize(stmt)
            sqlite_close(db)
            ok(0)
        }
        fn main() {
            match qualification_store() {
                ok(v) => print("stored")
                err(e) => print("error: {e}")
            }
        }
    ''')
    write(project / "read.tb", '''
        fn qualification_load() -> i64 ! str {
            let db = sqlite_open("persist café.db")?
            let stmt = sqlite_prepare(db, "SELECT n, label, ratio FROM t")?
            while sqlite_step(stmt) == 1 {
                print(sqlite_column_int(stmt, 0))
                print(sqlite_column_str(stmt, 1))
                print(sqlite_column_float(stmt, 2))
            }
            sqlite_finalize(stmt)
            sqlite_close(db)
            ok(0)
        }
        fn main() {
            match qualification_load() {
                ok(v) => assert(v == 0)
                err(e) => print("error: {e}")
            }
        }
    ''')
    steps = [run_cmd("SQLite JIT write persistent database", [cli, "--edition", "2026", "run", "write.tb"],
                     cwd=project, expect_stdout="stored\n"),
             run_cmd("SQLite JIT read reopened typed values", [cli, "--edition", "2026", "run", "read.tb"],
                     cwd=project, expect_stdout="7\nseven café\n3.5\n")]
    # Separate AOT write/read pair uses the exact same source, but a clean DB.
    for stem in ("write", "read"):
        binary = project / (stem + (".exe" if os.name == "nt" else ""))
        build = run_cmd(f"SQLite AOT build {stem}", [cli, "--edition", "2026", "build", f"{stem}.tb", "-o", binary], cwd=project)
        steps.append(build)
        if build.ok:
            if stem == "write":
                (project / "persist café.db").unlink(missing_ok=True)
            steps.append(run_cmd(f"SQLite AOT execute {stem}", [binary], cwd=project,
                                 expect_stdout="stored\n" if stem == "write" else "7\nseven café\n3.5\n"))
    return steps


def qualify_windows_noncore(cli: Path, workspace: Path) -> list[Step]:
    if platform.system() != "Windows":
        return [Step("Windows AOT non-core fail-loud contracts", False, False, incomplete=True,
                     note="not run: requires an actual Windows host, not cross-compilation")]
    steps = []
    for feature, expression in [("http_get", 'http_get("http://127.0.0.1:9")'),
                                ("channels", "channel()")]:
        source = workspace / f"windows-{feature}.tb"
        binary = workspace / f"windows-{feature}.exe"
        write(source, f"fn main() {{ let value = {expression} }}")
        build = run_cmd(f"Windows AOT {feature} build", [cli, "--edition", "2026", "build", source, "-o", binary], cwd=workspace)
        steps.append(build)
        if build.ok:
            steps.append(run_cmd(f"Windows AOT {feature} fails loudly", [binary], cwd=workspace,
                                 expect_exit=1, expect_stdout="", expect_stderr=f"runtime error: {feature} is not yet supported in Windows AOT"))
    return steps


def qualify_native_semantics(cli: Path, workspace: Path) -> list[Step]:
    """Frozen native feature oracles, mandatory in both execution modes."""
    fixtures = [
        ("field push", "field-push", '''
            type Box = { values: number[] };
            function main(): void {
              let box: Box = { values: [1, 2] };
              const alias = box;
              print(box.values.push(3));
              print(box.values.length);
              print(alias.values.length);
              const grid = [[1]];
              grid[0].push(2);
              grid[0].push(3);
              print(grid[0].push(4));
              print(grid[0].length);
              print(grid[0][3]);
            }
        ''', "3.0\n3.0\n2.0\n4.0\n4.0\n4.0\n"),
        ("Unicode", "unicode", '''
            function main(): void {
              print(upper("Straße"));
              print(lower("É"));
              print(trim(" x "));
              print(len(split("é", "")));
              print(lower("ΟΣ"));
              print(upper("ﬃ"));
              print(lower("İ"));
            }
        ''', "STRASSE\né\nx\n3\nος\nFFI\ni̇\n"),
    ]
    steps = []
    for label, stem, source, expected in fixtures:
        path = workspace / f"native {stem} café.tb"
        binary = workspace / (f"native-{stem}" + (".exe" if os.name == "nt" else ""))
        write(path, source)
        steps.append(run_cmd(f"native {label} JIT oracle", [cli, "--edition", "2027", "run", path],
                             cwd=workspace, expect_stdout=expected))
        build = run_cmd(f"native {label} AOT build", [cli, "--edition", "2027", "build", path, "-o", binary], cwd=workspace)
        steps.append(build)
        if build.ok:
            steps.append(run_cmd(f"native {label} AOT oracle", [binary], cwd=workspace, expect_stdout=expected))
    return steps


def discover_wasmtime(provided: str | None) -> Path | None:
    if provided:
        path = Path(provided).expanduser()
        return path.resolve() if path.is_file() else None
    candidates: list[str] = []
    candidates.append("/opt/homebrew/bin/wasmtime")
    found = shutil.which("wasmtime")
    if found:
        candidates.append(found)
    for candidate in candidates:
        path = Path(candidate).expanduser()
        if path.is_file():
            return path.resolve()
    return None


def wasm_diagnostic(
    cli: Path,
    workspace: Path,
    *,
    wasmtime: Path | None,
    require_execution: bool,
) -> list[Step]:
    project = workspace / "wasm diagnostic"
    project.mkdir()
    write(
        project / "float_index_2027.tb",
        """
        type Box = { value: number };

        function main(): void {
          const xs: number[] = [1.5, 2.5];
          const box: Box = { value: -2.5 };
          print(xs[0]);
          print(box.value);
          print(-xs[1]);
        }
        """,
    )
    output = project / "float_index.wasm"
    build = run_cmd(
        "wasm build edition2027 numeric index/field/unary smoke",
        [cli, "--edition", "2027", "build", "--target", "wasm", "float_index_2027.tb", "-o", output],
        cwd=project,
        required=require_execution,
        timeout=TIMEOUT_SECONDS,
    )
    steps = [build]
    expected = "1.5\n-2.5\n-2.5\n"
    if not build.ok:
        if not require_execution:
            build.incomplete = True
            build.note = (
                "optional WASM build diagnostic failed/unavailable on this host; "
                "not counted as native platform failure. stdout/stderr retain exact output."
            )
        return steps

    if wasmtime is None:
        note = (
            "required WASI execution oracle could not run because wasmtime was not "
            "provided or discovered"
            if require_execution
            else (
                "wasmtime not provided or discovered; WASI numeric execution oracle "
                "not run. Use --wasmtime or --require-wasi-execution to gate it."
            )
        )
        steps.append(
            Step(
                "wasi execute edition2027 numeric index/field/unary smoke",
                require_execution,
                False,
                incomplete=True,
                note=note,
            )
        )
        return steps

    run = run_cmd(
        "wasi execute edition2027 numeric index/field/unary smoke",
        [wasmtime, output],
        cwd=project,
        required=require_execution,
        expect_stdout=expected,
        timeout=TIMEOUT_SECONDS,
    )
    if run.ok:
        run.note = "WASI execution oracle matched expected float index/field/unary output"
    elif not require_execution:
        run.incomplete = True
        run.note = (
            f"optional WASI execution oracle failed; expected {expected!r}. "
            "Not counted as native platform failure unless --require-wasi-execution is set. "
            + run.note
        )
    steps.append(run)
    return steps


def run_qualification(args: argparse.Namespace) -> dict[str, object]:
    original_cli = executable(args.turbolang)
    original_lsp = executable(args.turbo_lsp)
    wasmtime = discover_wasmtime(args.wasmtime)
    workspace = Path(tempfile.mkdtemp(prefix="turbo-native-qualification "))
    steps: list[Step] = []
    try:
        cli, lsp = stage_install(original_cli, original_lsp, workspace)
        host = {
            "system": platform.system(),
            "machine": platform.machine(),
            "platform": platform.platform(),
            "python": sys.version.split()[0],
            "workspace": str(workspace),
            "staged_turbolang": str(cli),
            "staged_turbo_lsp": str(lsp),
            "turbolang_sha256": sha256_file(cli),
            "turbo_lsp_sha256": sha256_file(lsp),
            "turbolang_version": command_text([str(cli), "--version"], workspace),
            "turbo_lsp_version": command_text([str(lsp), "--version"], workspace),
            "cc_version": command_text([os.environ.get("CC", "cc"), "--version"], workspace),
            "rustc_version": command_text(["rustc", "--version", "--verbose"], workspace),
            "harness_sha256": sha256_file(Path(__file__).resolve()),
            "compiler_source_attestation": "not inferred from binary version; pair these hashes with build-owner evidence",
            "wasmtime": str(wasmtime) if wasmtime else None,
            "wasmtime_version": command_text([str(wasmtime), "--version"], workspace) if wasmtime else None,
            "wasi_execution_required": args.require_wasi_execution,
        }
        steps.append(run_cmd("turbolang --version", [cli, "--version"], cwd=workspace))
        steps.append(run_cmd("turbo-lsp --version", [lsp, "--version"], cwd=workspace))
        steps.extend(qualify_edition2027_project(cli, workspace))
        steps.extend(qualify_legacy_control(cli, workspace))
        steps.extend(qualify_formatter_refusal(cli, workspace))
        steps.extend(qualify_errors(cli, workspace))
        steps.extend(qualify_sqlite(cli, workspace))
        steps.extend(qualify_native_semantics(cli, workspace))
        steps.extend(qualify_windows_noncore(cli, workspace))
        steps.append(lsp_initialize_shutdown([lsp], workspace, "turbo-lsp initialize/shutdown"))
        steps.append(lsp_initialize_shutdown([cli, "lsp"], workspace, "turbolang lsp sibling initialize/shutdown"))
        if args.include_wasm_diagnostic or args.require_wasi_execution:
            steps.extend(
                wasm_diagnostic(
                    cli,
                    workspace,
                    wasmtime=wasmtime,
                    require_execution=args.require_wasi_execution,
                )
            )
        failed_required = [step.name for step in steps if step.required and not step.ok]
        return {
            "ok": not failed_required,
            "host": host,
            "failed_required": failed_required,
            "incomplete": [step.name for step in steps if step.incomplete],
            "qualification_scope": "this actual host and these exact executable hashes only; not release-candidate promotion",
            "capability_boundaries": {
                "wasi": "numeric index/field/unary fixture only; does not close BL-27B COW or certify general WASM parity",
                "browser": "not run: this runner has no browser execution oracle",
                "other_native_hosts": "not run: each host requires its own native execution evidence",
                "release_promotion": "not evaluated: requires two consecutive passing release candidates and human review",
            },
            "fixtures": {
                str(path.relative_to(workspace)): {"sha256": sha256_file(path), "source": path.read_text(encoding="utf-8")}
                for path in sorted(workspace.rglob("*"))
                if path.is_file() and path.suffix in (".tb", ".toml")
            },
            "steps": [step.to_json() for step in steps],
        }
    finally:
        if args.keep_workdir:
            print(f"kept native qualification workspace: {workspace}", file=sys.stderr)
        else:
            shutil.rmtree(workspace, ignore_errors=True)


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--turbolang", required=True, help="Path to staged or built turbolang binary")
    parser.add_argument("--turbo-lsp", required=True, help="Path to staged or built turbo-lsp binary")
    parser.add_argument(
        "--include-wasm-diagnostic",
        action="store_true",
        help="Run non-gating WASM capability diagnostic and include exact output",
    )
    parser.add_argument("--wasmtime", help="Path to wasmtime for optional WASI execution oracle")
    parser.add_argument(
        "--require-wasi-execution",
        action="store_true",
        help="Make the WASI execution oracle required; missing wasmtime/build/run failures fail the run",
    )
    parser.add_argument("--json", type=Path, help="Write machine-readable summary to this path")
    parser.add_argument("--keep-workdir", action="store_true", help="Keep temp workspace for debugging")
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    result = run_qualification(args)
    rendered = json.dumps(result, indent=2, sort_keys=True)
    print(rendered)
    if args.json:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(rendered + "\n", encoding="utf-8")
    return 0 if result["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
