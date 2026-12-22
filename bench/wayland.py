#!/usr/bin/env python3
"""Measure fresh process to document pixels in an isolated Weston session.

Run `python3 bench/wayland.py` to launch a private capture display.
Requires Weston (X11 backend and kiosk shell), Xvfb, libX11.
Pillow with XCB is optional, for --snapshot.
The app itself uses native Wayland; X11 is the compositor's capture target.
"""

import argparse
import ctypes as c
import json
import math
import os
import signal
import statistics
import struct
import subprocess
import tempfile
import time
import zlib
from pathlib import Path



WIDTH, HEIGHT = 1000, 740
INK = (9, 59, 160)
ACCENT = (193, 40, 114)
README = Path(__file__).resolve().parents[1] / "README.md"
MARKDOWN = b"# Heading\n"
LONG = b"""# Quidoc

Readable command output in a **proportional font**. Here is some *emphasis*,
~~deleted text~~, `inline code`, and an https://example.org autolink.

> Markdown, plain text, and simple HTML. Nothing runs from the document.

- [x] Paint the first frame
- [ ] Read this on your machine
  - A nested list

| Format | Alignment | Right |
| :--- | :---: | ---: |
| Markdown | Center | 50 ms |
| Plain text | Center | 100 ms |

```rust
fn main() {
    println!("Read me, not a terminal scrollback.");
}
```

---

## A second heading

One more paragraph.
"""
FIXTURES = {
    "heading": ("markdown", MARKDOWN),
    "gfm": ("markdown", LONG),
    "plain": ("plain", b"Heading\n\n  Readable indented command output.\n"),
    "html": ("html", b"<h1>Heading</h1><p>Plain <strong>HTML</strong> via stdin.</p>"),
    "gfm-repeat": ("markdown", b"## Section\n\n" * 2000),
    "gfm-large": ("markdown", LONG + (b"A short paragraph about some command output.\n\n" * 90000)),
    "gfm-report": ("markdown", LONG + (b"A short paragraph about some command output.\n\n" * 2000)),
    "gfm-long-paragraph": ("markdown", MARKDOWN + b"\n" + b"word " * 10000 + b"\n"),
    "plain-log": ("plain", b"Heading\n" + b"Many lines of command output to read.\n" * 2000),
    "html-report": ("html", b"<h1>Heading</h1>" + b"<p>HTML with <strong>bold</strong> text.</p>" * 2000),
    "readme": ("markdown", README.read_bytes()),
    "local-image": ("markdown", b"# Local image\n\n![color sample](sample.png)\n"),
}


# The second write turns an earlier reference into an accent-colored link
# (Markdown), completes an HTML link, or adds a line below the sampled first.
STREAM_FIXTURES = {
    "gfm": (b"[Stream reference][link]\n\n", b"[link]: https://example.org\n", ACCENT, 15),
    "html": (b"<p>Streaming HTML</p>", b'<p><a href="https://example.org">Appended link</a></p>', ACCENT, 15),
    "plain": (b"Streaming plain text\n", b"Appended line\n", INK, 53),
}


def stop(process, group=False):
    if group:
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
    elif process.poll() is None:
        process.terminate()
    try:
        process.wait(timeout=2)
    except subprocess.TimeoutExpired:
        if group:
            os.killpg(process.pid, signal.SIGKILL)
        else:
            process.kill()
        process.wait()



class XImage(c.Structure):
    _fields_ = [
        ("width", c.c_int), ("height", c.c_int), ("xoffset", c.c_int), ("format", c.c_int),
        ("data", c.c_void_p), ("byte_order", c.c_int), ("bitmap_unit", c.c_int),
        ("bitmap_bit_order", c.c_int), ("bitmap_pad", c.c_int), ("depth", c.c_int),
        ("bytes_per_line", c.c_int), ("bits_per_pixel", c.c_int),
        ("red_mask", c.c_ulong), ("green_mask", c.c_ulong), ("blue_mask", c.c_ulong),
    ]


