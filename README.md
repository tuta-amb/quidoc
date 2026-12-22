# quidoc

A tiny document viewer for reading command output in proportional type. Native Wayland and Windows. No web engine or background daemon.

> **Slop disclaimer:** This is AI-generated slop written at the account owner's request. Read the code before trusting it. See the testing notes below for what has been verified.

```sh
printf '# Heading\n\nText you can actually read.\n' | quidoc
quidoc README.md
```

Build from source with `cargo build --release --locked` or install with `cargo install --path . --locked`. Windows uses the MSVC Rust toolchain and the Visual Studio C++ build tools. Linux requires a running Wayland compositor; no X11 fallback.

## Design

One process and one native window per invocation. The renderer shapes text with cosmic-text and writes directly to a software surface. Default fonts are embedded, avoiding system font enumeration on the normal startup path. The startup target is 50 ms, with 100 ms as the limit to test against, not a guarantee on every machine or slow pipe.
