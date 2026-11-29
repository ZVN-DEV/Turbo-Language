#!/usr/bin/env python3
"""Collect raw native execution samples for the Edition 2027 surface work.

The script deliberately does not compute or print broad performance claims. It
records enough metadata to let the lead compare a pinned baseline compiler
against a candidate compiler on the same host.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
FIXTURES = Path(__file__).resolve().parent / "fixtures"
RESULTS = Path(__file__).resolve().parent / "results"
TIMEOUT_SECONDS = 120
INTEGER_N = 25_000_000
INTEGER_MOD = 2**32
INTEGER_A = 1_664_525
INTEGER_C = 1_013_904_223
INTEGER_SEED = 2_166_136_261
FLOAT_N = 25_000_000


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def run_checked(args: list[str], cwd: Path | None = None) -> subprocess.CompletedProcess[bytes]:
    proc = subprocess.run(
        args,
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=TIMEOUT_SECONDS,
    )
    if proc.returncode != 0:
        sys.stderr.write(f"command failed: {' '.join(args)}\n")
        sys.stderr.write(proc.stdout.decode("utf-8", "replace"))
        sys.stderr.write(proc.stderr.decode("utf-8", "replace"))
        raise SystemExit(proc.returncode)
    return proc


def git_output(args: list[str]) -> bytes:
    return run_checked(["git", *args], cwd=ROOT).stdout


def git_untracked_source_sha256() -> str:
    paths = [
        Path(line)
        for line in git_output(["ls-files", "--others", "--exclude-standard"])
        .decode("utf-8", "replace")
        .splitlines()
    ]
    relevant_paths = [
        path
        for path in paths
        if path == Path("turbo/crates/turbo-cli/tests/edition_2027_contract.rs")
        or path.parts[:2] == ("benchmarks", "edition_surface")
        or path.parts[:3] == ("turbo", "tests", "edition2027")
    ]
    h = hashlib.sha256()
    for path in sorted(relevant_paths):
        h.update(str(path).encode())
        h.update(b"\0")
        h.update((ROOT / path).read_bytes())
        h.update(b"\0")
    return h.hexdigest()


def reject_instrumented_compiler(compiler: Path) -> None:
    version = run_checked([str(compiler), "--version"], cwd=ROOT)
    text = (version.stdout + version.stderr).decode("utf-8", "replace")
    if "allocation-profile" in text or "instrument" in text.lower():
        raise SystemExit(f"refusing instrumented compiler for timing: {compiler}\n{text}")


def build(compiler: Path, source: Path, output: Path, edition: str | None) -> None:
    args = [str(compiler), "build"]
    if edition is not None:
        args = [str(compiler), "--edition", edition, "build"]
    args += [str(source), "-o", str(output)]
    run_checked(args, cwd=ROOT)


def timed_run(binary: Path) -> dict[str, object]:
    start = time.perf_counter_ns()
    proc = run_checked([str(binary)], cwd=ROOT)
    elapsed = time.perf_counter_ns() - start
    stdout_hash = hashlib.sha256(proc.stdout).hexdigest()
    return {
        "elapsed_ns": elapsed,
        "stdout": proc.stdout.decode("utf-8", "replace"),
        "stdout_sha256": stdout_hash,
    }


def compose_affine(left: tuple[int, int], right: tuple[int, int], modulus: int) -> tuple[int, int]:
    """Return left(right(x)) for affine transforms ax+b mod modulus."""
    a1, b1 = left
    a2, b2 = right
    return (a1 * a2 % modulus, (a1 * b2 + b1) % modulus)


def pow_affine(transform: tuple[int, int], count: int, modulus: int) -> tuple[int, int]:
    result = (1, 0)
    base = transform
    n = count
    while n:
        if n & 1:
            result = compose_affine(base, result, modulus)
        base = compose_affine(base, base, modulus)
        n >>= 1
    return result


def integer_oracle() -> str:
    period = 97
    a, b = 1, 0
    for i in range(period):
        step = (INTEGER_A, (INTEGER_C + i) % INTEGER_MOD)
        a, b = compose_affine(step, (a, b), INTEGER_MOD)
    blocks, rem = divmod(INTEGER_N, period)
    pa, pb = pow_affine((a, b), blocks, INTEGER_MOD)
    value = (pa * INTEGER_SEED + pb) % INTEGER_MOD
    for i in range(rem):
        value = (INTEGER_A * value + INTEGER_C + i) % INTEGER_MOD
    return f"{value}\n"


def float_oracle() -> str:
    acc = 1.0
    i = 0.0
    for _ in range(FLOAT_N):
        next_value = acc * 1.000000119 + i * 0.000000013
        if next_value > 1_000_000.0:
            acc = next_value / 2.0
        else:
            acc = next_value + 0.25
        i += 1.0
    return f"{int(acc)}\n"


def validate_oracle(label: str, binary: Path, expected_stdout: str) -> str:
    record = timed_run(binary)
    if record["stdout"] != expected_stdout:
        raise SystemExit(
            f"{label} output mismatch before timing\n"
            f"expected: {expected_stdout!r}\n"
            f"actual:   {record['stdout']!r}"
        )
    return str(record["stdout_sha256"])


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--baseline-ref", help="Git revision used to build the pinned baseline compiler")
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--samples", type=int, default=9)
    parser.add_argument("--include-managed-records", action="store_true",
                        help="Also compare the managed invoice workload; baseline must support edition 2027")
    parser.add_argument("--out-dir", type=Path, default=RESULTS)
    args = parser.parse_args()

    if args.samples < 3:
        raise SystemExit("--samples must be at least 3")
    for compiler in [args.baseline, args.candidate]:
        if not compiler.is_file():
            raise SystemExit(f"compiler not found: {compiler}")
        reject_instrumented_compiler(compiler)

    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    out_dir = args.out_dir / stamp
    out_dir.mkdir(parents=True, exist_ok=False)

    with tempfile.TemporaryDirectory(prefix="turbo-edition-surface-") as tmp:
        tmpdir = Path(tmp)
        programs = {
            "integer_legacy_baseline": {
                "compiler": args.baseline,
                "source": FIXTURES / "integer_legacy.tb",
                "edition": None,
                "binary": tmpdir / "integer_legacy_baseline.exe",
            },
            "integer_2027_candidate": {
                "compiler": args.candidate,
                "source": FIXTURES / "integer_2027.tb",
                "edition": "2027",
                "binary": tmpdir / "integer_2027_candidate.exe",
            },
            "number_2027_candidate": {
                "compiler": args.candidate,
                "source": FIXTURES / "number_2027.tb",
                "edition": "2027",
                "binary": tmpdir / "number_2027_candidate.exe",
            },
            "float_legacy_baseline": {
                "compiler": args.baseline,
                "source": FIXTURES / "float_legacy.tb",
                "edition": None,
                "binary": tmpdir / "float_legacy_baseline.exe",
            },
        }

        if args.include_managed_records:
            for suffix, compiler in [("baseline", args.baseline), ("candidate", args.candidate)]:
                label = f"managed_records_2027_{suffix}"
                programs[label] = {
                    "compiler": compiler,
                    "source": FIXTURES / "managed_records_2027.tb",
                    "edition": "2027",
                    "binary": tmpdir / f"{label}.exe",
                }

        for item in programs.values():
            build(item["compiler"], item["source"], item["binary"], item["edition"])

        expected_by_label = {
            "integer_legacy_baseline": integer_oracle(),
            "integer_2027_candidate": integer_oracle(),
            "float_legacy_baseline": float_oracle(),
            "number_2027_candidate": float_oracle(),
        }
        if args.include_managed_records:
            # Independent fixed-input oracle: two paid invoices >=10 sum32.5,
            # first doubled25 and count2; 200000 identical rounds are exact dyadic sums.
            expected = f"{(12.5 + 20 + 2 * 12.5 + 2) * 200000:.1f}\n"
            for suffix in ["baseline", "candidate"]:
                expected_by_label[f"managed_records_2027_{suffix}"] = expected
        stdout_hash_by_label = {
            label: validate_oracle(label, item["binary"], expected_by_label[label])
            for label, item in programs.items()
        }

        order = list(programs)
        samples: list[dict[str, object]] = []
        for iteration in range(args.samples):
            if iteration % 2 == 1:
                order = list(reversed(order))
            for label in order:
                record = timed_run(programs[label]["binary"])
                if record["stdout_sha256"] != stdout_hash_by_label[label]:
                    raise SystemExit(f"{label} output hash changed during timed samples")
                record["label"] = label
                record["iteration"] = iteration
                samples.append(record)

    metadata = {
        "created_at": stamp,
        "repo": str(ROOT),
        "git_head": git_output(["rev-parse", "HEAD"]).decode("utf-8", "replace").strip(),
        "git_head_short": git_output(["rev-parse", "--short", "HEAD"]).decode("utf-8", "replace").strip(),
        "git_diff_sha256": sha256_bytes(git_output(["diff", "--binary", "HEAD"])),
        "git_untracked_acceptance_source_sha256": git_untracked_source_sha256(),
        "platform": platform.platform(),
        "machine": platform.machine(),
        "processor": platform.processor(),
        "python": sys.version,
        "cpu_count": os.cpu_count(),
        "baseline": str(args.baseline),
        "baseline_sha256": sha256_file(args.baseline),
        "baseline_source_revision": (
            git_output(["rev-parse", "--verify", f"{args.baseline_ref}^{{commit}}"])
            .decode("utf-8", "replace")
            .strip()
            if args.baseline_ref else None
        ),
        "candidate": str(args.candidate),
        "candidate_sha256": sha256_file(args.candidate),
        "fixtures": {
            path.name: sha256_file(path)
            for path in sorted(FIXTURES.glob("*.tb"))
        },
        "samples_requested": args.samples,
        "managed_records_included": args.include_managed_records,
        "note": "Raw alternating native execution samples only; no compile-time/startup qualification or marketing claim.",
    }
    (out_dir / "metadata.json").write_text(json.dumps(metadata, indent=2, sort_keys=True) + "\n")
    with (out_dir / "samples.jsonl").open("w") as f:
        for sample in samples:
            f.write(json.dumps(sample, sort_keys=True) + "\n")

    summary = {
        "out_dir": str(out_dir),
        "sample_count": len(samples),
        "labels": sorted(programs),
    }
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
