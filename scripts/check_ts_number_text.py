#!/usr/bin/env python3
"""Audit Turbo's TypeScript number text formatter against Node.js.

The audit compiles a throwaway C harness that includes the current
`turbo_rt.c` runtime and calls the public `rt_ts_number_text(double)` helper.
It then compares that real runtime output against Node's `String(number)` for a
deterministic corpus of raw f64 bit patterns.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import platform
import shutil
import struct
import subprocess
import sys
import tempfile
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
TOOL_SOURCE = Path(__file__).resolve()
RUNTIME_SOURCE = ROOT / "turbo/crates/turbo-codegen-cranelift/runtime/turbo_rt.c"
DEFAULT_COUNT = 10_000
FULL_COUNT = 912_384
TIMEOUT_SECONDS = 120


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def run_checked(
    args: list[str],
    *,
    cwd: Path | None = None,
    input_bytes: bytes | None = None,
    timeout: int = TIMEOUT_SECONDS,
) -> subprocess.CompletedProcess[bytes]:
    proc = subprocess.run(
        args,
        cwd=cwd,
        input=input_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=timeout,
    )
    if proc.returncode != 0:
        sys.stderr.write(f"command failed: {' '.join(args)}\n")
        sys.stderr.write(proc.stdout.decode("utf-8", "replace"))
        sys.stderr.write(proc.stderr.decode("utf-8", "replace"))
        raise SystemExit(proc.returncode)
    return proc


def git_output(args: list[str]) -> str | None:
    git = shutil.which("git")
    if not git:
        return None
    proc = subprocess.run(
        [git, *args],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        timeout=10,
        check=False,
    )
    if proc.returncode != 0:
        return None
    return proc.stdout.decode("utf-8", "replace")


def f64_to_bits(value: float) -> int:
    return struct.unpack("<Q", struct.pack("<d", value))[0]


def bits_to_hex(bits: int) -> str:
    return f"{bits & 0xffffffffffffffff:016x}"


def add_float(values: list[int], value: float) -> None:
    values.append(f64_to_bits(value))


def nextafter_values(seed: float) -> list[int]:
    if math.isnan(seed):
        return [f64_to_bits(seed)]
    return [
        f64_to_bits(seed),
        f64_to_bits(math.nextafter(seed, -math.inf)),
        f64_to_bits(math.nextafter(seed, math.inf)),
    ]


def xorshift64star(seed: int) -> int:
    seed &= 0xffffffffffffffff
    seed ^= (seed >> 12) & 0xffffffffffffffff
    seed ^= (seed << 25) & 0xffffffffffffffff
    seed ^= (seed >> 27) & 0xffffffffffffffff
    return (seed * 0x2545F4914F6CDD1D) & 0xffffffffffffffff


def corpus_bits(count: int) -> list[int]:
    """Return a deterministic high-risk corpus of raw f64 bit patterns."""
    values: list[int] = []

    values.extend(
        [
            0x0000000000000000,
            0x8000000000000000,
            0x7ff0000000000000,
            0xfff0000000000000,
            0x7ff8000000000000,
            0xfff8000000000000,
            0x7ff0000000000001,
            0x7fffffffffffffff,
            0x0000000000000001,
            0x8000000000000001,
            0x000fffffffffffff,
            0x800fffffffffffff,
            0x0010000000000000,
            0x8010000000000000,
            0x7fefffffffffffff,
            0xffefffffffffffff,
        ]
    )

    high_risk_floats = [
        1.0,
        -1.0,
        0.1,
        -0.1,
        0.2,
        0.3,
        1.234567890123456,
        -1.234567890123456,
        9007199254740991.0,
        9007199254740992.0,
        9007199254740994.0,
        1e-6,
        -1e-6,
        1e-7,
        -1e-7,
        1e20,
        -1e20,
        1e21,
        -1e21,
        1e22,
        -1e22,
        5e-324,
        -5e-324,
        sys.float_info.min,
        -sys.float_info.min,
        sys.float_info.max,
        -sys.float_info.max,
    ]
    for value in high_risk_floats:
        values.extend(nextafter_values(value))

    for exponent in range(-1074, 1024, 17):
        if exponent < -1073:
            values.append(1)
            values.append(0x8000000000000001)
            continue
        value = math.ldexp(1.0, exponent)
        values.extend(nextafter_values(value))
        values.extend(nextafter_values(-value))

    for exponent in range(-325, 310):
        try:
            value = 10.0**exponent if exponent >= -323 else 0.0
        except OverflowError:
            continue
        if value != 0.0 and math.isfinite(value):
            values.extend(nextafter_values(value))
            values.extend(nextafter_values(-value))

    seed = 0x9E3779B97F4A7C15
    while len(values) < count * 2:
        seed = xorshift64star(seed)
        values.append(seed)
        values.append(seed ^ 0x8000000000000000)

    seen: set[int] = set()
    unique: list[int] = []
    for bits in values:
        bits &= 0xffffffffffffffff
        if bits not in seen:
            seen.add(bits)
            unique.append(bits)
        if len(unique) == count:
            return unique

    raise AssertionError("corpus generator did not produce enough unique values")


def classify_bits(bits: int) -> str:
    exponent = (bits >> 52) & 0x7ff
    fraction = bits & 0x000fffffffffffff
    if exponent == 0x7ff:
        return "infinite" if fraction == 0 else "nan"
    if exponent == 0:
        return "zero" if fraction == 0 else "subnormal"
    value = struct.unpack("<d", struct.pack("<Q", bits))[0]
    abs_value = abs(value)
    if abs_value != 0.0 and (abs_value < 1e-6 or abs_value >= 1e21):
        return "exponential_threshold"
    if value.is_integer() and abs_value <= 9007199254740994.0:
        return "safe_integer_edge"
    return "finite"


def compile_harness(cc: str, temp_dir: Path) -> tuple[Path, list[str], str]:
    source = temp_dir / "ts_number_text_harness.c"
    source.write_text(
        f"""
