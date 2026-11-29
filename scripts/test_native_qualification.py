#!/usr/bin/env python3
import io
import json
import sys
import tempfile
import time
import unittest
from unittest.mock import patch
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import native_qualification as nq


class NativeQualificationUnitTests(unittest.TestCase):
    def fake_python_compiler(self, root, script):
        compiler = root / "fake compiler café.py"
        compiler.write_text(script, encoding="utf-8")
        real_run = nq.run_cmd
        def run(name, command, **options):
            return real_run(name, [sys.executable, *command], **options)
        return compiler, patch.object(nq, "run_cmd", side_effect=run)

    def test_fake_compiler_formatter_refusal_accepts_honest_failure(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            compiler, runner = self.fake_python_compiler(root,
                "import sys\nassert sys.argv[1:4] == ['--edition','2027','fmt']\n"
                "print('was not formatted: file left unchanged', file=sys.stderr)\nsys.exit(1)\n")
            with runner:
                steps = nq.qualify_formatter_refusal(compiler, root)
            self.assertTrue(all(step.ok for step in steps), [s.to_json() for s in steps])

    def test_fake_compiler_sqlite_detects_wrong_numeric_representation(self):
        for wrong in (False, True):
            with self.subTest(wrong=wrong), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                read_output = "7.0\nseven café\n3.5\n" if wrong else "7\nseven café\n3.5\n"
                script = (
                    "import pathlib, sys\n"
                    "assert sys.argv[1:3] == ['--edition','2026']\n"
                    "verb, source = sys.argv[3:5]\n"
                    f"output = 'stored\\n' if source == 'write.tb' else {read_output!r}\n"
                    "if verb == 'run':\n sys.stdout.write(output)\n"
                    "elif verb == 'build':\n pathlib.Path(sys.argv[-1]).write_text('import sys; sys.stdout.write(' + repr(output) + ')', encoding='utf-8')\n"
                    "else:\n sys.exit(99)\n"
                )
                compiler, runner = self.fake_python_compiler(root, script)
                with runner:
                    steps = nq.qualify_sqlite(compiler, root)
                failed = [s.name for s in steps if not s.ok]
                self.assertEqual(bool(failed), wrong, failed)
                if wrong:
                    self.assertEqual(failed, ["SQLite JIT read reopened typed values", "SQLite AOT execute read"])

    def test_run_command_timeout_is_bounded_and_required_failure(self):
        with tempfile.TemporaryDirectory() as temp:
            started = time.monotonic()
            step = nq.run_cmd("hang", [sys.executable, "-c", "import time; time.sleep(60)"], cwd=Path(temp), timeout=0.1)
            self.assertFalse(step.ok)
            self.assertTrue(step.required)
            self.assertLess(time.monotonic() - started, 3)

    def test_lsp_missing_executable_is_failed_step(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            step = nq.lsp_initialize_shutdown([root / "does-not-exist"], root, "missing")
            self.assertFalse(step.ok)
            self.assertIn("spawn failed", step.note)

    def test_lsp_handshake_drains_stderr_and_rejects_bad_response(self):
        for bad in (False, True):
            with self.subTest(bad=bad), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                server = root / "fake lsp.py"
                server.write_text(
                    "import json,sys\n"
                    "def receive():\n"
                    " header=sys.stdin.buffer.readline(); sys.stdin.buffer.readline()\n"
                    " return json.loads(sys.stdin.buffer.read(int(header.split(b':')[1])))\n"
                    "def send(value):\n"
                    " body=json.dumps(value).encode(); sys.stdout.buffer.write(b'Content-Length: '+str(len(body)).encode()+b'\\r\\n\\r\\n'+body); sys.stdout.buffer.flush()\n"
                    "sys.stderr.write('x'*200000); sys.stderr.flush()\n"
                    "receive()\n"
                    f"send({{'id': {99 if bad else 1}, 'result': {{'capabilities': {{}}}}}})\n"
                    "receive(); receive(); send({'id':2,'result':None}); receive()\n",
                    encoding="utf-8",
                )
                step = nq.lsp_initialize_shutdown([sys.executable, server], root, "fake", timeout=2)
                self.assertEqual(step.ok, not bad, step.to_json())
                self.assertEqual(len(step.stderr), 200000)

    def test_expected_error_requires_exact_exit_and_diagnostic(self):
        with tempfile.TemporaryDirectory() as temp:
            for code, diagnostic, ok in [(1, "E0100", True), (0, "E0100", False), (2, "E0100", False), (1, "other", False)]:
                step = nq.run_cmd("negative", [sys.executable, "-c", f"import sys; print({diagnostic!r}, file=sys.stderr); sys.exit({code})"], cwd=Path(temp), expect_exit=1, expect_stderr="E0100")
                self.assertEqual(step.ok, ok, step.to_json())

    def test_formatter_refusal_checks_bytes_not_only_exit(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            def fake(name, command, **kwargs):
                Path(command[-1]).write_text("clobbered", encoding="utf-8")
                return nq.Step(name, True, True, exit_code=1)
            with patch.object(nq, "run_cmd", side_effect=fake):
                steps = nq.qualify_formatter_refusal(Path("fake"), root)
            self.assertTrue(any(not step.ok and "unchanged" in step.name for step in steps))

    def test_windows_contract_is_not_claimed_on_mac(self):
        with tempfile.TemporaryDirectory() as temp:
            with patch.object(nq.platform, "system", return_value="Darwin"), patch.object(nq, "run_cmd") as run:
                steps = nq.qualify_windows_noncore(Path("fake"), Path(temp))
            run.assert_not_called()
            self.assertTrue(steps[0].incomplete)
            self.assertFalse(steps[0].ok)

    def test_windows_contract_builds_and_requires_noncore_diagnostics(self):
        with tempfile.TemporaryDirectory() as temp:
            with patch.object(nq.platform, "system", return_value="Windows"), patch.object(nq, "run_cmd", side_effect=lambda name, command, **kwargs: nq.Step(name, True, True)) as run:
                steps = nq.qualify_windows_noncore(Path("fake"), Path(temp))
            self.assertEqual(len(steps), 4)
            negatives = [call.kwargs for call in run.call_args_list if call.kwargs.get("expect_exit") == 1]
            self.assertEqual(len(negatives), 2)
            self.assertTrue(all("Windows AOT" in options["expect_stderr"] for options in negatives))

    def test_staged_install_preserves_exact_bytes_in_unicode_space_path(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            cli, lsp = root / "cli", root / "lsp"
            cli.write_bytes(b"cli exact bytes")
            lsp.write_bytes(b"lsp exact bytes")
            staged_cli, staged_lsp = nq.stage_install(cli, lsp, root)
            self.assertIn("café", str(staged_cli))
            self.assertIn(" ", str(staged_cli.parent))
            self.assertEqual(nq.sha256_file(cli), nq.sha256_file(staged_cli))
            self.assertEqual(nq.sha256_file(lsp), nq.sha256_file(staged_lsp))

    def test_optional_wasi_missing_oracle_is_incomplete_never_pass(self):
        with tempfile.TemporaryDirectory() as temp:
            with patch.object(nq, "run_cmd", return_value=nq.Step("build", False, True)):
                steps = nq.wasm_diagnostic(Path("fake"), Path(temp), wasmtime=None, require_execution=False)
            self.assertFalse(steps[-1].ok)
            self.assertTrue(steps[-1].incomplete)
            self.assertFalse(steps[-1].required)

    def test_native_semantic_contract_requires_fixed_outputs_in_jit_and_aot(self):
        with tempfile.TemporaryDirectory() as temp:
            seen = []
            def fake(name, command, **options):
                seen.append((name, options))
                return nq.Step(name, True, True)
            with patch.object(nq, "run_cmd", side_effect=fake):
                nq.qualify_native_semantics(Path("fake"), Path(temp))
            for label in ("field push", "Unicode"):
                oracles = [options["expect_stdout"] for name, options in seen if label in name and "expect_stdout" in options]
                self.assertEqual(len(oracles), 2)
                self.assertEqual(oracles[0], oracles[1])
            self.assertTrue(any(options.get("expect_stdout") == "3.0\n3.0\n2.0\n4.0\n4.0\n4.0\n" for _, options in seen))

    def test_sqlite_reopens_database_in_separate_invocations(self):
        with tempfile.TemporaryDirectory() as temp:
            seen = []
            def fake(name, command, **kwargs):
                seen.append((name, list(map(str, command)), kwargs))
                return nq.Step(name, True, True)
            with patch.object(nq, "run_cmd", side_effect=fake):
                steps = nq.qualify_sqlite(Path("fake"), Path(temp))
            self.assertTrue(all(step.ok for step in steps))
            self.assertTrue(any("write" in name and "run" in cmd for name, cmd, _ in seen))
            self.assertTrue(any("read" in name and "run" in cmd for name, cmd, _ in seen))
            self.assertTrue(any(options.get("expect_stdout") == "7\nseven café\n3.5\n" for _, _, options in seen))

    def test_normalize_newlines_keeps_content_but_removes_crlf_difference(self):
        self.assertEqual(nq.normalize_newlines("a\r\nb\n"), "a\nb\n")

    def test_json_rpc_frame_uses_exact_content_length(self):
        payload = {"jsonrpc": "2.0", "id": 1, "method": "shutdown"}
        frame = nq.json_rpc_frame(payload)
        header, body = frame.split(b"\r\n\r\n", 1)
        length = int(header.decode("ascii").split(": ", 1)[1])
        self.assertEqual(length, len(body))
        self.assertEqual(json.loads(body.decode("utf-8")), payload)

    def test_read_lsp_message_parses_content_length_framed_json(self):
        payload = {"jsonrpc": "2.0", "id": 1, "result": {"capabilities": {}}}
        stream = io.BytesIO(nq.json_rpc_frame(payload))
        self.assertEqual(nq.read_lsp_message(stream), payload)

    def test_required_stdout_mismatch_fails_step(self):
        step = nq.Step(
            name="example",
            required=True,
            ok=False,
            command=["turbolang", "run"],
            stdout="got",
            note="stdout mismatch",
        )
        encoded = step.to_json()
        self.assertTrue(encoded["required"])
        self.assertFalse(encoded["ok"])
        self.assertIn("stdout mismatch", encoded["note"])

    def test_silent_lsp_times_out_and_returns_failed_required_step(self):
        with tempfile.TemporaryDirectory(prefix="turbo-fake-lsp ") as temp:
            root = Path(temp)
            fake_lsp = root / "fake_lsp.py"
            fake_lsp.write_text(
                "import time\n"
                "time.sleep(60)\n",
                encoding="utf-8",
            )
            started = time.monotonic()
            step = nq.lsp_initialize_shutdown(
                [sys.executable, str(fake_lsp)],
                root,
                "fake silent lsp",
                timeout=0.2,
            )
            elapsed = time.monotonic() - started
            self.assertLess(elapsed, 3.0)
            self.assertTrue(step.required)
            self.assertFalse(step.ok)
            self.assertIn("timed out reading LSP message", step.note)
            self.assertIn("process killed and reaped", step.note)


if __name__ == "__main__":
    unittest.main()
