#!/usr/bin/env bash
# 把命令行程序和桌面安装包收集到 dist-artifacts，供 GitHub Actions 上传。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/dist-artifacts"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
PROFILE_DIR="$TARGET_DIR/release"
PLATFORM="${ARTIFACT_PLATFORM:-unknown}"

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

case "$PLATFORM" in
  windows-x86_64)
    copy_cli "$PROFILE_DIR/linkdisk.exe" "linkdisk-windows-x86_64.exe"
    copy_glob "$PROFILE_DIR/bundle/nsis/*.exe"
    ;;
  linux-x86_64)
    copy_cli "$PROFILE_DIR/linkdisk" "linkdisk-linux-x86_64"
    copy_glob "$PROFILE_DIR/bundle/deb/*.deb"
    copy_glob "$PROFILE_DIR/bundle/appimage/*.AppImage"
    ;;
  macos-aarch64)
    copy_cli "$PROFILE_DIR/linkdisk" "linkdisk-macos-aarch64"
    copy_glob "$PROFILE_DIR/bundle/dmg/*.dmg"
    ;;
  macos-x86_64)
    copy_cli "$PROFILE_DIR/linkdisk" "linkdisk-macos-x86_64"
    copy_glob "$PROFILE_DIR/bundle/dmg/*.dmg"
    ;;
  *)
    echo "unknown ARTIFACT_PLATFORM: $PLATFORM" >&2
    exit 1
    ;;
esac

ls -la "$OUT"