#include <inttypes.h>
#include <locale.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "{RUNTIME_SOURCE}"

int main(int argc, char **argv) {{
    if (argc > 1 && argv[1][0] != '\\0') {{
        if (!setlocale(LC_ALL, argv[1])) {{
            fprintf(stderr, "setlocale failed: %s\\n", argv[1]);
            return 77;
        }}
    }}

    char line[64];
    while (fgets(line, sizeof(line), stdin)) {{
        uint64_t bits = 0;
        if (sscanf(line, "%" SCNx64, &bits) != 1) {{
            fprintf(stderr, "invalid hex bits: %s\\n", line);
            return 2;
        }}
        double value = 0.0;
        memcpy(&value, &bits, sizeof(value));
        const char *text = rt_ts_number_text(value);
        printf("%s\\n", text);
    }}
    return 0;
}}
""".lstrip()
    )
    binary = temp_dir / "ts_number_text_harness"
    command = [cc, "-std=c11", "-O2", "-DRT_TEST_BUILD", str(source), "-o", str(binary), "-lm", "-pthread"]
    run_checked(command, cwd=ROOT)
    return binary, command, sha256_file(source)


def node_command() -> list[str]:
    node = shutil.which("node")
    if not node:
        raise SystemExit("node not found on PATH")
    return [
        node,
        "-e",
        """