class Screen:
    def __init__(self, name):
        self.x = c.CDLL("libX11.so.6")
        self.x.XOpenDisplay.argtypes = [c.c_char_p]
        self.x.XOpenDisplay.restype = c.c_void_p
        self.x.XDefaultRootWindow.argtypes = [c.c_void_p]
        self.x.XDefaultRootWindow.restype = c.c_ulong
        self.x.XGetImage.argtypes = [c.c_void_p, c.c_ulong, c.c_int, c.c_int, c.c_uint, c.c_uint, c.c_ulong, c.c_int]
        self.x.XGetImage.restype = c.POINTER(XImage)
        self.x.XDestroyImage.argtypes = [c.POINTER(XImage)]
        self.x.XCloseDisplay.argtypes = [c.c_void_p]
        self.display = self.x.XOpenDisplay(name.encode())
        if not self.display:
            raise RuntimeError("cannot connect to the capture display")
        self.root = self.x.XDefaultRootWindow(self.display)

    def text_pixels(self, ink_rgb, height, y=15):
        # The first heading starts around (140, 32), not in any window decorations.
        image = self.x.XGetImage(self.display, self.root, 112, y, 780, height, 0xffffffff, 2)
        if not image:
            raise RuntimeError("could not sample the compositor")
        try:
            img = image.contents
            if (img.bits_per_pixel, img.byte_order, img.red_mask) != (32, 0, 0xff0000):
                raise RuntimeError("capture expected 32-bit little-endian XRGB")
            data = c.string_at(img.data, img.bytes_per_line * img.height)
            # Match complete, aligned pixels, independent of the unused fourth byte.
            ink = bytes(reversed(ink_rgb))
            found = 0
            pos = data.find(ink)
            while pos >= 0:
                if pos % 4 == 0:
                    found += 1
                    if found == 8:
                        return True
                pos = data.find(ink, pos + 1)
            return False
        finally:
            self.x.XDestroyImage(image)

    def close(self):
        self.x.XCloseDisplay(self.display)


def start_display():
    reader, writer = os.pipe()
    try:
        with os.fdopen(reader, "rb") as info:
            with os.fdopen(writer, "wb") as ready:
                proc = subprocess.Popen(["Xvfb", "-displayfd", str(ready.fileno()), "-screen", "0", "1100x820x24", "-nolisten", "tcp"], pass_fds=(ready.fileno(),))
            display = info.readline().strip()
            if not display.isdigit():
                raise RuntimeError("Xvfb failed to start")
        return proc, ":" + display.decode("ascii")
    except BaseException:
        if "proc" in locals():
            stop(proc)
        raise


