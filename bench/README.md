# First visible text benchmark

Build the application with `cargo build --release --locked`. On Linux, install Weston with the X11 and kiosk modules, Xvfb, libX11, and Python 3. Pillow with XCB is only needed for `--snapshot`.

```sh
python3 bench/wayland.py --fixture heading --trials 30
python3 bench/wayland.py --fixture heading --trials 30 --evict-binary
python3 bench/wayland.py --fixture gfm --trials 30
python3 bench/wayland.py --fixture html --trials 30
python3 bench/wayland.py --fixture plain --trials 30
```

The harness starts an isolated Weston compositor over Xvfb before any timed run. Each trial launches a **new** app process with a filled, closed stdin pipe or a prewritten file redirected to stdin for the larger fixtures. The timer starts immediately before launch and ends when the virtual compositor output contains the document text's distinctive test foreground color. A blank window or a submitted-but-not-visible frame cannot count. Capture polling adds a small delay, and compositor timing includes the refresh wait. Xvfb is only the capture target; quidoc itself connects to Weston over Wayland. `--evict-binary` asks Linux to drop the executable's file pages before launching. It doesn't drop all OS caches, compositor caches, or file metadata.

30 trials per row, on a Linux x86-64 VM with a virtual Intel Xeon CPU, Ubuntu 22.04, Weston 9 with pixman, and a release build:

| Fixture | First | Median | p95 | Max |
|:--|--:|--:|--:|--:|
| Piped `# Heading` | 32.3 ms | 19.5 ms | 32.3 ms | 33.5 ms |
| `# Heading`, executable eviction requested each run | 36.2 ms | 32.5 ms | 35.8 ms | 36.2 ms |
| GFM sample | 32.2 ms | 19.8 ms | 31.0 ms | 32.2 ms |
| GFM sample, four DejaVu Sans font files | 33.8 ms | 20.7 ms | 29.5 ms | 33.8 ms |
| Plain text sample | 29.9 ms | 19.5 ms | 20.7 ms | 29.9 ms |
| HTML sample | 29.3 ms | 19.4 ms | 20.8 ms | 29.3 ms |
| 2,000 repeated headings | 35.6 ms | 30.0 ms | 32.3 ms | 35.6 ms |
| 50 KB single paragraph | 41.7 ms | 33.7 ms | 36.8 ms | 41.7 ms |
| 94 KB Markdown report | 32.8 ms | 30.4 ms | 33.4 ms | 34.4 ms |
| ~4 MiB GFM, first text preview | 41.8 ms | 33.6 ms | 36.7 ms | 41.8 ms |
| Plain text, 2,000 short log lines | 35.3 ms | 19.9 ms | 29.6 ms | 35.3 ms |

The custom font row uses `--custom-family 'DejaVu Sans'` and a `--font FILE` for each of the regular, bold, oblique, and bold-oblique faces. The test did not evict the font files from the OS file cache. Every trial in this run was below 50 ms. The large-file preview row measures first text pixels, not the time to parse and render the full document. Results on Hyprland, a physical display, Windows, and a cold boot are unmeasured here.
