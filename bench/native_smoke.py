#!/usr/bin/env python3
"""Launch a native GUI and require a submitted document frame, not --version."""
import os
import queue
import subprocess
import sys
import threading
from pathlib import Path


def main():
    binary = Path(sys.argv[1]).resolve()
    signal = queue.SimpleQueue()
    with subprocess.Popen(
        [binary], stdin=subprocess.PIPE, stderr=subprocess.PIPE, env={**os.environ, "QUIDOC_TRACE": "1"},
    ) as process:
        def observe():
            for line in process.stderr:
                sys.stderr.buffer.write(line)
                if b"submitted first document frame" in line:
                    signal.put(True)
                    return
            signal.put(False)

        threading.Thread(target=observe, daemon=True).start()
        try:
            process.stdin.write(b"# Native smoke test\n\nActual document frame.\n")
            process.stdin.close()
            if not signal.get(timeout=10):
                raise RuntimeError(f"Viewer exited without presenting a frame (exit={process.poll()})")
        finally:
            if process.poll() is None:
                process.terminate()
            process.wait(timeout=5)


if __name__ == "__main__":
    main()