def color_png(rgb):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    width, height = 160, 80
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    pixels = (b"\0" + bytes(rgb) * width) * height
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b"")

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/quidoc"))
    parser.add_argument("--compare", type=Path, help="interleave trials with a second build")
    parser.add_argument("--warmup", type=int, default=0, help="discard this many launches per build")
    parser.add_argument("--profile", action="store_true", help="collect app-side startup checkpoints")
    parser.add_argument("--weston", default="weston")
    parser.add_argument("--trials", type=int, default=25)
    parser.add_argument("--fixture", choices=FIXTURES, default="heading")
    parser.add_argument("--custom-family")
    parser.add_argument("--font", type=Path, action="append", default=[])
    parser.add_argument("--file-input", action="store_true", help="pass a named document instead of redirecting stdin")
    parser.add_argument("--snapshot", type=Path, help="save a screenshot of the first detected document frame")
    parser.add_argument("--stream", action="store_true", help="time first text and a second write with stdin still open")
    parser.add_argument("--stream-paragraphs", type=int, default=0, help="prepend this many paragraphs to the second GFM stream write")
    parser.add_argument("--evict-binary", action="store_true", help="advise the kernel to evict this executable only before each trial")
    args = parser.parse_args()
    if args.trials < 1 or args.warmup < 0 or bool(args.custom_family) != bool(args.font):
        parser.error("use positive --trials and nonnegative --warmup; --custom-family and --font must be used together")
    if args.stream and (args.fixture not in STREAM_FIXTURES or args.file_input or args.profile):
        parser.error("--stream needs --fixture gfm, html, or plain, without --file-input or --profile")
    if args.stream_paragraphs < 0 or (args.stream_paragraphs and (not args.stream or args.fixture != "gfm")):
        parser.error("--stream-paragraphs needs --stream --fixture gfm and a nonnegative count")
    env = os.environ.copy()
    binaries = [args.binary.resolve()]
    if args.compare:
        binaries.append(args.compare.resolve())
    if args.profile:
        env["QUIDOC_PROFILE"] = "1"
    xvfb, display = start_display()
    env["DISPLAY"] = display
    try:
        screen = Screen(display)
        try:
            with tempfile.TemporaryDirectory(prefix="quidoc-bench-") as tmp:
                temporary = Path(tmp)
                env.update(XDG_RUNTIME_DIR=tmp, WAYLAND_DISPLAY="quidoc-bench")
                with (temporary / "weston.log").open("wb") as log:
                    weston = subprocess.Popen([
                        args.weston, "--backend=x11-backend.so", "--shell=kiosk-shell.so", "--width=1000", "--height=740",
                        "--use-pixman", "--no-config", "--idle-time=0", "--socket=quidoc-bench",
                    ], env=env, stdout=log, stderr=log, start_new_session=True)
                    try:
                        end = time.monotonic() + 5
                        while not (temporary / "quidoc-bench").is_socket():
                            if weston.poll() is not None or time.monotonic() > end:
                                raise RuntimeError((temporary / "weston.log").read_text())
                            time.sleep(0.01)
                        time.sleep(0.1)
                        # The foreground color does not appear in Weston. Require a glyph core, not a blank content area.
                        config = temporary / "bench.toml"
                        lines = ['[colors]', 'foreground = "#093ba0"']
                        if args.custom_family:
                            lines.extend(["[typography]", f"family = {json.dumps(args.custom_family, ensure_ascii=False)}", f"font_files = {json.dumps([str(p.resolve()) for p in args.font], ensure_ascii=False)}"])
                        if args.stream:
                            lines.append('accent = "#c12872"')
                        config.write_text("\n".join(lines) + "\n", encoding="utf-8")
                        fmt, payload = FIXTURES[args.fixture]
                        capture_ink, capture_height = INK, 85
                        flags = []
                        if args.file_input:
                            path = temporary / "document.txt"
                            path.write_bytes(payload)
                            flags.append(path)
                        if args.fixture == "local-image":
                            capture_ink, capture_height = (7, 144, 56), 160
                            (temporary / "sample.png").write_bytes(color_png(capture_ink))

                        elapsed = [[] for _ in binaries]
                        profiles = [[] for _ in binaries]
                        appended = [[] for _ in binaries]
                        order = [(i >= args.warmup, k)
                                 for i in range(args.warmup + args.trials)
                                 for k in (range(len(binaries)) if i % 2 == 0 else reversed(range(len(binaries))))]
                        if args.stream:
                            first, second, second_ink, second_y = STREAM_FIXTURES[args.fixture]
                            second = b"A short paragraph about some command output.\n\n" * args.stream_paragraphs + second
                        for record, k in order:
                            executable = binaries[k]
                            deadline = time.monotonic() + 2
                            while (screen.text_pixels(capture_ink, capture_height)
                                   or (args.stream and screen.text_pixels(second_ink, 75, second_y))):
                                if time.monotonic() > deadline:
                                    raise RuntimeError("previous window still visible; result would be invalid")
                                time.sleep(0.002)
                            if args.evict_binary:
                                with executable.open("rb") as descriptor:
                                    os.posix_fadvise(descriptor.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
                            # Small fixtures use a pre-filled pipe. Larger payloads
                            # use a file redirected to stdin to avoid producer timing.
                            writer = None
                            if args.stream:
                                read_fd, write_fd = os.pipe()
                                writer = os.fdopen(write_fd, "wb", buffering=0)
                                writer.write(first)
                                source = os.fdopen(read_fd, "rb")
                            elif args.file_input:
                                source = open(os.devnull, "rb")
                            elif len(payload) <= 4096:
                                reader, write_fd = os.pipe()
                                with os.fdopen(write_fd, "wb") as output:
                                    output.write(payload)
                                source = os.fdopen(reader, "rb")
                            else:
                                source = tempfile.TemporaryFile(dir=temporary)
                                source.write(payload)
                                source.seek(0)
                            with source, tempfile.TemporaryFile() as stderr:
                                t0 = time.perf_counter_ns()
                                proc = subprocess.Popen([executable, "--config", config, "-f", fmt, *flags], env=env, stdin=source, stderr=stderr if args.profile else None, cwd=temporary)
                                try:
                                    while True:
                                        if screen.text_pixels(capture_ink, capture_height):
                                            if record:
                                                elapsed[k].append((time.perf_counter_ns() - t0) / 1e6)
                                            if writer:
                                                if screen.text_pixels(second_ink, 75, second_y):
                                                    raise RuntimeError("second stream state is already visible")
                                                t1 = time.perf_counter_ns()
                                                writer.write(second)
                                                while not screen.text_pixels(second_ink, 75, second_y):
                                                    if proc.poll() is not None or time.perf_counter_ns() - t1 > 2_000_000_000:
                                                        raise RuntimeError("append did not paint with stdin open")
                                                    time.sleep(0.001)
                                                if record:
                                                    appended[k].append((time.perf_counter_ns() - t1) / 1e6)
                                            if record and k == 0 and len(elapsed[0]) == 1 and args.snapshot:
                                                from PIL import ImageGrab
                                                ImageGrab.grab(bbox=(0, 0, WIDTH, HEIGHT), xdisplay=display).save(args.snapshot)
                                            break
                                        if proc.poll() is not None or time.perf_counter_ns() - t0 > 2_000_000_000:
                                            raise RuntimeError(f"no visible first document frame (exit={proc.poll()})")
                                        time.sleep(0.001)
                                finally:
                                    stop(proc)
                                    if writer:
                                        writer.close()
                                if args.profile and record:
                                    stderr.seek(0)
                                    marks = {}
                                    for line in stderr.read().decode(errors="replace").splitlines():
                                        if line.startswith("quidoc profile "):
                                            _, _, stage, ms = line.split()
                                            marks[stage] = float(ms)
                                    if "present" not in marks:
                                        raise RuntimeError(f"{executable} did not report startup checkpoints")
                                    profiles[k].append(marks)
                        for executable, samples, marks in zip(binaries, elapsed, profiles):
                            p95 = sorted(samples)[math.ceil(len(samples) * 0.95) - 1]
                            print(f"{args.fixture} ({executable.name}): n={len(samples)}, first={samples[0]:.1f} ms, min={min(samples):.1f} ms, median={statistics.median(samples):.1f} ms, p95={p95:.1f} ms, max={max(samples):.1f} ms")
                            print("samples (ms): " + ", ".join(f"{x:.1f}" for x in samples))
                            for start, end in [(None, "input"), ("input", "config"), ("config", "parse"),
                                               ("parse", "renderer"), ("renderer", "event_loop"),
                                               ("event_loop", "window"), ("draw_start", "draw_end"),
                                               (None, "present"), ("initial_parse_start", "initial_parse_end"),
                                               ("surface", "initial_document"), ("full_parse_start", "full_parse_end")]:
                                samples = [m[end] - (m[start] if start else 0) for m in marks
                                           if end in m and (start is None or start in m)]
                                if samples:
                                    print(f"  {start or 'main'} → {end}: median {statistics.median(samples):.3f} ms (n={len(samples)})")
                        if args.stream:
                            for executable, samples in zip(binaries, appended):
                                p95 = sorted(samples)[math.ceil(len(samples) * 0.95) - 1]
                                print(f"{args.fixture} append ({executable.name}): n={len(samples)}, median={statistics.median(samples):.1f} ms, p95={p95:.1f} ms, max={max(samples):.1f} ms")
                        if args.compare:
                            deltas = [b - a for a, b in zip(*elapsed)]
                            print(f"median paired delta (compare - binary): {statistics.median(deltas):+.2f} ms")
                    finally:
                        stop(weston, group=True)
        finally:
            screen.close()
    finally:
        stop(xvfb)


if __name__ == "__main__":
    main()
