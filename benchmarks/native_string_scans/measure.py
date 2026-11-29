#!/usr/bin/env python3
"""Compare two release compilers on the same Edition 2027 catalog audit."""

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import shlex
import statistics
import subprocess
import sys
import tempfile
import time


HERE = Path(__file__).resolve().parent
APP = HERE / "label_audit.tb"
CORPUS = (
    "Matte black insulated travel mug with spare lid",
    "Heavy-duty packing tape",
    "Portable desktop label printer and replacement paper roll",
    "Cotton cable organizer, set of 8",
    "Glass cutting board",
    "Stainless steel kitchen shears with soft-grip handles",
    "Paper clips in assorted colors",
    "Recycled notebook",
    "Étagère murale en chêne avec supports dissimulés",
    "収納ケース 仕切り板４枚付き",
    "Kawiarka ze stali nierdzewnej",
    "Gift box with recycled paper and ribbon 🎁",
    "🔋 Cordless drill with dual-speed motor and battery",
    "Cafe\u0301",
    "조립식 원목 책꽂이",
)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def run(command, cwd=None):
    result = subprocess.run(command, cwd=cwd, capture_output=True, timeout=120)
    if result.returncode:
        raise RuntimeError(f"{shlex.join(map(str, command))} exited {result.returncode}\n"
                           f"{result.stderr.decode(errors='replace')}")
    return result.stdout


def application(checkout, binary, source):
    compiler = checkout / "turbo/target/release/turbolang"
    build = [str(compiler), "--edition", "2027", "build", str(source), "-o", str(binary)]
    version = run([compiler, "--version"]).decode().strip()
    if "allocation-profile" in version:
        raise RuntimeError(f"expected a standard release compiler at {compiler}")
    run(build, cwd=checkout)
    return {
        "compiler_version": version,
        "application": source.name,
        "application_sha256": sha256(source.read_bytes()),
        "compiler_sha256": sha256(compiler.read_bytes()),
        "native_sha256": sha256(binary.read_bytes()),
        "checkout_head": run(["git", "rev-parse", "HEAD"], cwd=checkout).decode().strip(),
        "compiler_diff_sha256": sha256(run(
            ["git", "diff", "--binary", "HEAD", "--", "turbo/crates", "turbo/Cargo.toml", "turbo/Cargo.lock"],
            cwd=checkout,
        )),
        "build": build,
    }


def generate(path, rows):
    with path.open("w", encoding="utf-8", newline="\n") as labels:
        for index in range(rows):
            label = "" if index % 127 == 0 else CORPUS[index % len(CORPUS)]
            if label and index % 4 == 0:
                label += f" / lot {index:06d}"
            labels.write(label + "\n")


def oracle(path, preview=False):
    report = []
    counts = {"ascii_rows": 0, "non_ascii_rows": 0, "scalars": 0,
              "empty": 0, "ok": 0, "too_long": 0}
    with path.open(encoding="utf-8") as labels:
        for line in labels:
            label = line.removesuffix("\n")
            size = len(label)
            status = "empty" if not label else "ok" if size <= 48 else "too_long"
            if preview:
                # Only a partial final UTF-8 scalar can fail to decode.
                report.append(label.encode("utf-8")[:16].decode("utf-8", errors="ignore") + "\n")
            else:
                report.append(f"{status}\t{size}\t{label[:1]}\t{label[-1:]}\n")
            counts["ascii_rows" if label.isascii() else "non_ascii_rows"] += 1
            counts["scalars"] += size
            counts[status] += 1
    return "".join(report).encode("utf-8"), counts


def check_stdout(stdout, expected, label):
    if stdout != expected:
        actual_lines = stdout.split(b"\n")
        expected_lines = expected.split(b"\n")
        for index, (actual, wanted) in enumerate(zip(actual_lines, expected_lines), start=1):
            if actual != wanted:
                raise RuntimeError(f"{label} mismatch on row {index}: expected {wanted!r}, got {actual!r}")
        raise RuntimeError(f"{label} returned {len(actual_lines) - 1} rows, expected {len(expected_lines) - 1}")


def cpu_model():
    cpuinfo = Path("/proc/cpuinfo")
    if cpuinfo.is_file():
        for line in cpuinfo.read_text().splitlines():
            field, _, value = line.partition(":")
            if field.strip() == "model name":
                return value.strip()
    return platform.processor()


def measure(args):
    with tempfile.TemporaryDirectory(prefix="turbo-label-audit-") as directory:
        temporary = Path(directory)
        input_path = temporary / "catalog.txt"
        generate(input_path, args.rows)
        expected, counts = oracle(input_path, preview=args.case == "preview")
        compilers = {}
        for label in ("baseline", "candidate"):
            binary = temporary / label
            source = APP
            if args.case == "preview":
                source = HERE / "label_preview.tb"
            elif args.case == "iteration" and label == "candidate":
                source = HERE / "label_audit_iter.tb"
            compilers[label] = application(getattr(args, label).resolve(), binary, source)
            command = [str(binary), str(input_path)]
            if args.case == "preview":
                command.append("direct" if label == "candidate" else "split")
            check_stdout(run(command), expected, label)
            compilers[label]["run"] = command

        started_at = datetime.now(timezone.utc).isoformat()
        load_start = os.getloadavg()
        samples = []
        for pair in range(args.pairs):
            labels = ("baseline", "candidate") if pair % 2 == 0 else ("candidate", "baseline")
            for label in labels:
                start = time.perf_counter_ns()
                stdout = run(compilers[label]["run"])
                elapsed = time.perf_counter_ns() - start
                check_stdout(stdout, expected, label)
                samples.append({"pair": pair + 1, "compiler": label, "elapsed_ns": elapsed,
                                "stdout_sha256": sha256(stdout)})

        medians = {
            label: statistics.median(s["elapsed_ns"] for s in samples if s["compiler"] == label)
            for label in compilers
        }
        return {
            "started_at_utc": started_at,
            "command": [sys.executable, *sys.argv],
            "case": args.case,
            "scope": "AOT process startup, catalog input, label processing and captured output",
            "warmups": 1,
            "pairs": args.pairs,
            "host": platform.platform(),
            "cpu_model": cpu_model(),
            "load_average_before": load_start,
            "load_average_after": os.getloadavg(),
            "python_version": platform.python_version(),
            "cc_version": run(["cc", "--version"]).decode().splitlines()[0],
            "cpu_affinity": sorted(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else None,
            "harness_sha256": sha256(Path(__file__).read_bytes()),
            "input": {"rows": args.rows, "bytes": input_path.stat().st_size,
                      "sha256": sha256(input_path.read_bytes()), **counts},
            "oracle_stdout_sha256": sha256(expected),
            "compilers": compilers,
            "samples": samples,
            "median_elapsed_ns": medians,
            "candidate_over_baseline": medians["candidate"] / medians["baseline"],
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True, help="checkout with release compiler")
    parser.add_argument("--candidate", type=Path, required=True, help="checkout with release compiler")
    parser.add_argument("--case", choices=("compiler", "iteration", "preview"), default="compiler",
                        help="compare compiler revisions, full scalar audits, or 16-byte previews")
    parser.add_argument("--output", type=Path, required=True, help="new JSON evidence path")
    parser.add_argument("--rows", type=int, default=200000)
    parser.add_argument("--pairs", type=int, default=7)
    args = parser.parse_args()
    if args.rows < 1 or args.pairs < 1:
        parser.error("--rows and --pairs must be positive")
    if args.output.exists():
        parser.error("--output already exists")
    evidence = measure(args)
    with args.output.open("x", encoding="utf-8") as stream:
        json.dump(evidence, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    main()
