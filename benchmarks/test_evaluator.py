"""Regression tests for the measurement/evidence contract (stdlib only)."""

import json
import contextlib
import io
import math
import os
import shutil
from pathlib import Path
import sys
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import evaluator as ev


def pairs(ratio, batches=3, count=20):
    return [dict(batch=b, pair=i, turbo_ns=round(300_000_000 * ratio),
                 rust_ns=300_000_000) for b in range(batches) for i in range(count)]


class StatisticsTests(unittest.TestCase):
    def test_constant_ratio_and_geometric_mean(self):
        result = ev.summarize({"a": pairs(1.0), "b": pairs(1.21)}, draws=100)
        self.assertAlmostEqual(result["geomean_ratio"], 1.1)
        self.assertEqual(result["cases"]["b"]["ratio_ci95"], [1.21, 1.21])
        self.assertEqual(result["cases"]["a"]["pair_count"], 60)
        self.assertAlmostEqual(result["geomean_ci95"][1], 1.1)

    def test_seed_is_reproducible_and_batch_variation_survives(self):
        data = pairs(1.0)
        for p in data:
            if p["batch"] == 2:
                p["turbo_ns"] *= 2
        a = ev.summarize({"a": data}, draws=500, seed=5)
        self.assertEqual(a, ev.summarize({"a": data}, draws=500, seed=5))
        self.assertGreater(a["cases"]["a"]["ratio_ci95"][1], 1)

    def test_invalid_samples_are_not_silently_dropped(self):
        for duration in [0, -1, math.nan, math.inf, True]:
            with self.subTest(duration=duration), self.assertRaises(ValueError):
                ev.summarize({"a": [dict(batch=0, pair=0, turbo_ns=duration, rust_ns=1)]})
        with self.assertRaises(ValueError):
            ev.summarize({})
        with self.assertRaises(ValueError):
            ev.summarize({"a": []})
        with self.assertRaises(ValueError):
            ev.summarize({"a": pairs(1, batches=1), "b": pairs(1, batches=2)})

    def test_individual_outlier_cannot_hide_in_average(self):
        stats = ev.summarize({"fast": pairs(.6), "slow": pairs(1.5)}, draws=100)
        self.assertLess(stats["geomean_ratio"], 1.15)
        self.assertEqual(ev.cpu_verdict(stats)["status"], "fail")

    def test_uncertainty_is_not_a_pass(self):
        stats = ev.summarize({"a": pairs(1)}, draws=100)
        stats["geomean_ci95"] = [1.0, 1.2]
        self.assertEqual(ev.cpu_verdict(stats)["status"], "inconclusive")

    def test_pending_scope_prevents_qualification(self):
        stats = ev.summarize({"a": pairs(.9)}, draws=100)
        self.assertEqual(ev.cpu_verdict(stats)["status"], "pass")
        verdict = ev.cpu_verdict(stats, blockers=["missing fixtures", "unvalidated host"])
        self.assertEqual(verdict["status"], "incomplete")
        self.assertEqual(len(verdict["blockers"]), 2)

    def test_percentile_and_rss_units(self):
        self.assertEqual(ev.percentile([1, 2, 3], .5), 2)
        self.assertEqual(ev.rss_bytes(123, "darwin"), 123)
        self.assertEqual(ev.rss_bytes(123, "linux"), 123 * 1024)
        with self.assertRaises(ValueError):
            ev.rss_bytes(123, "win32")


