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
import statistics
import struct
import subprocess
import tempfile
import time
import zlib
from pathlib import Path



WIDTH, HEIGHT = 1000, 740
INK = (9, 59, 160)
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
    "local-image": ("markdown", b"# Local image\n\n![color sample](sample.png)\n"),
}


def stop(process):
    if process.poll() is None:
        process.terminate()
    try:
        process.wait(timeout=2)
    except subprocess.TimeoutExpired:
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

    def text_pixels(self, ink_rgb, height):
        # The first heading starts around (140, 32), not in any window decorations.
        image = self.x.XGetImage(self.display, self.root, 112, 15, 780, height, 0xffffffff, 2)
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
    parser.add_argument("--weston", default="weston")
    parser.add_argument("--trials", type=int, default=25)
    parser.add_argument("--fixture", choices=FIXTURES, default="heading")
    parser.add_argument("--custom-family")
    parser.add_argument("--font", type=Path, action="append", default=[])
    parser.add_argument("--snapshot", type=Path, help="save a screenshot of the first detected document frame")
    parser.add_argument("--evict-binary", action="store_true", help="advise the kernel to evict this executable only before each trial")
    args = parser.parse_args()
    if args.trials < 1 or bool(args.custom_family) != bool(args.font):
        parser.error("use a positive --trials; --custom-family and --font must be used together")
    env = os.environ.copy()
    executable = args.binary.resolve()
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
                    ], env=env, stdout=log, stderr=log)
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
                        config.write_text("\n".join(lines) + "\n", encoding="utf-8")
                        fmt, payload = FIXTURES[args.fixture]
                        capture_ink, capture_height = INK, 85
                        flags = []
                        if args.fixture == "local-image":
                            capture_ink, capture_height = (7, 144, 56), 160
                            (temporary / "sample.png").write_bytes(color_png(capture_ink))
                            flags.append("--local-images")

                        elapsed = []
                        for i in range(args.trials):
                            deadline = time.monotonic() + 2
                            while screen.text_pixels(capture_ink, capture_height):
                                if time.monotonic() > deadline:
                                    raise RuntimeError("previous window still visible; result would be invalid")
                                time.sleep(0.002)
                            if args.evict_binary:
                                with executable.open("rb") as descriptor:
                                    os.posix_fadvise(descriptor.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
                            # Small fixtures use a pre-filled pipe. Larger payloads
                            # use a file redirected to stdin to avoid producer timing.
                            if len(payload) <= 4096:
                                reader, writer = os.pipe()
                                with os.fdopen(writer, "wb") as output:
                                    output.write(payload)
                                source = os.fdopen(reader, "rb")
                            else:
                                source = tempfile.TemporaryFile(dir=temporary)
                                source.write(payload)
                                source.seek(0)
                            with source:
                                t0 = time.perf_counter_ns()
                                proc = subprocess.Popen([executable, "--config", config, "-f", fmt, *flags], env=env, stdin=source, cwd=temporary)
                                try:
                                    while True:
                                        if screen.text_pixels(capture_ink, capture_height):
                                            elapsed.append((time.perf_counter_ns() - t0) / 1e6)
                                            if i == 0 and args.snapshot:
                                                from PIL import ImageGrab
                                                ImageGrab.grab(bbox=(0, 0, WIDTH, HEIGHT), xdisplay=display).save(args.snapshot)
                                            break
                                        if proc.poll() is not None or time.perf_counter_ns() - t0 > 2_000_000_000:
                                            raise RuntimeError(f"no visible first document frame (exit={proc.poll()})")
                                        time.sleep(0.001)
                                finally:
                                    stop(proc)
                        ordered = sorted(elapsed)
                        p95 = ordered[math.ceil(len(ordered) * 0.95) - 1]
                        print(f"{args.fixture}: n={len(elapsed)}, first={elapsed[0]:.1f} ms, min={min(elapsed):.1f} ms, median={statistics.median(elapsed):.1f} ms, p95={p95:.1f} ms, max={max(elapsed):.1f} ms")
                        print("samples (ms): " + ", ".join(f"{x:.1f}" for x in elapsed))
                    finally:
                        stop(weston)
        finally:
            screen.close()
    finally:
        stop(xvfb)


if __name__ == "__main__":
    main()
