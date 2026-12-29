#!/usr/bin/env python3
"""从 CHANGELOG.md 取出指定版本的更新说明，供 GitHub 发布页使用。"""

from __future__ import annotations

import pathlib
import re
import sys


def extract_section(text: str, heading: re.Pattern[str]) -> str:
    lines = text.splitlines()
    collected: list[str] = []
    found = False
    for line in lines:
        if heading.match(line):
            found = True
            continue
        if found and line.startswith("## "):
            break
        if found:
            collected.append(line)
    return "\n".join(collected).strip()


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: scripts/release-notes.py v0.1.3", file=sys.stderr)
        return 1

    version = sys.argv[1][1:] if sys.argv[1].startswith("v") else sys.argv[1]
    changelog = pathlib.Path("CHANGELOG.md")
    if not changelog.is_file():
        print("missing CHANGELOG.md", file=sys.stderr)
        return 1

    text = changelog.read_text(encoding="utf-8")
    version_heading = re.compile(rf"^## \[?{re.escape(version)}\]?(?:\s|$)")
    notes = extract_section(text, version_heading)
    if not notes:
        notes = extract_section(text, re.compile(r"^## 未发布\s*$"))
    if not notes:
        print(
            f"CHANGELOG.md 里没有 {version} 或「未发布」的更新说明。",
            file=sys.stderr,
        )
        return 1

    print(notes)
    print()
    print("## Code signing policy")
    print()
    print(
        "Free code signing provided by SignPath.io, certificate by SignPath Foundation. "
        "See https://github.com/zh1018zzy/Lount/blob/main/docs/code-signing-policy.md "
        "and https://github.com/zh1018zzy/Lount/blob/main/docs/privacy.md."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
