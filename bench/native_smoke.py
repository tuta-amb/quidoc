#!/usr/bin/env python3
"""Launch a native GUI and require submitted document frames, not --version."""
import os
import queue
import subprocess
import sys
import tempfile
import threading
from pathlib import Path


def check_frames(binary, *, payload=None, append=None, path=None):
    signal = queue.SimpleQueue()
    with subprocess.Popen(
        [binary, *([path] if path else [])],
        stdin=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env={**os.environ, "QUIDOC_TRACE": "1"},
    ) as process:
        def observe():
            for line in process.stderr:
                sys.stderr.buffer.write(line)
                if b"submitted first document frame" in line:
                    signal.put("first")
                if b"submitted stream update" in line:
                    signal.put("update")
            signal.put(None)

        def wait_for(frame):
            if signal.get(timeout=10) != frame:
                raise RuntimeError(f"Viewer did not submit {frame} (exit={process.poll()})")

        threading.Thread(target=observe, daemon=True).start()
        try:
            if payload is not None:
                process.stdin.write(payload)
                process.stdin.flush()
            if append is None:
                process.stdin.close()
            wait_for("first")
            if append is not None:
                process.stdin.write(append)
                process.stdin.flush()
                wait_for("update")
                process.stdin.close()
        finally:
            if process.poll() is None:
                process.terminate()
            process.wait(timeout=5)


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    heading = b"# Native smoke test\n\n"
    check_frames(binary, payload=heading + b"Actual document frame.\n")
    check_frames(binary, payload=heading, append=b"Appended with stdin still open.\n")
    with tempfile.TemporaryDirectory(prefix="quidoc-native-") as tmp:
        path = Path(tmp) / "report.md"
        path.write_bytes(heading + b"Test the concurrent Markdown parse as well.\n\n" * 1500)
        check_frames(binary, path=path)