@unittest.skipUnless(sys.platform in ("darwin", "linux"), "wait4 host contract")
class ProcessTests(unittest.TestCase):
    def test_measurement_lock_rejects_overlap_and_releases(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "lock"
            with ev.measurement_lock(path):
                script = ("import sys;sys.path.insert(0,sys.argv[1]);import evaluator as e;"
                          "\nwith e.measurement_lock(e.Path(sys.argv[2])): pass")
                sample = ev.run_process([sys.executable, "-c", script,
                                         str(Path(ev.__file__).parent), str(path)])
                self.assertEqual(sample["status"], "failed")
                self.assertIn("another evaluator", sample["stderr"])
            with ev.measurement_lock(path):
                pass

    def test_captures_child_not_runner_and_checks_output(self):
        sample = ev.run_process([sys.executable, "-c", "print('answer')"], timeout_s=5)
        self.assertEqual(sample["status"], "ok")
        self.assertGreater(sample["elapsed_ns"], 0)
        self.assertGreater(sample["peak_rss_bytes"], 0)
        self.assertEqual(sample["stdout"], "answer\n")
        ev.check_output(sample, b"answer\n")
        with self.assertRaises(ev.EvaluationError):
            ev.check_output(sample, b"not answer\n")

    def test_nonzero_exit_is_retained_and_rejected(self):
        sample = ev.run_process([sys.executable, "-c",
                                 "import sys; print('oops',file=sys.stderr);sys.exit(7)"])
        self.assertEqual(sample["exit_code"], 7)
        self.assertEqual(sample["status"], "failed")
        self.assertIn("oops", sample["stderr"])
        with self.assertRaises(ev.EvaluationError):
            ev.check_output(sample, b"")

    def test_matching_stdout_does_not_hide_stderr(self):
        sample = ev.run_process([sys.executable, "-c",
                                 "import sys;print('answer');print('warning',file=sys.stderr)"])
        with self.assertRaises(ev.EvaluationError):
            ev.check_output(sample, b"answer\n")

    def test_timeout_reaps_child(self):
        sample = ev.run_process([sys.executable, "-c", "import time;time.sleep(30)"], timeout_s=.05)
        self.assertEqual(sample["status"], "timeout")
        with self.assertRaises(ChildProcessError):
            os.waitpid(sample["pid"], os.WNOHANG)

    def test_group_signal_denial_still_reaps_owned_child(self):
        with patch.object(ev.os, "killpg", side_effect=PermissionError("group already gone or denied")):
            sample = ev.run_process([sys.executable, "-c", "import time;time.sleep(30)"], timeout_s=.05)
        self.assertEqual(sample["status"], "timeout")
        with self.assertRaises(ChildProcessError):
            os.waitpid(sample["pid"], os.WNOHANG)

    def test_bounded_output_and_launch_failure(self):
        sample = ev.run_process([sys.executable, "-c", "print('x'*4096)"], max_output_bytes=100)
        self.assertEqual(sample["status"], "output_limit")
        self.assertLessEqual(len(sample["stdout"]), 100)
        self.assertIsNone(sample["stdout_sha256"])
        sample = ev.run_process(["/nonexistent/turbo-evaluator-fixture"])
        self.assertEqual(sample["status"], "launch_error")
        self.assertIsNone(sample["peak_rss_bytes"])

    def test_invalid_limits_rejected(self):
        for timeout in [0, -1, math.nan, math.inf]:
            with self.assertRaises(ValueError):
                ev.run_process([sys.executable], timeout_s=timeout)


class OracleTests(unittest.TestCase):
    def test_batched_fib_oracle_matches_recursive_holdouts(self):
        def recursive(n):
            return n if n <= 1 else recursive(n - 1) + recursive(n - 2)
        for size in range(2, 9):
            for rounds in (1, 2, 5, 17):
                checksum = 0
                for step in range(rounds):
                    checksum = (checksum * 65599 + recursive(size - 2 + (checksum + step) % 3)) % 1_000_000_007
                self.assertEqual(ev.fib_oracle(size, rounds), f"{checksum}\n{rounds}\n{size}\n".encode())
        for size, rounds in ((1, 1), (41, 1), (40, 0), (40, 65)):
            with self.assertRaises(ValueError):
                ev.fib_oracle(size, rounds)

    def test_fib_batch_contract_is_versioned_bounded_and_source_pinned(self):
        manifest = ev.load_manifest()
        self.assertEqual(manifest["suite_version"], "g2.1-v8")
        case = manifest["cases"]["fib"]
        self.assertIn("batched", case["turbo_source"])
        self.assertEqual(case["environment"], dict(TURBO_BENCH_SIZE="40", TURBO_BENCH_STEPS="16"))
        for parameters in ({}, {"TURBO_BENCH_SIZE": "1", "TURBO_BENCH_STEPS": "16"},
                           {"TURBO_BENCH_SIZE": "40", "TURBO_BENCH_STEPS": "65"}):
            with tempfile.TemporaryDirectory() as temp:
                case["environment"] = parameters
                path = Path(temp) / "manifest.json"
                path.write_text(json.dumps(manifest))
                with self.assertRaisesRegex(ValueError, "fib parameters"):
                    ev.load_manifest(path)

    def test_rust_host_selection_fails_closed(self):
        self.assertEqual(ev.rust_host_target("rustc 1.90\nhost: aarch64-apple-darwin\n"),
                         "aarch64-apple-darwin")
        for version in ("unavailable: timeout", "host: ", "host: ../target.json",
                        "host: linux\nhost: darwin"):
            with self.assertRaises(ev.EvaluationError):
                ev.rust_host_target(version)

    def test_cargo_reference_uses_reported_target_artifact(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "reference.rs"
            artifact = root / "configured-target" / "reference.exe"
            artifact.parent.mkdir()
            artifact.write_bytes(b"reported build")
            message = dict(reason="compiler-artifact",
                           target=dict(kind=["example"], src_path=str(source)),
                           executable=str(artifact), fresh=True)
            encoded = json.dumps(message)
            self.assertEqual(ev.cargo_example_artifact("build output\n" + encoded, source), artifact.resolve())
            for output in ("", encoded + "\n" + encoded,
                           json.dumps(dict(message, executable=None)),
                           json.dumps(dict(message, executable=str(root / "missing"))),
                           json.dumps(dict(message, target=dict(kind=["example"], src_path="wrong.rs")))):
                with self.subTest(output=output), self.assertRaises(ev.EvaluationError):
                    ev.cargo_example_artifact(output, source)

    def test_json_manifest_rejects_unbounded_or_unpinned_builds(self):
        mutations = [
            ("environment", {}, "JSON parameters"),
            ("environment", {"TURBO_BENCH_SIZE": "4097", "TURBO_BENCH_STEPS": "1"}, "JSON parameters"),
            ("environment", {"TURBO_BENCH_SIZE": "1", "TURBO_BENCH_STEPS": "513"}, "JSON parameters"),
            ("rust_build", "shell", "unsupported Rust build"),
            ("rust_source", "turbo/benchmarks/rust/fib.rs", "workspace example source"),
            ("qualification_blockers", [""], "invalid qualification blockers"),
            ("qualification_blockers", "pending", "invalid qualification blockers"),
        ]
        for key, value, error in mutations:
            with self.subTest(key=key, value=value), tempfile.TemporaryDirectory() as temp:
                manifest = ev.load_manifest()
                manifest["cases"]["json_transform"][key] = value
                path = Path(temp) / "cases.json"
                path.write_text(json.dumps(manifest))
                with self.assertRaisesRegex(ValueError, error):
                    ev.load_manifest(path)
        for dependency in ("turbo/benchmarks/gen_json_input.py", "turbo/Cargo.toml",
                           "turbo/Cargo.lock", "turbo/crates/turbo-cli/Cargo.toml"):
            with self.subTest(dependency=dependency), tempfile.TemporaryDirectory() as temp:
                manifest = ev.load_manifest()
                del manifest["cases"]["json_transform"]["source_sha256"][dependency]
                path = Path(temp) / "cases.json"
                path.write_text(json.dumps(manifest))
                with self.assertRaisesRegex(ValueError, "unfingerprinted JSON input/dependency"):
                    ev.load_manifest(path)

    def test_json_transform_oracle_matches_literal_rounds(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "input.ndjson"
            generated = ev.run_process([sys.executable, ev.ROOT / "turbo/benchmarks/gen_json_input.py", path, "8"])
            ev.check_output(generated, b"")
            first = path.read_bytes()
            ev.check_output(ev.run_process([sys.executable, ev.ROOT / "turbo/benchmarks/gen_json_input.py", path, "8"]), b"")
            self.assertEqual(first, path.read_bytes())
            rows = [json.loads(line) for line in path.read_text().split("\n")[:-1]]
            for rounds in (1, 2, 5):
                counts = {}
                size = 0
                for _ in range(rounds):
                    for row in rows:
                        if row["active"] and row["id"] % 5 != 0:
                            result = dict(id=row["id"], score=row["score"] * 3 + row["id"],
                                          title="task:" + row["title"])
                            encoded = json.dumps(result, ensure_ascii=False, separators=(",", ":"))
                            counts[encoded] = counts.get(encoded, 0) + 1
                            size += len(encoded.encode())
                expected = "".join(f"{row}\t{counts[row]}\n" for row in sorted(counts))
                expected += f"TOTAL {sum(counts.values())} {size} {8 * rounds}\n"
                self.assertEqual(ev.json_transform_oracle(path, 8, rounds), expected.encode())

    def test_json_transform_oracle_rejects_wrong_schema_and_bounds(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "input"
            for row in (dict(id=1, active=1, score=0, title="x"),
                        dict(id=1, active=True, score=1001, title="x"),
                        dict(id=1, active=True, score=0, title="\0"), dict(id=1)):
                path.write_text(json.dumps(row) + "\n")
                with self.assertRaises(ValueError):
                    ev.json_transform_oracle(path, 1, 1)
            for size, rounds in ((0,1), (4097,1), (1,0), (1,513)):
                with self.assertRaises(ValueError):
                    ev.json_transform_oracle(path, size, rounds)

    def test_tree_oracle_matches_recursive_reference(self):
        def visit(depth, seed):
            value = seed % 1000
            if depth == 0:
                return value
            left = visit(depth - 1, (seed * 48271 + 17) % 2147483647)
            right = visit(depth - 1, (seed * 69621 + 31) % 2147483647)
            return (left * 33 + value * 17 + right * 97) % 1_000_000_007

        for depth, rounds in ((1, 1), (2, 3), (6, 2), (8, 4)):
            checksum = 0
            for step in range(rounds):
                checksum = (checksum * 65599 + visit(depth, 7 + step * 7919)) % 1_000_000_007
            nodes = ((1 << (depth + 1)) - 1) * rounds
            self.assertEqual(ev.tree_oracle(depth, rounds), f"{checksum}\n{nodes}\n{rounds}\n".encode())

    def test_tree_oracle_rejects_unbounded_work(self):
        for depth, rounds in ((0, 1), (21, 1), (1, 0), (1, 65)):
            with self.assertRaises(ValueError):
                ev.tree_oracle(depth, rounds)

    def test_tree_manifest_requires_bounded_parameters_and_boolean_contract(self):
        for changes in ({"environment": {}},
                        {"environment": {"TURBO_BENCH_SIZE": "21", "TURBO_BENCH_STEPS": "1"}},
                        {"environment": {"TURBO_BENCH_SIZE": "1", "TURBO_BENCH_STEPS": "65"}},
                        {"require_zero_live": "true"}):
            with tempfile.TemporaryDirectory() as temp:
                manifest = ev.load_manifest()
                manifest["cases"]["tree_walk"].update(changes)
                path = Path(temp) / "cases.json"
                path.write_text(json.dumps(manifest))
                with self.assertRaises(ValueError):
                    ev.load_manifest(path)

    def test_string_oracle_matches_literal_record_processing(self):
        import re
        corpus = ev.ROOT / "turbo/benchmarks/string_tokens_corpus.txt"
        lines = corpus.read_text().splitlines()
        for steps in (1, 2, 7, 8, 9, 31):
            counts = {}
            processed_bytes = 0
            for step in range(steps):
                line = lines[step % len(lines)]
                processed_bytes += len(line.encode())
                for raw in line.split("|"):
                    token = re.sub(r"^[ \t\r\n]+|[ \t\r\n]+$", "", raw)
                    token = re.sub("INFO:", "info:", token)
                    token = re.sub("WARN:", "warn:", token).replace("—", "-")
                    if token:
                        counts[token] = counts.get(token, 0) + 1
            expected = "".join(f"{key} {counts[key]}\n" for key in sorted(counts))
            expected += f"TOTAL {sum(counts.values())} {len(counts)} {processed_bytes}\n"
            self.assertEqual(ev.string_tokens_oracle(corpus, steps), expected.encode())

    def test_string_oracle_preserves_unicode_and_rejects_invalid_corpus(self):
        with tempfile.TemporaryDirectory() as temp:
            corpus = Path(temp) / "tokens.txt"
            corpus.write_text(" INFO: É | WARN: é | INFO: 🙂 | INFO: a—b \n")
            self.assertEqual(ev.string_tokens_oracle(corpus, 1),
                             "info: a-b 1\ninfo: É 1\ninfo: 🙂 1\nwarn: é 1\nTOTAL 4 4 49\n".encode())
            for contents in ("", "no trailing newline", "nul\0\n", "\u00a0INFO: x\n"):
                corpus.write_text(contents)
                with self.assertRaises(ValueError):
                    ev.string_tokens_oracle(corpus, 1)

    def test_string_golden_and_manifest_contract(self):
        corpus = ev.ROOT / "turbo/benchmarks/string_tokens_corpus.txt"
        golden = ev.ROOT / "turbo/benchmarks/string_tokens_corpus.expected"
        self.assertEqual(ev.string_tokens_oracle(corpus, 8), golden.read_bytes())
        for parameters in ({}, {"TURBO_BENCH_STEPS": "16777217"},
                           {"TURBO_BENCH_STEPS": "1", "TURBO_BENCH_SIZE": "1"}):
            with tempfile.TemporaryDirectory() as temp:
                manifest = ev.load_manifest()
                manifest["cases"]["string_tokens"]["environment"] = parameters
                path = Path(temp) / "cases.json"
                path.write_text(json.dumps(manifest))
                with self.assertRaisesRegex(ValueError, "string token parameters"):
                    ev.load_manifest(path)
        with tempfile.TemporaryDirectory() as temp:
            manifest = ev.load_manifest()
            del manifest["cases"]["string_tokens"]["source_sha256"]["turbo/benchmarks/string_tokens_corpus.txt"]
            path = Path(temp) / "cases.json"
            path.write_text(json.dumps(manifest))
            with self.assertRaisesRegex(ValueError, "unfingerprinted string token corpus"):
                ev.load_manifest(path)

    def test_particle_oracle_matches_exact_fixed_step_simulation(self):
        # Integer lattice simulation is independent of the closed-form oracle.
        # Velocity/acceleration units are 1/1024, position units are 1/65536.
        for size, steps in ((1, 1), (3, 7), (17, 64), (257, 513), (1, 65536), (10000, 1)):
            seed = 7
            checksum = 0
            for _ in range(size):
                values = []
                for _ in range(6):
                    seed = (seed * 48271) % 2147483647
                    values.append(seed % 2048 - 1024)
                x, y, vx, vy, ax, ay = values
                x *= 64
                y *= 64
                for _ in range(steps):
                    vx += ax
                    vy += ay
                    x += vx
                    y += vy
                for value in (x, y, vx * 64, vy * 64, ax * 64, ay * 64):
                    checksum = (checksum * 33 + value) % 1_000_000_007
            expected = f"{checksum}\n{size}\n{steps}\n".encode()
            self.assertEqual(ev.particle_oracle(size, steps), expected)

    def test_particle_oracle_rejects_outside_exact_lattice_contract(self):
        for size, steps in ((0, 1), (1, 0), (10001, 1), (1, 65537)):
            with self.assertRaises(ValueError):
                ev.particle_oracle(size, steps)

    def test_particle_manifest_requires_both_bounded_parameters(self):
        for parameters in ({}, {"TURBO_BENCH_SIZE": "1"},
                           {"TURBO_BENCH_SIZE": "10001", "TURBO_BENCH_STEPS": "1"},
                           {"TURBO_BENCH_SIZE": "1", "TURBO_BENCH_STEPS": "65537"}):
            with tempfile.TemporaryDirectory() as temp:
                manifest = ev.load_manifest()
                manifest["cases"]["particle_update"]["environment"] = parameters
                path = Path(temp) / "cases.json"
                path.write_text(json.dumps(manifest))
                with self.assertRaisesRegex(ValueError, "particle parameters"):
                    ev.load_manifest(path)

    def test_buffer_oracle_matches_independent_literal_simulation(self):
        for n in (1, 2, 255, 256, 257, 513, 1025):
            data = bytearray((i * 17 + 23) % 256 for i in range(n))
            checksum = 0
            for step in range(4):
                for i in range(n):
                    data[i] = (data[i] + step + 1) % 256
                    checksum = (checksum * 33 + data[i]) % 1_000_000_007
            expected = f"{checksum}\n{data[0]}\n{data[-1]}\n".encode()
            self.assertEqual(ev.buffer_oracle(n), expected)

    def test_hashmap_oracle_matches_two_independent_key_domains(self):
        for n in (1, 7, 31, 1000):
            numeric, textual = {}, {}
            seed = 7
            for step in range(n):
                seed = (seed * 1103515245 + 12345) % 2147483648
                key = seed % 4096
                name = f"k{key}"
                numeric[key] = numeric.get(key, 0) + 1
                textual[name] = textual.get(name, 0) + 1
                if step % 7 == 0:
                    numeric.pop((key + 17) % 4096, None)
                    textual.pop(f"k{(key + 17) % 4096}", None)
            a = sum((key + 1) * value for key, value in numeric.items())
            b = sum((int(key[1:]) + 1) * value for key, value in textual.items())
            expected = f"{a}\n{b}\n{len(numeric)}\n{len(textual)}\n".encode()
            self.assertEqual(ev.hashmap_oracle(n), expected)

    def test_allocation_profile_rejects_missing_invalid_and_unbalanced_evidence(self):
        base = dict(schema_version=1, coverage="shared_header_arc", scope_end="entry_return", valid=True,
                    allocations=1, heap_allocations=1, arena_allocations=0, heap_frees=1,
                    arena_reclaims=0, total_data_bytes=32, total_header_bytes=16,
                    live_allocations=0, peak_live_allocations=1, live_data_bytes=0,
                    peak_live_data_bytes=32, live_header_bytes=0, retain_calls=1,
                    release_calls=2, retain_ops=1, release_ops=2, unknown_frees=0,
                    errors=0, peak_observer_bytes=524328)

        def sample(record):
            return dict(status="ok", stdout="ok\n", stdout_sha256=ev.digest(b"ok\n"),
                        stderr="TURBO_ALLOC_PROFILE " + json.dumps(record) + "\n")

        self.assertEqual(ev.parse_allocation_profile(sample(base), b"ok\n"), base)
        self.assertEqual(ev.parse_allocation_profile(sample(base), b"ok\n", require_zero_live=True), base)
        live = dict(base, heap_frees=0, live_allocations=1, live_data_bytes=32, live_header_bytes=16)
        self.assertEqual(ev.parse_allocation_profile(sample(live), b"ok\n"), live)
        with self.assertRaisesRegex(ev.EvaluationError, "live allocations"):
            ev.parse_allocation_profile(sample(live), b"ok\n", require_zero_live=True)
        with tempfile.TemporaryDirectory() as temp:
            events = []
            with patch.object(ev, "run_process", side_effect=[dict(status="ok"), sample(live)]), \
                 patch.object(ev, "file_digest", return_value="binary-fingerprint"):
                with self.assertRaisesRegex(ev.EvaluationError, "live allocations"):
                    ev.profile_case("tree_walk", dict(turbo_source="turbo/benchmarks/bench_tree_walk.tb",
                        require_zero_live=True), dict(env={}, expected=b"ok\n"),
                        Path(temp), "/compiler", 1, 10, events.append)
            self.assertEqual(events[-1]["kind"], "allocation_profile")
            self.assertEqual(events[-1]["sample"], sample(live))
        for changes in [dict(valid=False), dict(heap_frees=0), dict(total_data_bytes=1),
                        dict(allocations=True), dict(errors=1), dict(coverage="all_heap"),
                        dict(schema_version=True), dict(schema_version=1.0)]:
            with self.subTest(changes=changes), self.assertRaises(ev.EvaluationError):
                ev.parse_allocation_profile(sample(dict(base, **changes)), b"ok\n")
        for stderr in ["", "warning\n" + sample(base)["stderr"], sample(base)["stderr"] * 2]:
            with self.assertRaises(ev.EvaluationError):
                ev.parse_allocation_profile(dict(sample(base), stderr=stderr), b"ok\n")

    def test_wordcount_oracle_ties_and_empty(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "input"
            path.write_bytes(b"b a b a\n c ")
            self.assertEqual(ev.wordcount_oracle(path), b"a 2\nb 2\nc 1\nTOTAL 5 3\n")
            path.write_bytes(b"")
            self.assertEqual(ev.wordcount_oracle(path), b"TOTAL 0 0\n")

    def test_manifest_preserves_missing_scope(self):
        manifest = ev.load_manifest()
        self.assertEqual(manifest["schema_version"], 1)
        self.assertIn("fib", manifest["cases"])
        self.assertIn("worker", manifest["cases"])
        self.assertEqual(manifest["cases"]["worker"]["status"], "pending_fixture")
        for case in manifest["cases"].values():
            self.assertEqual(case["controlled_status"], "pending_capability")

    def test_manifest_rejects_unregistered_and_unfingerprinted_cases(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "cases.json"
            manifest = ev.load_manifest()
            manifest["cases"]["invented"] = dict(manifest["cases"]["fib"])
            path.write_text(json.dumps(manifest))
            with self.assertRaises(ValueError):
                ev.load_manifest(path)
            del manifest["cases"]["invented"]
            manifest["cases"]["fib"]["source_sha256"] = {}
            path.write_text(json.dumps(manifest))
            with self.assertRaises(ValueError):
                ev.load_manifest(path)

    def test_fixture_hash_mismatch_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            manifest = ev.load_manifest()
            hashes = manifest["cases"]["fib"]["source_sha256"]
            hashes[next(iter(hashes))] = "0" * 64
            path = Path(temp) / "cases.json"
            path.write_text(json.dumps(manifest))
            with self.assertRaisesRegex(ValueError, "fixture changed"):
                ev.load_manifest(path)

    def test_manifest_rejects_unsafe_or_malformed_parameter_overrides(self):
        for parameters in ({"HOME": "/tmp"}, {"TURBO_BENCH_SIZE": 1},
                           {"TURBO_BENCH_SIZE": "-1"}, {"TURBO_BENCH_SIZE": "0"}):
            with tempfile.TemporaryDirectory() as temp:
                manifest = ev.load_manifest()
                manifest["cases"]["buffer_scan"]["environment"] = parameters
                path = Path(temp) / "cases.json"
                path.write_text(json.dumps(manifest))
                with self.assertRaisesRegex(ValueError, "invalid benchmark parameters"):
                    ev.load_manifest(path)


class EvidenceTests(unittest.TestCase):
    def invoke(self, directory, *, corrupt_at=None, check=False, case="fib"):
        prepared = dict(commands={"turbo": ["fixture-turbo"], "rust": ["fixture-rust"]},
                        env={}, expected=b"ok\n", builds={}, input_sha256=None,
                        input_bytes=0, expected_stdout="ok\n", expected_sha256=ev.digest(b"ok\n"))
        calls = []

        def sample(command, **kwargs):
            calls.append(command)
            output = b"wrong\n" if len(calls) == corrupt_at else b"ok\n"
            return dict(status="ok", exit_code=0, elapsed_ns=300_000_000,
                        peak_rss_bytes=1024, stdout=output.decode(), stderr="",
                        stdout_sha256=ev.digest(output))

        args = ["--cases", case, "--samples", "2", "--batches", "1", "--warmups", "1",
                "--bootstrap", "100", "--compiler", sys.executable, "--output", str(directory)]
        if check:
            args.append("--check")
        # These children are mocked: do not contend with a real evaluator in
        # this checkout. ProcessTests separately exercises the real OS lock.
        with patch.object(ev, "prepare_case", return_value=prepared), \
             patch.object(ev, "measurement_lock", return_value=contextlib.nullcontext()), \
             patch.object(ev, "run_process", side_effect=sample), \
             patch.object(ev, "tool_output", return_value="turbolang test"), \
             contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            code = ev.main(args)
        report = json.loads((directory / "report.json").read_text())
        events = [json.loads(line) for line in (directory / "samples.jsonl").read_text().splitlines()]
        return code, report, events

    def test_json_api_comparability_remains_a_qualification_blocker(self):
        with tempfile.TemporaryDirectory() as temp:
            code, report, _ = self.invoke(Path(temp) / "run", check=True, case="json_transform")
            self.assertEqual(code, 3)
            self.assertEqual(report["qualification"]["status"], "incomplete")
            self.assertIsNone(report["tools"]["compiler_build_receipt"])
            self.assertIn("compiler source provenance not independently attested", report["qualification"]["blockers"])
            self.assertIn("json_transform: equivalent parse-once JSON and counter-entry API paths remain unimplemented",
                          report["qualification"]["blockers"])

    def test_working_tree_provenance_includes_untracked_files(self):
        with tempfile.NamedTemporaryFile(dir=Path(__file__).parent,
                                         prefix="evaluator-provenance-", suffix=".txt") as stream:
            entries = ev.working_tree_status()
            self.assertTrue(any(Path(stream.name).name in row for row in entries))

    def test_smoke_can_measure_but_cannot_qualify(self):
        with tempfile.TemporaryDirectory() as temp:
            code, report, events = self.invoke(Path(temp) / "run", check=True)
            self.assertEqual(code, 3)
            self.assertEqual(report["status"], "measured")
            self.assertEqual(report["qualification"]["status"], "incomplete")
            self.assertEqual(report["tools"]["timing_build"], dict(flavor="standard", instrumented=False))
            self.assertIsNone(report["allocation_metrics"]["live_bytes"])
            self.assertEqual(len(events), 6)  # both warmups + both halves of each pair
            self.assertEqual(len(report["cases"]["fib"]["pairs"]), 2)
            self.assertEqual({event["language"] for event in events}, {"turbo", "rust"})

    def test_failure_is_preserved_before_rejection(self):
        with tempfile.TemporaryDirectory() as temp:
            code, report, events = self.invoke(Path(temp) / "run", corrupt_at=3)
            self.assertEqual(code, 2)
            self.assertEqual(report["status"], "failed")
            self.assertEqual(report["qualification"]["status"], "not_evaluated")
            self.assertEqual(events[-1]["sample"]["stdout"], "wrong\n")
            self.assertEqual(len(events), 3)

    def test_evidence_is_not_overwritten(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "run"
            self.invoke(path)
            before = (path / "report.json").read_bytes()
            with self.assertRaises(SystemExit) as error:
                self.invoke(path)
            self.assertEqual(error.exception.code, 2)
            self.assertEqual(before, (path / "report.json").read_bytes())

    def test_unverified_or_instrumented_compiler_cannot_supply_timings(self):
        for version in ("unavailable: timeout", "turbolang 0.15.0+allocation-profile"):
            with tempfile.TemporaryDirectory() as temp, \
                 patch.object(ev, "tool_output", return_value=version):
                output = Path(temp) / "run"
                with contextlib.redirect_stdout(io.StringIO()):
                    code = ev.main(["--cases", "fib", "--compiler", sys.executable, "--output", str(output)])
                self.assertEqual(code, 2)
                report = json.loads((output / "report.json").read_text())
                self.assertEqual(report["qualification"]["status"], "not_evaluated")
                self.assertEqual((output / "samples.jsonl").read_text(), "")


class AttestationTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.git("init", "-q")
        self.source = self.root / "turbo/crates/turbo-cli/src/main.rs"
        self.source.parent.mkdir(parents=True)
        self.source.write_text("fn main() {}\n")
        self.git("add", ".")
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "fixture")
        self.binary = self.root / "artifact/turbolang"
        self.binary.parent.mkdir()
        self.binary.write_bytes(b"compiler")
        self.root_patch = patch.object(ev, "ROOT", self.root)
        self.root_patch.start()
        self.addCleanup(self.root_patch.stop)

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True)

    def build(self):
        artifact = dict(reason="compiler-artifact", target=dict(kind=["bin"], name="turbolang",
                        src_path=str(self.source)), executable=str(self.binary), fresh=False)
        with patch.object(ev, "run_process", return_value=dict(status="ok", stdout=json.dumps(artifact), stderr="")), \
             patch.object(ev, "compiler_toolchain", return_value=dict(rust="rustc test", cargo="cargo test", cc="cc test")):
            return ev.build_compiler_attestation(self.root / "target")

    def test_receipt_binds_source_artifact_command_and_toolchain(self):
        receipt = self.build()
        self.assertEqual(receipt["source"]["files"]["turbo/crates/turbo-cli/src/main.rs"], ev.file_digest(self.source))
        self.assertEqual(receipt["binary_sha256"], ev.file_digest(self.binary))
        self.assertIn("--locked", receipt["command"])
        self.assertEqual(receipt["artifact"]["target"]["name"], "turbolang")
        self.assertEqual(receipt["toolchain"]["rust"], "rustc test")
        ev.verify_compiler_attestation(receipt, self.binary)

    def test_postbuild_source_binary_and_revision_changes_fail_closed(self):
        for change in ("source", "binary", "revision", "receipt"):
            with self.subTest(change=change):
                receipt = self.build()
                if change == "source":
                    self.source.write_text("changed")
                elif change == "binary":
                    self.binary.write_bytes(b"changed")
                elif change == "revision":
                    receipt["source"]["revision"] = "0" * 40
                else:
                    receipt["source"]["files"] = {}
                with self.assertRaises(ev.EvaluationError):
                    ev.verify_compiler_attestation(receipt, self.binary)
                self.source.write_text("fn main() {}\n")
                self.binary.write_bytes(b"compiler")

    def test_dirty_and_untracked_compiler_inputs_rejected_but_evidence_allowed(self):
        receipt = self.build()
        output = self.root / "benchmarks/results/new-run/report.json"
        output.parent.mkdir(parents=True)
        output.write_text("{}")
        ev.verify_compiler_attestation(receipt, self.binary)
        untracked = self.source.with_name("injected.rs")
        untracked.write_text("// untracked compiler input")
        with self.assertRaisesRegex(ev.EvaluationError, "untracked"):
            ev.verify_compiler_attestation(receipt, self.binary)
        self.git("add", str(untracked.relative_to(self.root)))
        with self.assertRaisesRegex(ev.EvaluationError, "clean"):
            ev.build_compiler_attestation(self.root / "target")


    def test_missing_or_wrong_cargo_artifact_is_not_attestation(self):
        for output in ("", json.dumps(dict(reason="compiler-artifact", target=dict(kind=["bin"],
                        name="other", src_path=str(self.source)), executable=str(self.binary)))):
            with patch.object(ev, "run_process", return_value=dict(status="ok", stdout=output, stderr="")), \
                 patch.object(ev, "compiler_toolchain", return_value=dict(rust="test", cargo="test", cc="test")), \
                 self.assertRaises(ev.EvaluationError):
                ev.build_compiler_attestation(self.root / "target")

    def test_ignored_injected_source_and_cached_artifact_fail_closed(self):
        receipt = self.build()
        (self.root / ".git/info/exclude").write_text("injected.rs\n")
        self.source.with_name("injected.rs").write_text("// ignored is still source")
        with self.assertRaisesRegex(ev.EvaluationError, "untracked"):
            ev.verify_compiler_attestation(receipt, self.binary)
        self.source.with_name("injected.rs").unlink()
        target = self.root / "target"
        target.mkdir()
        (target / "stale-binary").write_bytes(b"not a fresh build")
        with self.assertRaisesRegex(ev.EvaluationError, "new/empty"):
            ev.build_compiler_attestation(target)

    def test_source_edit_during_build_rejected(self):
        def mutate(*args, **kwargs):
            self.source.write_text("changed during build")
            artifact = dict(reason="compiler-artifact", target=dict(kind=["bin"], name="turbolang",
                            src_path=str(self.source)), executable=str(self.binary), fresh=False)
            return dict(status="ok", stdout=json.dumps(artifact), stderr="")
        with patch.object(ev, "run_process", side_effect=mutate), \
             patch.object(ev, "compiler_toolchain", return_value=dict(rust="test", cargo="test", cc="test")), \
             self.assertRaisesRegex(ev.EvaluationError, "clean"):
            ev.build_compiler_attestation(self.root / "target")


@unittest.skipUnless(os.environ.get("TURBO_EVALUATOR_TEST_COMPILER") and shutil.which("rustc"),
                     "set TURBO_EVALUATOR_TEST_COMPILER for small native holdout checks")
class NativeBatchedFibTests(unittest.TestCase):
    def test_matched_native_and_jit_holdouts_and_invalid_bounds(self):
        compiler = str(Path(os.environ["TURBO_EVALUATOR_TEST_COMPILER"]).resolve())
        spec = ev.load_manifest()["cases"]["fib"]
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            turbo = work / "turbo-fib"
            rust = work / "rust-fib"
            source = ev.source_path(spec["turbo_source"])
            built = ev.run_process([compiler, "build", source, "-o", turbo], timeout_s=180)
            self.assertEqual(built["status"], "ok", built)
            built = ev.run_process([shutil.which("rustc"), "-C", "opt-level=3", "-C",
                                    "overflow-checks=off", ev.source_path(spec["rust_source"]), "-o", rust], timeout_s=180)
            self.assertEqual(built["status"], "ok", built)
            commands = ([str(turbo)], [str(rust)], [compiler, "run", str(source)])
            for size, rounds in ((2, 1), (3, 2), (7, 17), (8, 64)):
                env = dict(os.environ, TURBO_BENCH_SIZE=str(size), TURBO_BENCH_STEPS=str(rounds))
                for command in commands:
                    with self.subTest(size=size, rounds=rounds, command=command):
                        ev.check_output(ev.run_process(command, env=env), ev.fib_oracle(size, rounds))
            for size, rounds in ((1, 1), (41, 1), (4, 0), (4, 65)):
                env = dict(os.environ, TURBO_BENCH_SIZE=str(size), TURBO_BENCH_STEPS=str(rounds))
                for command in commands:
                    with self.subTest(size=size, rounds=rounds, command=command):
                        self.assertNotEqual(ev.run_process(command, env=env)["status"], "ok")


if __name__ == "__main__":
    unittest.main()
