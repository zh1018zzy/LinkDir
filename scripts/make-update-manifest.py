#!/usr/bin/env python3
"""根据发布产物生成 latest.json 和 SHA256SUMS，供客户端检查并安装更新。"""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import subprocess
import sys
from datetime import datetime, timezone


ROOT = pathlib.Path(__file__).resolve().parents[1]
DOWNLOAD_PREFIX = "https://github.com/zh1018zzy/LinkDir/releases/download"


def version_from_args() -> str:
    if len(sys.argv) == 2:
        raw = sys.argv[1]
        return raw[1:] if raw.startswith("v") else raw
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    for line in text.splitlines():
        if line.startswith("version = "):
            return line.split("=", 1)[1].strip().strip('"')
    raise SystemExit("missing version")


def sha256_file(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def find_one(directory: pathlib.Path, patterns: list[str]) -> pathlib.Path:
    matches: list[pathlib.Path] = []
    for pattern in patterns:
        matches.extend(sorted(directory.glob(pattern)))
    unique = []
    for path in matches:
        if path not in unique and path.is_file():
            unique.append(path)
    if len(unique) != 1:
        names = ", ".join(path.name for path in unique) or "none"
        raise SystemExit(f"expected one file for {patterns}, found {names}")
    return unique[0]


def signature_for(path: pathlib.Path) -> str:
    sig = pathlib.Path(str(path) + ".sig")
    if not sig.is_file():
        raise SystemExit(f"missing signature: {sig.name}")
    return sig.read_text(encoding="utf-8").strip()


def release_notes(tag: str) -> str:
    notes = ROOT / "scripts" / "release-notes.py"
    env = os.environ.copy()
    env["PYTHONIOENCODING"] = "utf-8"
    env["PYTHONUTF8"] = "1"
    result = subprocess.run(
        [sys.executable, str(notes), tag],
        check=True,
        capture_output=True,
        encoding="utf-8",
        cwd=ROOT,
        env=env,
    )
    return result.stdout.strip()


def main() -> int:
    artifacts = pathlib.Path(sys.argv[2]) if len(sys.argv) == 3 else ROOT / "dist-artifacts"
    if len(sys.argv) not in (2, 3):
        print("usage: scripts/make-update-manifest.py v0.1.4 [dist-artifacts]", file=sys.stderr)
        return 1
    if not artifacts.is_dir():
        print(f"missing artifacts directory: {artifacts}", file=sys.stderr)
        return 1

    version = version_from_args()
    tag = f"v{version}"
    platforms = {
        "windows-x86_64": find_one(artifacts, [f"LinkDir_{version}_x64-setup.exe", "*-setup.exe"]),
        "linux-x86_64": find_one(artifacts, [f"LinkDir_{version}_amd64.AppImage", "*.AppImage"]),
        "darwin-aarch64": find_one(
            artifacts,
            [f"LinkDir_{version}_aarch64.app.tar.gz", "*aarch64*.app.tar.gz"],
        ),
        "darwin-x86_64": find_one(
            artifacts,
            [f"LinkDir_{version}_x64.app.tar.gz", "*x64.app.tar.gz", "*x86_64*.app.tar.gz"],
        ),
    }

    latest = {
        "version": version,
        "notes": release_notes(tag),
        "pub_date": datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z"),
        "platforms": {},
    }
    for key, path in platforms.items():
        latest["platforms"][key] = {
            "signature": signature_for(path),
            "url": f"{DOWNLOAD_PREFIX}/{tag}/{path.name}",
        }

    (artifacts / "latest.json").write_text(
        json.dumps(latest, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )

    lines = []
    for path in sorted(artifacts.iterdir()):
        if not path.is_file() or path.name in {"SHA256SUMS", "latest.json"}:
            continue
        lines.append(f"{sha256_file(path)}  {path.name}")
    (artifacts / "SHA256SUMS").write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"wrote {artifacts / 'latest.json'} and {artifacts / 'SHA256SUMS'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
