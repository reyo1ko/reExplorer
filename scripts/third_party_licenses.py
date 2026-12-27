"""Windows 用 exe に組み込むライブラリのライセンス文を1つのテキストにまとめる。

使い方(プロジェクトのフォルダで):
    py -3 -I scripts/third_party_licenses.py dist/THIRD-PARTY-LICENSES.txt

cargo metadata で Windows 向けの通常の依存(ビルド時・テスト時だけのものを除く)をたどり、
各クレートの LICENSE / COPYING / NOTICE などのファイルをそのまま書き写す。通信はしない。
"""

import json
import pathlib
import subprocess
import sys

TARGET = "x86_64-pc-windows-msvc"
NAMES = ("license", "licence", "copying", "notice", "unlicense", "copyright")
MIT_TEXT = """Copyright (c) {holder}

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""


def license_files(package):
    root = pathlib.Path(package["manifest_path"]).parent
    found = []
    if package.get("license_file"):
        found.append(root / package["license_file"])
    for path in sorted(root.iterdir()):
        if path.is_file() and path.name.lower().startswith(NAMES) and path not in found:
            found.append(path)
    return found


def main():
    out = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "THIRD-PARTY-LICENSES.txt")
    meta = json.loads(
        subprocess.run(
            ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET],
            check=True, capture_output=True, text=True, encoding="utf-8",
        ).stdout
    )
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = meta["resolve"]["root"]

    # 通常の依存だけをたどる(dev / build の依存は exe に入らない)
    seen, stack = set(), [root]
    while stack:
        node = nodes[stack.pop()]
        for dep in node["deps"]:
            if any(k["kind"] is None for k in dep["dep_kinds"]) and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                stack.append(dep["pkg"])

    chosen = sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"]))
    missing = []
    lines = [
        "reExplorer (reExplorer.exe) に組み込んでいるライブラリのライセンス",
        "Third-party licenses of the libraries built into reExplorer.exe",
        f"{len(chosen)} crates",
        "",
    ]
    for p in chosen:
        lines += ["=" * 78, f"{p['name']} {p['version']}", f"License: {p.get('license') or '(none)'}"]
        if p.get("repository"):
            lines.append(f"Repository: {p['repository']}")
        files = license_files(p)
        if not files:
            # ライセンス文のファイルを含まないクレート。Apache-2.0 を選べるなら末尾の全文、
            # MIT だけなら作者名を入れた MIT の文を載せる
            missing.append(p["name"])
            if "Apache-2.0" in (p.get("license") or ""):
                lines.append("Used under: Apache-2.0 (全文はこのファイルの末尾)")
            else:
                authors = ", ".join(a.split(" <")[0] for a in p.get("authors") or []) or f"the {p['name']} authors"
                lines += ["Used under: MIT", "", MIT_TEXT.format(holder=authors)]
            lines.append("")
            continue
        for f in files:
            lines += ["", f"--- {f.name} ---", f.read_text(encoding="utf-8", errors="replace").rstrip()]
        lines.append("")
    # Apache License 2.0 の全文。依存クレートの LICENSE-APACHE から取る
    apache = next(
        (
            text
            for p in chosen
            for f in license_files(p)
            if "apache" in f.name.lower()
            and "TERMS AND CONDITIONS FOR USE" in (text := f.read_text(encoding="utf-8", errors="replace"))
        ),
        None,
    )
    if apache is None:
        sys.exit("Apache License 2.0 の全文が見つかりません")
    lines += ["=" * 78, "Apache License 2.0 (full text)", "", apache.rstrip(), ""]

    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\r\n")
    print(f"{out}: {len(chosen)} crates, ライセンス文なし {len(missing)}: {' '.join(missing)}")


if __name__ == "__main__":
    main()
