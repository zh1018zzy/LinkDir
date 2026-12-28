#!/usr/bin/env bash
# 用固定证书重签 APK。CI 每次都会生成新的 debug 证书，不重签就无法覆盖安装。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APK_DIR="$ROOT/apps/desktop/src-tauri/gen/android/app/build/outputs/apk"
KEYSTORE="${ANDROID_KEYSTORE_PATH:-${RUNNER_TEMP:-/tmp}/linkdisk-android-release.jks}"
STORE_PASSWORD="${ANDROID_KEYSTORE_PASSWORD:-${ANDROID_KEY_PASSWORD:-}}"

if [[ -z "${ANDROID_HOME:-}" ]]; then
  echo "ANDROID_HOME is required" >&2
  exit 1
fi
if [[ -z "${ANDROID_KEY_ALIAS:-}" || -z "${ANDROID_KEY_PASSWORD:-}" ]]; then
  echo "ANDROID_KEY_ALIAS and ANDROID_KEY_PASSWORD are required" >&2
  exit 1
fi
if [[ ! -f "$KEYSTORE" ]]; then
  echo "Android keystore is missing: $KEYSTORE" >&2
  exit 1
fi

BUILD_TOOLS="$(find "$ANDROID_HOME/build-tools" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n 1)"
if [[ -z "$BUILD_TOOLS" || ! -x "$BUILD_TOOLS/apksigner" || ! -x "$BUILD_TOOLS/zipalign" ]]; then
  echo "Android build-tools apksigner/zipalign not found" >&2
  exit 1
fi

mapfile -t APKS < <(find "$APK_DIR" -name "*.apk" | sort)
if [[ ${#APKS[@]} -eq 0 ]]; then
  echo "no APK found under $APK_DIR" >&2
  exit 1
fi

for apk in "${APKS[@]}"; do
  aligned="${apk%.apk}-aligned.apk"
  signed="${apk%.apk}-signed.apk"
  "$BUILD_TOOLS/zipalign" -f -p 4 "$apk" "$aligned"
  "$BUILD_TOOLS/apksigner" sign \
    --ks "$KEYSTORE" \
    --ks-key-alias "$ANDROID_KEY_ALIAS" \
    --ks-pass "pass:${STORE_PASSWORD}" \
    --key-pass "pass:${ANDROID_KEY_PASSWORD}" \
    --out "$signed" \
    "$aligned"
  "$BUILD_TOOLS/apksigner" verify --verbose "$signed"
  mv "$signed" "$apk"
  rm -f "$aligned"
  echo "signed $apk"
done
