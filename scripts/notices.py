#!/usr/bin/env python3
"""產生第三方授權聲明：notices.py <輸出檔>

內容來自 Cargo.lock 的全部套件，加上編輯器套件的授權檔。
"""
import collections
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
EDITOR = ROOT / "crates/frontend/assets/editor.licenses.txt"
LICENSE_FILE = re.compile(r"(?i)^(licen[cs]e|copying|notice|unlicense|copyright)")
LINE = "=" * 78


def packages():
    command = ["cargo", "metadata", "--format-version", "1", "--locked"]
    found = json.loads(subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE).stdout)
    own = set(found["workspace_members"])
    return sorted((p for p in found["packages"] if p["id"] not in own), key=lambda p: (p["name"], p["version"]))


def texts(package):
    folder = pathlib.Path(package["manifest_path"]).parent
    files = sorted(path for path in folder.iterdir() if path.is_file() and LICENSE_FILE.match(path.name))
    return ["\n".join(line.rstrip() for line in path.read_text("utf-8", "replace").strip().splitlines()) for path in files]


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    listed = packages()
    unknown = [p["name"] for p in listed if not p["license"] and not texts(p)]
    if unknown:
        sys.exit(f"找不到授權：{', '.join(unknown)}")
    out = [
        "pgMote third-party notices",
        "",
        "pgMote is licensed under the MIT License. It includes the packages below.",
        "Source code of each package is available at the listed address.",
        "",
        LINE,
        "Packages",
        LINE,
        "",
    ]
    grouped = collections.defaultdict(list)
    for package in listed:
        label = f"{package['name']} {package['version']}"
        source = package["repository"] or f"https://crates.io/crates/{package['name']}"
        found = texts(package)
        out.append(f"{label} | {package['license'] or 'see license text'} | {source}")
        if not found and package["authors"]:
            out.append(f"    Copyright (c) {', '.join(re.sub(r' *<[^>]*>', '', name) for name in package['authors'])}")
        for text in found:
            grouped[text].append(label)
    for text, labels in sorted(grouped.items(), key=lambda item: item[1][0]):
        out += ["", LINE, ", ".join(labels), LINE, "", text]
    out += ["", EDITOR.read_text().rstrip(), ""]
    pathlib.Path(sys.argv[1]).write_text("\n".join(out))
    print(f"{len(listed)} 個套件，{len(grouped)} 份授權文字")


main()