const fs = require('fs');
const input = fs.readFileSync(0, 'utf8').trimEnd();
if (input.length === 0) process.exit(0);
for (const line of input.split(/\\n/)) {
  const buf = Buffer.allocUnsafe(8);
  buf.writeBigUInt64LE(BigInt('0x' + line.trim()));
  const n = buf.readDoubleLE(0);
  process.stdout.write(String(n) + '\\n');
}
""".strip(),
    ]


def run_formatter(binary: Path, input_bytes: bytes, locale_name: str | None = None) -> bytes:
    args = [str(binary)]
    if locale_name:
        args.append(locale_name)
    return run_checked(args, input_bytes=input_bytes).stdout


def available_locale_probe() -> str | None:
    locale_bin = shutil.which("locale")
    if not locale_bin:
        return None
    proc = subprocess.run(
        [locale_bin, "-a"],
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        timeout=10,
        check=False,
    )
    if proc.returncode != 0:
        return None
    candidates = [
        "fr_FR.UTF-8",
        "fr_FR.utf8",
        "de_DE.UTF-8",
        "de_DE.utf8",
        "es_ES.UTF-8",
        "it_IT.UTF-8",
    ]
    available = set(proc.stdout.decode("utf-8", "replace").splitlines())
    for candidate in candidates:
        if candidate in available:
            return candidate
    return None


def compare_outputs(bits: list[int], runtime_output: bytes, node_output: bytes) -> list[dict[str, str]]:
    runtime_lines = runtime_output.decode("utf-8", "replace").splitlines()
    node_lines = node_output.decode("utf-8", "replace").splitlines()
    if len(runtime_lines) != len(bits) or len(node_lines) != len(bits):
        raise SystemExit(
            f"line count mismatch: bits={len(bits)} runtime={len(runtime_lines)} node={len(node_lines)}"
        )
    mismatches: list[dict[str, str]] = []
    for raw_bits, runtime_text, node_text in zip(bits, runtime_lines, node_lines):
        if runtime_text != node_text:
            mismatches.append(
                {
                    "bits": bits_to_hex(raw_bits),
                    "runtime": runtime_text,
                    "node": node_text,
                    "class": classify_bits(raw_bits),
                }
            )
            if len(mismatches) >= 20:
                break
    return mismatches


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--count", type=int, default=DEFAULT_COUNT)
    parser.add_argument("--full", action="store_true", help=f"run the large {FULL_COUNT} value corpus")
    parser.add_argument("--cc", default=os.environ.get("CC", "cc"))
    parser.add_argument("--out", type=Path)
    parser.add_argument("--keep-temp", action="store_true")
    args = parser.parse_args()

    count = FULL_COUNT if args.full else args.count
    if count < 1:
        raise SystemExit("--count must be positive")
    if not RUNTIME_SOURCE.is_file():
        raise SystemExit(f"runtime source not found: {RUNTIME_SOURCE}")

    bits = corpus_bits(count)
    corpus_text = "".join(f"{bits_to_hex(value)}\n" for value in bits).encode("ascii")
    category_counts = Counter(classify_bits(value) for value in bits)

    temp_context = tempfile.TemporaryDirectory(prefix="turbo-ts-number-text-")
    temp_path = Path(temp_context.name)
    try:
        harness, cc_command, harness_source_sha = compile_harness(args.cc, temp_path)
        runtime_output = run_formatter(harness, corpus_text)
        node_cmd = node_command()
        node_output = run_checked(node_cmd, input_bytes=corpus_text).stdout
        mismatches = compare_outputs(bits, runtime_output, node_output)

        locale_probe = None
        locale_name = available_locale_probe()
        if locale_name:
            locale_output = run_formatter(harness, corpus_text, locale_name=locale_name)
            locale_probe = {
                "locale": locale_name,
                "matches_c_locale_output": locale_output == runtime_output,
                "output_sha256": sha256_bytes(locale_output),
            }
            if locale_output != runtime_output:
                mismatches.append(
                    {
                        "bits": "<locale-probe>",
                        "runtime": "locale-mutated output differs from C locale output",
                        "node": "locale-independent output",
                        "class": "locale",
                    }
                )

        result = {
            "created_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "repo": str(ROOT),
            "git_head": (git_output(["rev-parse", "HEAD"]) or "").strip() or None,
            "git_diff_sha256": sha256_bytes((git_output(["diff", "--binary", "HEAD"]) or "").encode()),
            "tool_source": str(TOOL_SOURCE),
            "tool_source_sha256": sha256_file(TOOL_SOURCE),
            "runtime_source": str(RUNTIME_SOURCE),
            "runtime_source_sha256": sha256_file(RUNTIME_SOURCE),
            "harness_source_sha256": harness_source_sha,
            "corpus_count": len(bits),
            "corpus_sha256": sha256_bytes(corpus_text),
            "category_counts": dict(sorted(category_counts.items())),
            "runtime_output_sha256": sha256_bytes(runtime_output),
            "node_output_sha256": sha256_bytes(node_output),
            "mismatch_count": len(mismatches),
            "mismatches": mismatches,
            "commands": {
                "cc": cc_command,
                "node": node_cmd,
            },
            "host": {
                "platform": platform.platform(),
                "machine": platform.machine(),
                "processor": platform.processor(),
                "python": sys.version,
                "cpu_count": os.cpu_count(),
            },
            "tools": {
                "cc_version": run_checked([args.cc, "--version"]).stdout.decode("utf-8", "replace").splitlines()[:3],
                "node_version": run_checked([node_cmd[0], "--version"]).stdout.decode("utf-8", "replace").strip(),
            },
            "locale_probe": locale_probe or {"locale": None, "reason": "no comma-decimal locale found"},
            "temp_dir": str(temp_path) if args.keep_temp else None,
        }

        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
        else:
            print(json.dumps(result, indent=2, sort_keys=True))

        return 1 if mismatches else 0
    finally:
        if args.keep_temp:
            print(f"kept temp dir: {temp_path}", file=sys.stderr)
        else:
            temp_context.cleanup()


if __name__ == "__main__":
    raise SystemExit(main())
