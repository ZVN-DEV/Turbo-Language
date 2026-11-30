#!/usr/bin/env bash
set -euo pipefail
example=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$example/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
target_dir=$(cargo metadata --no-deps --format-version 1 --manifest-path "$repo/turbo/Cargo.toml" | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
cargo build --locked --manifest-path "$repo/turbo/Cargo.toml" -p turbo-codegen-cranelift
c++ -std=c++17 -Wall -Wextra -Werror -fPIC "$example/quote_window.cpp" \
    -I"$repo/turbo/crates/turbo-codegen-cranelift/include" \
    -L"$target_dir/debug" -lturbo_codegen_cranelift $(pkg-config --cflags --libs Qt6Widgets Qt6Test) \
    -o "$work/quote-window"
mkdir -m 700 "$work/runtime"
env -u DISPLAY -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS -u QT_QPA_PLATFORMTHEME \
    QT_QPA_PLATFORM=offscreen QT_STYLE_OVERRIDE=Fusion XDG_RUNTIME_DIR="$work/runtime" \
    XDG_CONFIG_HOME="$work/config" XDG_CACHE_HOME="$work/cache" XDG_DATA_HOME="$work/data" \
    LD_LIBRARY_PATH="$target_dir/debug${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
    "$work/quote-window" --test "$example/quote.tb" "$work/quote.png"
