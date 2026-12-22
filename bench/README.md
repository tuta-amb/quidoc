# First visible text benchmark

Build the application with `cargo build --release --locked`. On Linux, install Weston with the X11 and kiosk modules, Xvfb, libX11, and Python 3. Pillow with XCB is only needed for `--snapshot`.

```sh
python3 bench/wayland.py --fixture heading --trials 30
python3 bench/wayland.py --fixture heading --trials 30 --evict-binary
python3 bench/wayland.py --fixture gfm --trials 30
python3 bench/wayland.py --fixture html --trials 30
python3 bench/wayland.py --fixture plain --trials 30
```

The harness starts an isolated Weston compositor over Xvfb before any timed run. Each trial launches a **new** app process with a filled, closed stdin pipe. The timer starts immediately before launch and ends when the virtual compositor output contains the document text's distinctive test foreground color. A blank window or a submitted-but-not-visible frame cannot count. Capture polling adds a small delay, and compositor timing includes the refresh wait. Xvfb is only the capture target; quidoc itself connects to Weston over Wayland. `--evict-binary` asks Linux to drop the executable's file pages before launching. It doesn't drop all OS caches, compositor caches, or file metadata.

30 trials per row, on a Linux x86-64 VM with a virtual Intel Xeon CPU, Ubuntu 22.04, Weston 9 with pixman, and a release build:

| Fixture | First | Median | p95 | Max |
|:--|--:|--:|--:|--:|
| Piped `# Heading` | 30.0 ms | 19.5 ms | 21.1 ms | 30.0 ms |
| `# Heading`, executable eviction requested each run | 36.9 ms | 31.7 ms | 36.0 ms | 36.9 ms |
| GFM sample | 32.3 ms | 20.6 ms | 30.2 ms | 32.3 ms |
| GFM sample, four DejaVu Sans font files | 50.7 ms | 20.4 ms | 28.3 ms | 50.7 ms |
| Plain text sample | 31.0 ms | 19.6 ms | 31.0 ms | 31.7 ms |
| HTML sample | 29.6 ms | 20.0 ms | 21.1 ms | 29.6 ms |

The custom font row uses `--custom-family 'DejaVu Sans'` and a `--font FILE` for each of the regular, bold, oblique, and bold-oblique faces. The test did not evict the font files from the OS file cache. The sub-50 ms goal was met at p95 in all the measured cases; one custom-font first launch was slightly above 50 ms. All measured runs came in under 100 ms. Results on Hyprland, a physical display, Windows, and a cold boot are unmeasured here.
