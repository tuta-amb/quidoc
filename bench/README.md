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
| 93 KB Markdown report | 32.8 ms | 30.4 ms | 33.4 ms | 34.4 ms |
| ~4 MiB GFM, first text preview | 41.8 ms | 33.6 ms | 36.7 ms | 41.8 ms |
| Plain text, 2,000 short log lines | 35.3 ms | 19.9 ms | 29.6 ms | 35.3 ms |

The custom font row uses `--custom-family 'DejaVu Sans'` and a `--font FILE` for each of the regular, bold, oblique, and bold-oblique faces. The test did not evict the font files from the OS file cache. Every trial in this run was below 50 ms. The large-file preview row measures first text pixels, not the time to parse and render the full document. Results on Hyprland, a physical display, Windows, and a cold boot are unmeasured here.

## Startup and scrolling comparison

Save the release binaries from the two revisions, then interleave fresh
processes in one compositor session. Each build runs first in alternate
pairs. `--warmup` excludes setup/cache warmup launches from the samples.

```sh
python3 bench/wayland.py --binary /tmp/quidoc-before --compare /tmp/quidoc-after \
  --fixture gfm-report --trials 80 --warmup 6
python3 bench/wayland.py --binary /tmp/quidoc-before --compare /tmp/quidoc-after \
  --fixture gfm-large --file-input --trials 80 --warmup 6
python3 bench/wayland.py --binary /tmp/quidoc-after --fixture gfm-report \
  --trials 60 --warmup 6 --profile
cargo test --release --locked render_costs -- --ignored --nocapture --test-threads=1
```

The first table below compares uninstrumented release runs against
`076a7ba` (Rust 1.100.1, Ubuntu 22.04 x86-64 VM, two vCPUs, Weston 9/Pixman,
80 samples per build per fixture unless noted). A result near the repaint
boundary can land in two clusters about a refresh apart. The median paired
delta compares successive baseline/candidate launches, not the separate
medians. Differences smaller than about 1 ms were not reliable across runs.

| Fixture | Median before → after | p95 before → after | Median paired delta |
|:--|--:|--:|--:|
| Heading | 19.6 → 19.6 ms | 29.1 → 21.1 ms | −0.04 ms |
| GFM sample | 20.0 → 20.4 ms | 29.7 → 30.0 ms | +0.29 ms |
| 2,000 headings | 29.4 → 29.4 ms | 33.0 → 33.3 ms | +0.18 ms |
| 50 KB paragraph | 34.2 → 30.6 ms | 37.9 → 34.9 ms | −3.65 ms |
| 93 KB Markdown report | 30.9 → 20.4 ms | 33.9 → 30.8 ms | −10.39 ms |
| 88 KB HTML report | 28.1 → 19.7 ms | 32.8 → 28.3 ms | −8.22 ms |
| ~4 MiB Markdown preview, stdin redirected from a file | 32.0 → 29.1 ms | 34.9 → 31.5 ms | −2.81 ms |
| ~4 MiB Markdown preview, named file | 32.2 → 28.9 ms | 35.4 → 32.5 ms | −3.18 ms |
| Plain, 2,000 log lines | 20.3 → 19.8 ms | 32.0 → 30.8 ms | −0.39 ms |
| Small HTML | 20.4 → 20.2 ms | 21.0 → 21.0 ms | −0.14 ms |
| Repository README, named file | 28.2 → 20.9 ms | 30.8 → 30.2 ms | −0.36 ms |
| Local image (time to image pixels) | 40.0 → 40.1 ms | 51.8 → 54.3 ms | +0.12 ms |
| Heading, executable eviction requested (50 runs) | 31.5 → 31.2 ms | 33.4 → 33.9 ms | −0.14 ms |

`--profile` enables `QUIDOC_PROFILE=1`, which logs elapsed milliseconds from
Rust `main` to stderr. Submission is not visibility. In separate 60-pair
profile runs, a small GFM file spent 0.21 ms parsing, 2.36 ms initializing the
event loop, 8.91 ms creating the window and waiting for configure, and 2.77 ms
in the first draw on the baseline. The app submitted at 14.69 ms from
`main` and the launch-to-visible median was 20.4 ms. There was little app
work to remove before the compositor displayed a small file.

- **Reuse the UTF-8 input buffer:** for a named ~4 MiB file, time from `main`
  through input read/decode went from 5.01 to 1.84 ms. The existing preview
  and later full-document load remain separate.
