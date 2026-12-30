#!/usr/bin/env python3
"""Writes the licences of everything built into the app to a text file.

Usage: third-party-licenses.py OUTPUT
"""

import json
import pathlib
import re
import subprocess
import sys

NAMES = re.compile(r"^(licen[cs]e|copying|notice|copyright|unlicense)", re.IGNORECASE)


def run(*command):
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, encoding="utf-8").stdout


def linked_packages():
    """The packages that end up in the app on this system."""
    host = re.search(r"^host: (.+)$", run("rustc", "-vV"), re.MULTILINE).group(1)
    metadata = json.loads(
        run("cargo", "metadata", "--format-version=1", "--locked", "--filter-platform", host)
    )
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    ours = set(metadata["workspace_members"])
    waiting = [id for id in ours if packages[id]["name"] == "tomis"]
    found = set()
    while waiting:
        id = waiting.pop()
        if id in found:
            continue
        found.add(id)
        for dependency in nodes[id]["deps"]:
            # The rest only helps to build or test.
            if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
                waiting.append(dependency["pkg"])
    return sorted(
        (packages[id] for id in found - ours),
        key=lambda package: (package["name"], package["version"]),
    )


def texts(package):
    folder = pathlib.Path(package["manifest_path"]).parent
    files = [file for file in folder.iterdir() if file.is_file() and NAMES.match(file.name)]
    if package["license_file"]:
        files.append(folder / package["license_file"])
    for file in sorted(set(files)):
        yield file.read_text(encoding="utf-8", errors="replace").strip()


def main():
    packages = linked_packages()
    # Many share the same text, so each is printed once.
    by_text = {}
    lines = ["Tomis is built with these libraries:", ""]
    for package in packages:
        name = f"{package['name']} {package['version']}"
        lines.append(f"{name}: {package['license'] or 'see below'}")
        lines.append(f"    https://crates.io/crates/{package['name']}/{package['version']}")
        for text in texts(package):
            by_text.setdefault(text, []).append(name)
    for text, names in by_text.items():
        lines += ["", "=" * 80, ", ".join(names), "-" * 80, text]
    output = pathlib.Path(sys.argv[1])
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"{output}: {len(packages)} libraries, {len(by_text)} texts")


main()
