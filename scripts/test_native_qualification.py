#!/usr/bin/env python3
import io
import json
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import native_qualification as nq


class NativeQualificationUnitTests(unittest.TestCase):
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
