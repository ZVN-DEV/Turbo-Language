"""Compare a labels12 implementation with a byte-level oracle in JIT and AOT."""
import argparse
import subprocess
import tempfile
from pathlib import Path


def verify(command, status, output, directory):
    result = subprocess.run(command, cwd=directory, capture_output=True, timeout=30)
    if result.returncode != status or (output is not None and result.stdout != output):
        raise RuntimeError(f"{command!r}: status={result.returncode}, "
                           f"stdout={result.stdout!r}, stderr={result.stderr!r}")
    if status and (result.stdout or not result.stderr):
        raise RuntimeError(f"expected diagnostics only on stderr: {result!r}")


def expected(text):
    # Split on LF only. A trailing LF terminates the last real row.
    lines = text.split("\n")
    if lines[-1] == "":
        lines.pop()
    return "".join(line.encode()[:12].decode(errors="ignore") + "\n" for line in lines).encode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("source", type=Path, nargs="?",
                        default=Path(__file__).resolve().parent / "src/main.tb")
    args = parser.parse_args()
    compiler, source = args.compiler.resolve(), args.source.resolve()
    fixtures = ("", "\n", "\n\n", "a\n\nb", "ab\n\n", "12345678901é\n🍋🍋🍋x",
                "123456789é中\n", "1234567890e\u0301", "x" * 20 + "\n")
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        binary = directory / "labels12"
        build = [compiler, "--edition", "2027"]
        verify([*build, "build", source, "-o", binary], 0, None, directory)
        for command in ([*build, "run", source, "--"], [binary]):
            path = directory / "-mixed labels.txt"
            for text in fixtures:
                path.write_bytes(text.encode())
                verify([*command, path.name], 0, expected(text), directory)
            verify(command, 2, None, directory)
            verify([*command, "a", "b"], 2, None, directory)
            verify([*command, "missing.txt"], 1, None, directory)
            for invalid in (b"x\xff", b"a\x00b"):
                path.write_bytes(invalid)
                verify([*command, path.name], 1, None, directory)
    print("14 cases passed in each of JIT and AOT")


if __name__ == "__main__":
    main()