- **Overlap medium-document parsing with native window setup:** Markdown
  and HTML between 32 KiB and the existing 384 KiB preview threshold now
  parse on a worker. The first frame still waits for the complete parse.
  In the profiled 93 KB Markdown and 88 KB HTML cases, the worker had
  finished by the time the surface was set up in the median trial. The
  profiled Markdown report's spawn-to-pixels median was 31.9 → 30.5 ms,
  smaller than the uninstrumented run because of the repaint boundary;
  `main` to submit was 19.31 → 17.74 ms.
- **Less shaping setup and cheaper glyph painting:** skip the empty-text
  setup and use the single-span path for printable ASCII/tab with the same
  advanced shaping. Clip raster rows once rather than each pixel. Profiled
  first draw for the 50 KB paragraph fell 6.48 → 6.13 ms. Isolated CPU-only
  microbenchmarks found 5.13 → 4.93 ms cold draw after the shaping change,
  then 4.83 ms with row clipping. Cached paint while scrolling went from
  about 320 to 254 µs; this does not include the compositor.
- **Only scan visible regions for image work:** after laying out 90,000
  blocks and scrolling to the end, the image scheduling step alone went
  from about 308 µs to about 0.1 µs. Normal scrolling near the top does not
  save that much, and this is not a benchmark of image fetch or decode.

No change to parser, preview threshold, or text wrapping rules. Weston
captures of the rich GFM sample, long paragraph, plain log, HTML report,
and local image were pixel-identical. The stripped Linux binary grew
about 7.6 KB. These timing results are not measurements on Hyprland,
Windows, or a physical display.

## Live stdin

```sh
python3 bench/wayland.py --stream --fixture gfm --trials 60 --warmup 6
python3 bench/wayland.py --stream --fixture html --trials 60 --warmup 6
python3 bench/wayland.py --stream --fixture plain --trials 60 --warmup 6
python3 bench/wayland.py --stream --fixture gfm --stream-paragraphs 90000 --trials 24 --warmup 4
```

The harness puts the first bytes into a pipe before launch and leaves the
writer open. Once first text is visible, it writes a second chunk and checks
for different pixels, still without closing stdin. The Markdown fixture tests
reflow: a later reference definition changes text already on screen into a
link. The HTML fixture adds a link, and plain text adds a line. The previous
build (`1c11574`) never produced first text in the two-second open-pipe check.

These are release builds on an Ubuntu 22.04 x86-64 VM with Weston 9/Pixman.
The timings include the compositor repaint and capture polling; this VM's
absolute latencies are not directly comparable to the earlier runs above.

| Open pipe | Samples | Launch → first text, median / p95 | Second write → changed pixels, median / p95 |
|:--|--:|--:|--:|
| Markdown | 60 | 45.8 / 55.3 ms | 19.7 / 21.2 ms |
| HTML | 60 | 42.1 / 49.4 ms | 19.7 / 20.9 ms |
| Plain text | 60 | 44.1 / 51.9 ms | 19.8 / 20.9 ms |
| Markdown, ~90 KiB burst in second write | 24 | 46.3 / 55.9 ms | 19.9 / 49.4 ms |
| Markdown, ~4 MiB burst in second write | 24 | 45.5 / 55.5 ms | 196.2 / 261.0 ms |

The burst rows include writing the payload, reading it and reparsing it.
Late Markdown reference definitions and incomplete HTML can change earlier
blocks, so snapshots reparse the received document off the UI thread. Updates
are coalesced, and unchanged blocks keep their shaped layout. Large rich-text
bursts can take longer than typical small updates. Input stops at 16 MiB.

For the non-streaming controls, `--binary /tmp/before --compare /tmp/after
--trials 60 --warmup 6` interleaved both builds in the same Weston session
per fixture. The paired delta compares successive baseline and candidate runs.

| Control | Median before → after | p95 before → after | Median paired delta |
|:--|--:|--:|--:|
| Heading, named file | 43.4 → 44.0 ms | 52.9 → 52.5 ms | +0.52 ms |
| GFM sample, pre-filled closed pipe | 47.9 → 45.6 ms | 57.6 → 55.3 ms | −1.01 ms |
| 93 KB Markdown report, named file | 47.4 → 46.8 ms | 57.1 → 57.7 ms | −0.36 ms |
| ~4 MiB Markdown preview, named file | 51.2 → 50.3 ms | 60.1 → 60.5 ms | +0.05 ms |
| ~4 MiB Markdown preview, regular file redirected to stdin | 50.9 → 53.4 ms | 60.3 → 62.3 ms | +1.34 ms |
