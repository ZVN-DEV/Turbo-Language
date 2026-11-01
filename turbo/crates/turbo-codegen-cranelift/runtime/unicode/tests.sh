#!/usr/bin/env bash
# Dedicated native Unicode ASan+UBSan/ARC audit (POSIX host harness).
set -euo pipefail
runtime_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
test_dir="$(mktemp -d)"
trap 'rm -rf "$test_dir"' EXIT
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -Wno-unused-function -Wno-unused-parameter \
    -fsanitize=address,undefined -fno-omit-frame-pointer -DTURBO_ALLOCATION_PROFILE -DRT_TEST_BUILD \
    "$runtime_dir/tests/test_unicode.c" "$runtime_dir/turbo_rt.c" \
    "$runtime_dir/turbo_alloc_profile.c" -lpthread -lm -o "$test_dir/unicode"
ASAN_OPTIONS="${ASAN_OPTIONS:-detect_leaks=0:halt_on_error=1}" UBSAN_OPTIONS=halt_on_error=1 "$test_dir/unicode"
python3 "$runtime_dir/unicode/generate.py" --check
python3 "$runtime_dir/unicode/audit.py"
