#!/usr/bin/env python3
"""Bounded all-scalar and casing-context audit using an independent UCD oracle.

Does not use Python's Unicode casing/properties or the generator's parser.
Loads only the small allocation-neutral C bridge, not the compiler runtime.
"""
import ctypes
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parent
RUNTIME = ROOT.parent


def oracle_data():
    upper, lower = {}, {}
    for record in (ROOT / "17.0.0/UnicodeData.txt").read_text().splitlines():
        row = record.split(";")
        char = chr(int(row[0], 16))
        if row[12]:
            upper[char] = chr(int(row[12], 16))
        if row[13]:
            lower[char] = chr(int(row[13], 16))
    for record in (ROOT / "17.0.0/SpecialCasing.txt").read_text().splitlines():
        text = record.partition("#")[0].strip()
        if not text:
            continue
        row = text.split(";")
        if row[4].strip():
            continue
        char = chr(int(row[0], 16))
        lower[char] = "".join(chr(int(h, 16)) for h in row[1].split())
        upper[char] = "".join(chr(int(h, 16)) for h in row[3].split())
    properties = {key: set() for key in ("Cased", "Case_Ignorable", "White_Space")}
    for name in ("DerivedCoreProperties", "PropList"):
        for record in (ROOT / f"17.0.0/{name}.txt").read_text().splitlines():
            row = record.partition("#")[0].split(";")
            if len(row) < 2 or row[1].strip() not in properties:
                continue
            ends = row[0].strip().split("..")
            properties[row[1].strip()].update(chr(cp) for cp in range(int(ends[0], 16), int(ends[-1], 16) + 1))
    return upper, lower, properties


def main():
    upper, lower, props = oracle_data()
    cased, ignorable, whitespace = (props[k] for k in ("Cased", "Case_Ignorable", "White_Space"))

    def lowercase(text):
        result = []
        for index, char in enumerate(text):
            if char == "Σ":
                left, right = index - 1, index + 1
                while left >= 0 and text[left] in ignorable:
                    left -= 1
                while right < len(text) and text[right] in ignorable:
                    right += 1
                final = left >= 0 and text[left] in cased and not (right < len(text) and text[right] in cased)
                result.append("ς" if final else "σ")
            else:
                result.append(lower.get(char, char))
        return "".join(result)

    with tempfile.TemporaryDirectory(prefix="turbo-unicode-audit-") as tmp:
        library = Path(tmp) / "unicode.so"
        subprocess.run([os.environ.get("CC", "cc"), "-shared", "-fPIC", "-std=c11", "-O2", str(RUNTIME / "turbo_unicode.c"), "-o", str(library)], check=True)
        lib = ctypes.CDLL(str(library))
        case = lib.turbo_unicode_case
        case.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_int, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
        trim = lib.turbo_unicode_trim
        trim.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t), ctypes.POINTER(ctypes.c_size_t)]
        count = 0
        # Chunk whole scalar ranges with non-cased/non-ignorable delimiters.
        # One singleton Sigma between delimiters has its default mapping.
        for first in range(1, 0x110000, 4096):
            chars = [chr(cp) for cp in range(first, min(first + 4096, 0x110000)) if not 0xD800 <= cp <= 0xDFFF]
            text = "|".join(chars)
            encoded = text.encode("utf-8")
            for direction, mapping in [(1, upper), (0, lower)]:
                expected = "|".join(mapping.get(c, c) for c in chars).encode("utf-8")
                size = ctypes.c_size_t()
                assert case(encoded, len(encoded), direction, None, 0, ctypes.byref(size)) == 0
                assert size.value == len(expected), hex(first)
                output = ctypes.create_string_buffer(size.value)
                assert case(encoded, len(encoded), direction, output, size.value, ctypes.byref(size)) == 0
                assert output.raw == expected, (hex(first), direction)
            # Every scalar appears independently in each Sigma context. These
            # cover Cased/Case_Ignorable and their intersection on either side.
            for pattern in ("{}Σ", "A{}Σ", "AΣ{}", "AΣ{}A", "{}ΣA", "A{}'Σ\u0345"):
                pieces = [pattern.format(c) for c in chars]
                text = "|".join(pieces)
                expected = "|".join(lowercase(p) for p in pieces).encode("utf-8")
                encoded = text.encode("utf-8")
                size = ctypes.c_size_t()
                assert case(encoded, len(encoded), 0, None, 0, ctypes.byref(size)) == 0
                output = ctypes.create_string_buffer(size.value)
                assert case(encoded, len(encoded), 0, output, size.value, ctypes.byref(size)) == 0
                assert output.raw == expected, (hex(first), pattern)
            for char in chars:
                encoded = char.encode("utf-8")
                start, end = ctypes.c_size_t(), ctypes.c_size_t()
                assert trim(encoded, len(encoded), ctypes.byref(start), ctypes.byref(end)) == 0
                assert encoded[start.value:end.value] == (b"" if char in whitespace else encoded), hex(ord(char))
            count += len(chars)
        print(f"Unicode 17.0.0 audit passed: {count} non-NUL scalars, upper/lower/trim; {count * 6} Sigma contexts. Finite bounded audit, not universal string proof.")


if __name__ == "__main__":
    main()
