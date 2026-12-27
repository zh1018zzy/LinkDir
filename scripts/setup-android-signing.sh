#!/usr/bin/env bash
# 在 tauri android init 之后写入发布签名，供 Release 打出正式 APK。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ANDROID="$ROOT/apps/desktop/src-tauri/gen/android"
GRADLE="$ANDROID/app/build.gradle.kts"
KEYSTORE="${ANDROID_KEYSTORE_PATH:-${RUNNER_TEMP:-/tmp}/linkdisk-android-release.jks}"

if [[ ! -d "$ANDROID/app" ]]; then
  echo "Android project is missing: $ANDROID" >&2
  exit 1
fi
if [[ ! -f "$GRADLE" ]]; then
  echo "Android Gradle file is missing: $GRADLE" >&2
  exit 1
fi
if [[ -z "${ANDROID_KEY_ALIAS:-}" || -z "${ANDROID_KEY_PASSWORD:-}" ]]; then
  echo "ANDROID_KEY_ALIAS and ANDROID_KEY_PASSWORD are required" >&2
  exit 1
fi

if [[ -n "${ANDROID_KEY_BASE64:-}" ]]; then
  printf '%s' "$ANDROID_KEY_BASE64" | base64 --decode > "$KEYSTORE"
elif [[ ! -f "$KEYSTORE" ]]; then
  echo "Android release keystore is missing" >&2
  exit 1
fi
chmod 600 "$KEYSTORE"

STORE_PASSWORD="${ANDROID_KEYSTORE_PASSWORD:-$ANDROID_KEY_PASSWORD}"
cat > "$ANDROID/keystore.properties" <<EOF
keyAlias=${ANDROID_KEY_ALIAS}
password=${ANDROID_KEY_PASSWORD}
storePassword=${STORE_PASSWORD}
storeFile=${KEYSTORE}
EOF

python3 - "$GRADLE" <<'PY'
import pathlib, sys

path = pathlib.Path(sys.argv[1])
text = path.read_text(encoding="utf-8")
if "import java.io.FileInputStream" not in text:
    text = "import java.io.FileInputStream\n" + text
if "import java.util.Properties" not in text:
    text = "import java.util.Properties\n" + text

signing = '''
    signingConfigs {
        create("release") {
            val keystorePropertiesFile = rootProject.file("keystore.properties")
            val keystoreProperties = Properties()
            if (keystorePropertiesFile.exists()) {
                keystoreProperties.load(FileInputStream(keystorePropertiesFile))
            }
            keyAlias = keystoreProperties["keyAlias"] as String
            keyPassword = keystoreProperties["password"] as String
            storeFile = file(keystoreProperties["storeFile"] as String)
            storePassword = (keystoreProperties["storePassword"] ?: keystoreProperties["password"]) as String
        }
    }
'''

if 'create("release")' not in text or "signingConfigs" not in text:
    needle = "    buildTypes {"
    if needle not in text:
        raise SystemExit("buildTypes block not found in app/build.gradle.kts")
    text = text.replace(needle, signing + "\n" + needle, 1)

release_marker = 'getByName("release") {'
start = text.find(release_marker)
if start == -1:
    raise SystemExit("release build type not found in app/build.gradle.kts")
insert_at = start + len(release_marker)
if "signingConfig = signingConfigs.getByName(\"release\")" not in text[start:start + 400]:
    text = text[:insert_at] + '\n            signingConfig = signingConfigs.getByName("release")' + text[insert_at:]

path.write_text(text, encoding="utf-8")
PY

echo "configured Android release signing"
