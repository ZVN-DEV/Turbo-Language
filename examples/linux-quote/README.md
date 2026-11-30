# Native Qt order calculator with Turbo pricing rules

Qt owns the window, controls and event loop. Turbo calculates prices in integer cents and formats the UTF-8 result. The C++ host embeds the trusted Turbo source through libturbo and copies its returned text into a QString. The current embedding ABI invokes zero-argument Turbo entry points, so the rules read the selected quantity through a registered host callback.

## Run on Linux

With Rust, Python 3, pkg-config, a C++17 compiler, Qt 6 Widgets and Qt 6 Test installed, run `bash examples/linux-quote/smoke.sh` from the repository root. The script builds the native host and uses Qt's offscreen plugin to exercise mouse, keyboard and repeated button activations. It checks integer totals and UTF-8 captions for 996 calculations and removes the temporary build and screenshot on exit.

To run the window interactively, build from the repository root:

```sh
cargo build --manifest-path turbo/Cargo.toml -p turbo-codegen-cranelift
c++ -std=c++17 -fPIC examples/linux-quote/quote_window.cpp \
  -Iturbo/crates/turbo-codegen-cranelift/include -Lturbo/target/debug \
  -lturbo_codegen_cranelift $(pkg-config --cflags --libs Qt6Widgets Qt6Test) -o quote-window
LD_LIBRARY_PATH=turbo/target/debug ./quote-window examples/linux-quote/quote.tb
```

The offscreen test covers one UI thread. Running under a desktop compositor and distributing a Linux package are separate checks.
