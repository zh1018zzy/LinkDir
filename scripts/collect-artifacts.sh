#!/usr/bin/env bash
# 把命令行程序和桌面安装包收集到 dist-artifacts，供 GitHub Actions 上传。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/dist-artifacts"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
PROFILE_DIR="$TARGET_DIR/release"
PLATFORM="${ARTIFACT_PLATFORM:-unknown}"
# 用 bash 读版本号。Windows Git Bash 的 /d/... 路径交给 Windows 版 Python 时会被当成 UNC 路径而读失败。
VERSION="$(awk -F '"' '/^version = "/ { print $2; exit }' "$ROOT/Cargo.toml")"
if [[ -z "${VERSION}" ]]; then
  echo "missing version in Cargo.toml" >&2
  exit 1
fi

if [[ -n "${ARTIFACT_TARGET:-}" ]]; then
  PROFILE_DIR="$TARGET_DIR/${ARTIFACT_TARGET}/release"
fi

rm -rf "$OUT"
mkdir -p "$OUT"

copy_cli() {
  local src="$1"
  local dest="$2"
  if [[ -f "$src" ]]; then
    cp "$src" "$OUT/$dest"
  else
    echo "missing CLI binary: $src" >&2
    exit 1
  fi
}

copy_glob() {
  local pattern="$1"
  shopt -s nullglob
  local files=( $pattern )
  shopt -u nullglob
  if (( ${#files[@]} == 0 )); then
    echo "missing bundle files: $pattern" >&2
    exit 1
  fi
  cp "${files[@]}" "$OUT/"
}

copy_one_as() {
  local pattern="$1"
  local dest="$2"
  shopt -s nullglob
  local files=( $pattern )
  shopt -u nullglob
  if (( ${#files[@]} != 1 )); then
    echo "expected one file for $pattern, found ${#files[@]}" >&2
    exit 1
  fi
  cp "${files[0]}" "$OUT/$dest"
}

case "$PLATFORM" in
  windows-x86_64)
    copy_cli "$PROFILE_DIR/linkdir.exe" "linkdir-windows-x86_64.exe"
    copy_glob "$PROFILE_DIR/bundle/nsis/*.exe"
    copy_glob "$PROFILE_DIR/bundle/nsis/*.exe.sig"
    ;;
  linux-x86_64)
    copy_cli "$PROFILE_DIR/linkdir" "linkdir-linux-x86_64"
    copy_glob "$PROFILE_DIR/bundle/deb/*.deb"
    copy_glob "$PROFILE_DIR/bundle/rpm/*.rpm"
    copy_glob "$PROFILE_DIR/bundle/appimage/*.AppImage"
    copy_glob "$PROFILE_DIR/bundle/appimage/*.AppImage.sig"
    ;;
  macos-aarch64)
    copy_cli "$PROFILE_DIR/linkdir" "linkdir-macos-aarch64"
    copy_glob "$PROFILE_DIR/bundle/dmg/*.dmg"
    copy_one_as "$PROFILE_DIR/bundle/macos/*.app.tar.gz" "LinkDir_${VERSION}_aarch64.app.tar.gz"
    copy_one_as "$PROFILE_DIR/bundle/macos/*.app.tar.gz.sig" "LinkDir_${VERSION}_aarch64.app.tar.gz.sig"
    ;;
  macos-x86_64)
    copy_cli "$PROFILE_DIR/linkdir" "linkdir-macos-x86_64"
    copy_glob "$PROFILE_DIR/bundle/dmg/*.dmg"
    copy_one_as "$PROFILE_DIR/bundle/macos/*.app.tar.gz" "LinkDir_${VERSION}_x64.app.tar.gz"
    copy_one_as "$PROFILE_DIR/bundle/macos/*.app.tar.gz.sig" "LinkDir_${VERSION}_x64.app.tar.gz.sig"
    ;;
  *)
    echo "unknown ARTIFACT_PLATFORM: $PLATFORM" >&2
    exit 1
    ;;
esac

ls -la "$OUT"
