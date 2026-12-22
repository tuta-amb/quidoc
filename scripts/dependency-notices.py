#!/usr/bin/env python3
"""Collect published dependency license files alongside a release artifact."""
import json
import shutil
import subprocess
import sys
from pathlib import Path

output = Path(sys.argv[1])
output.mkdir(parents=True, exist_ok=True)
host = next(line.split(": ", 1)[1] for line in subprocess.check_output(["rustc", "+stable", "-vV"], text=True).splitlines() if line.startswith("host: "))
metadata = subprocess.check_output(["cargo", "+stable", "metadata", "--locked", "--format-version", "1", "--filter-platform", host])
packages = json.loads(metadata)["packages"]
index = []
for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
    if not package["source"]:
        continue
    root = Path(package["manifest_path"]).parent
    name = f'{package["name"]}-{package["version"]}'
    index.append(f'{name}: {package["license"] or "see package license"}')
    files = {p for p in root.iterdir() if p.is_file() and p.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE"))}
    if package["license_file"]:
        license_path = root / package["license_file"]
        if license_path.is_file():
            files.add(license_path)
    for file in sorted(files):
        directory = output / name
        directory.mkdir(exist_ok=True)
        shutil.copyfile(file, directory / file.name)
(output / "DEPENDENCIES.txt").write_text("\n".join(index) + "\n", encoding="utf-8")
