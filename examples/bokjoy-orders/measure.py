#!/usr/bin/env python3
"""Diagnostic end-to-end comparison: fresh processes, file input, full JSON output.

No kernel-only, Rust, compiler-source-binding, or production-performance claim.
Correctness is checked outside timing and after every timed invocation.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time


HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def tool(command):
    try:
        result = subprocess.run(command, cwd=ROOT, text=True, capture_output=True, timeout=30, check=True)
        return result.stdout.strip() or result.stderr.strip()
    except (OSError, subprocess.SubprocessError):
        return None


def execute(command, output):
    with open(output, "wb") as stdout:
        result = subprocess.run(command, cwd=ROOT, stdout=stdout, stderr=subprocess.PIPE, timeout=300)
    if result.returncode:
        raise RuntimeError(f"command failed ({result.returncode}): {command!r}\n{result.stderr.decode('utf-8', errors='replace')[:8000]}")


def canonical_digest(path, expected=None):
    """Compare complete ordered rows, not aggregate totals; retain a canonical digest."""
    digest = hashlib.sha256()
    totals = {"rows": 0, "orders": 0, "rejects": 0, "units": 0, "cents": 0}
    other = open(expected, encoding="utf-8") if expected else None
    try:
        with open(path, encoding="utf-8") as stream:
            for line in stream:
                row = json.loads(line)
                if other:
                    wanted = other.readline()
                    if not wanted or row != json.loads(wanted):
                        raise RuntimeError(f"per-row parity failed at row {totals['rows'] + 1}: {path}")
                canonical = json.dumps(row, sort_keys=True, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
                digest.update((canonical + "\n").encode("utf-8"))
                totals["rows"] += 1
                if "ok" in row:
                    totals["orders"] += 1
                    totals["units"] += row["ok"]["qty"]
                    totals["cents"] += row["ok"]["total_usd_cents"]
                elif "rejected" in row:
                    totals["rejects"] += 1
                else:
                    raise RuntimeError("output row is neither an order nor a business rejection")
        if other and other.readline():
            raise RuntimeError(f"missing output rows: {path}")
    finally:
        if other:
            other.close()
    return {"canonical_sha256": digest.hexdigest(), "stdout_sha256": sha256(path), **totals}


def timed(command, output):
    """Wall clock includes fresh-process startup, file I/O, conversion and output."""
    system = platform.system()
    timer = Path(shutil.which("time") or "/usr/bin/time")
    measured = timer.is_file() and system in ("Darwin", "Linux")
    invoked = [str(timer), "-l" if system == "Darwin" else "-v", *command] if measured else command
    started = time.perf_counter_ns()
    # Waiting for EOF on stderr avoids the exponential sleep in POSIX
    # Popen.wait(timeout), which would round short startup samples upward.
    with open(output, "wb") as stdout:
        result = subprocess.run(invoked, cwd=ROOT, stdout=stdout, stderr=subprocess.PIPE, timeout=300)
    elapsed = (time.perf_counter_ns() - started) / 1e9
    metrics = result.stderr.decode("utf-8", errors="replace")
    if result.returncode:
        raise RuntimeError(f"timed command failed ({result.returncode}): {command!r}\n{metrics[:8000]}")
    peak = None
    if measured and system == "Darwin":
        match = re.search(r"^\s*(\d+)\s+maximum resident set size\s*$", metrics, re.MULTILINE)
        if match:
            peak = int(match.group(1))  # macOS time -l reports bytes.
    elif measured and system == "Linux":
        match = re.search(r"Maximum resident set size \(kbytes\):\s*(\d+)", metrics)
        if match:
            peak = int(match.group(1)) * 1024  # GNU time reports KiB.
    return {"wall_seconds": elapsed, "peak_rss_bytes": peak,
            "rss_method": "time -l (bytes)" if measured and system == "Darwin" else "time -v (KiB normalized to bytes)" if measured else None,
            "wall_scope": "fresh process + platform time wrapper when available + file read + conversion + JSON serialization + file write"}


def summarize(samples):
    walls = [sample["wall_seconds"] for sample in samples]
    peaks = [sample["peak_rss_bytes"] for sample in samples if sample["peak_rss_bytes"] is not None]
    return {"runs": len(samples), "wall_seconds_median": statistics.median(walls),
            "wall_seconds_min": min(walls), "wall_seconds_max": max(walls),
            "peak_rss_bytes_median": statistics.median(peaks) if len(peaks) == len(samples) else None}


def source_manifest():
    files = sorted([*HERE.glob("*.tb"), HERE / "verify.mjs", Path(__file__).resolve(),
                    *HERE.glob("reference/*.mjs"), HERE / "reference/provenance.json"])
    hashes = {str(path.relative_to(ROOT)): sha256(path) for path in files}
    compiler_sources = subprocess.run(["git", "ls-files", "-z", "turbo"], cwd=ROOT, capture_output=True, check=True).stdout
    compiler_hashes = {}
    for name in compiler_sources.decode().split("\0"):
        if (name.startswith("turbo/crates/") or name in ("turbo/Cargo.toml", "turbo/Cargo.lock")) and (ROOT / name).is_file():
            compiler_hashes[name] = sha256(ROOT / name)
    manifest = json.dumps(compiler_hashes, sort_keys=True, separators=(",", ":")).encode()
    return {"workload_files": hashes, "compiler_source_manifest_sha256": hashlib.sha256(manifest).hexdigest(),
            "compiler_source_file_count": len(compiler_hashes), "compiler_source_files": compiler_hashes}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=ROOT / "turbo/target/release/turbolang",
                        help="compiler binary (default: this checkout's turbo/target/release/turbolang)")
    parser.add_argument("--rows", type=int, default=10000)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--warmups", type=int, default=1)
    parser.add_argument("--output", type=Path, required=True, help="write diagnostic measurement JSON (must not exist)")
    args = parser.parse_args()
    if not 1 <= args.rows <= 200000 or not 1 <= args.runs <= 30 or not 0 <= args.warmups <= 10 or abs(args.seed) > 9007199254740991:
        parser.error("rows must be 1..200000, runs 1..30, warmups 0..10, seed a JS-safe integer")
    compiler = args.compiler.resolve(strict=True)
    if not os.access(compiler, os.X_OK):
        parser.error("compiler must be executable")
    output = args.output.resolve()
    if output.exists():
        parser.error("output already exists; choose a new path")
    node = shutil.which("node")
    if not node:
        parser.error("Node is required for the independent reference")
    before = source_manifest()
    compiler_hash = sha256(compiler)
    load_before = list(os.getloadavg()) if hasattr(os, "getloadavg") else None
    revision = tool(["git", "rev-parse", "HEAD"])
    git_status = tool(["git", "status", "--porcelain=v1"])
    if revision is None or git_status is None:
        raise RuntimeError("cannot record repository revision/status")
    with tempfile.TemporaryDirectory(prefix="bokjoy-orders-measure-") as temp:
        temporary = Path(temp)
        native = temporary / "orders"
        input_path = temporary / "input.jsonl"
        expected = temporary / "expected.jsonl"
        actual = temporary / "actual.jsonl"
        empty = temporary / "empty.jsonl"
        empty.write_bytes(b"")
        build = [str(compiler), "--edition", "2027", "build", str(HERE / "main.tb"), "-o", str(native)]
        execute(build, temporary / "build.stdout")
        execute([node, str(HERE / "reference/generate.mjs"), str(args.rows), str(args.seed)], input_path)
        if input_path.stat().st_size > 67108864:
            raise RuntimeError("generated import exceeds the supported 64 MiB batch limit")
        commands = {"native": [str(native), str(input_path)],
                    "node": [node, str(HERE / "reference/oracle.mjs"), str(input_path)]}
        execute(commands["node"], expected)
        golden = canonical_digest(expected)
        if golden["rows"] != args.rows:
            raise RuntimeError("reference output row count differs from generated input")
        execute(commands["native"], actual)
        native_preflight = canonical_digest(actual, expected)
        if args.rows == 100000 and args.seed == 42:
            assert {key: golden[key] for key in ("orders", "rejects", "units", "cents")} == {"orders": 94938, "rejects": 5062, "units": 332611, "cents": 730814283}
        warmups = []
        for iteration in range(args.warmups):
            for name in ("native", "node") if iteration % 2 == 0 else ("node", "native"):
                execute(commands[name], actual)
                canonical_digest(actual, expected)
                warmups.append({"iteration": iteration + 1, "runtime": name, "correct": True})
        samples = {"native": [], "node": []}
        pairs = []
        for iteration in range(args.runs):
            order = ("native", "node") if iteration % 2 == 0 else ("node", "native")
            pairs.append({"pair": iteration + 1, "order": list(order)})
            for name in order:
                sample = timed(commands[name], actual)
                canonical_digest(actual, expected)  # Outside the measured interval.
                sample.update({"pair": iteration + 1, "correct": True})
                samples[name].append(sample)
        startup = {"native": [], "node": []}
        startup_commands = {"native": [str(native), str(empty)],
                            "node": [node, str(HERE / "reference/oracle.mjs"), str(empty)]}
        for iteration in range(args.runs):
            for name in ("node", "native") if iteration % 2 == 0 else ("native", "node"):
                sample = timed(startup_commands[name], actual)
                if actual.stat().st_size:
                    raise RuntimeError("empty startup input unexpectedly produced output")
                startup[name].append(sample)
        if source_manifest() != before or sha256(compiler) != compiler_hash:
            raise RuntimeError("sources or selected compiler changed during measurement; discard this run")
        report = {
            "schema_version": 1, "classification": "diagnostic", "qualified": False,
            "recorded_at_utc": datetime.now(timezone.utc).isoformat(),
            "scope": "standalone file-to-NDJSON conversion only; fresh-process end-to-end, not Bok Joy/database ETL",
            "limits": ["No compiler-source/artifact binding is inferred from git HEAD or filename.",
                       "Node Unicode behavior depends on the recorded runtime version.",
                       "Peak RSS is per-process maximum resident set, not live managed memory or allocation count.",
                       "No Rust comparison, kernel CPU attribution, production cost, database, or deployment result.",
                       "Single host diagnostic; warm file/cache state; startup is reported separately, not subtracted."],
            "rows": args.rows, "seed": args.seed, "runs": args.runs, "warmups": warmups, "pairs": pairs,
            "platform": {"system": platform.system(), "release": platform.release(), "machine": platform.machine(), "python": platform.python_version(),
                         "logical_cpus": os.cpu_count(), "load_average_before": load_before,
                         "load_average_after": list(os.getloadavg()) if hasattr(os, "getloadavg") else None},
            "versions": {"node": tool([node, "--version"]), "compiler": tool([str(compiler), "--version"]),
                         "rustc": tool(["rustc", "--version"]), "cargo": tool(["cargo", "--version"])},
            "repository": {"revision": revision, "status": git_status},
            "compiler": {"path": str(compiler), "sha256": compiler_hash, "source_binding": "unverified selected binary"},
            "build_command": build, "native_artifact_sha256": sha256(native), "sources": before,
            "input": {"bytes": input_path.stat().st_size, "sha256": sha256(input_path)},
            "preflight": {"per_row_equal": True, **golden,
                          "native_stdout_sha256": native_preflight["stdout_sha256"],
                          "native_canonical_sha256": native_preflight["canonical_sha256"]},
            "samples": samples, "summary": {name: summarize(rows) for name, rows in samples.items()},
            "empty_input_startup": {"samples": startup, "summary": {name: summarize(rows) for name, rows in startup.items()}},
        }
        with open(output, "x", encoding="utf-8") as destination:
            json.dump(report, destination, indent=2, ensure_ascii=False, allow_nan=False)
            destination.write("\n")
    print(f"Diagnostic measurement saved to {output}; per-row parity passed; not a qualified performance claim.")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, RuntimeError, AssertionError, subprocess.SubprocessError) as error:
        print(f"measure: {error}", file=sys.stderr)
        sys.exit(1)
