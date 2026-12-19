"""Writes THIRD_PARTY_LICENSES.txt: every library built into PlumaJPG for one target, with its
declared license and the license files shipped in its package.

Usage: python scripts/third_party_licenses.py <target triple> <output file>
Example: python scripts/third_party_licenses.py x86_64-pc-windows-gnu THIRD_PARTY_LICENSES.txt
"""

import json
import os
import subprocess
import sys

LICENSE_PREFIXES = ("license", "licence", "copying", "notice", "unlicense", "copyright")
RULE = "-" * 74


def main() -> None:
    target, output = sys.argv[1], sys.argv[2]
    meta = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--filter-platform", target],
            encoding="utf-8",
        )
    )
    packages = {p["id"]: p for p in meta["packages"]}
    root = meta["resolve"]["root"]
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

    # Only normal (not build or dev) dependencies end up in the executable.
    used, stack = set(), [root]
    while stack:
        node = nodes[stack.pop()]
        for dep in node["deps"]:
            kinds = {k["kind"] for k in dep["dep_kinds"]}
            if None in kinds and dep["pkg"] not in used:
                used.add(dep["pkg"])
                stack.append(dep["pkg"])

    deps = sorted((packages[i] for i in used), key=lambda p: (p["name"], p["version"]))
    lines = [
        "PlumaJPG — avisos de licencia de terceros",
        "=========================================",
        "",
        "PlumaJPG se distribuye bajo la licencia MIT (ver LICENSE). El ejecutable incluye las",
        "siguientes bibliotecas de código abierto, cada una bajo su propia licencia.",
        "",
        "This software is based in part on the work of the Independent JPEG Group.",
        "",
    ]
    for p in deps:
        entry = f"- {p['name']} {p['version']} — {p.get('license') or 'ver texto'}"
        if p.get("repository"):
            entry += f" — {p['repository']}"
        lines.append(entry)
    lines += ["", "", "Textos de licencia", "=================="]

    for p in deps:
        lines += ["", "", RULE, f"{p['name']} {p['version']} ({p.get('license') or 'ver texto'})", RULE]
        pkg_dir = os.path.dirname(p["manifest_path"])
        files = sorted(
            f
            for f in os.listdir(pkg_dir)
            if f.lower().startswith(LICENSE_PREFIXES) and os.path.isfile(os.path.join(pkg_dir, f))
        )
        if p.get("license_file") and os.path.basename(p["license_file"]) not in files:
            files.append(p["license_file"])
        if not files:
            lines.append("(El paquete no incluye archivo de licencia; se aplica la licencia declarada arriba.)")
        for name in files:
            path = os.path.join(pkg_dir, name)
            try:
                with open(path, encoding="utf-8", errors="replace") as fh:
                    text = fh.read().strip()
            except OSError:
                continue
            if len(files) > 1:
                lines += ["", f"[{os.path.basename(name)}]"]
            lines.append(text)

    with open(output, "w", encoding="utf-8", newline="\n") as fh:
        fh.write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
