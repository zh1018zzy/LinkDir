#!/usr/bin/env bash
# 在 tauri android/ios init 之后，把系统文件入口接进生成的工程。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MOBILE="$ROOT/apps/desktop/src-tauri/mobile"
ANDROID="$ROOT/apps/desktop/src-tauri/gen/android"
IOS="$ROOT/apps/desktop/src-tauri/gen/apple"

if [[ -d "$ANDROID/app/src/main" ]]; then
  ANDROID_ICONS="$ROOT/apps/desktop/src-tauri/icons/android"
  if [[ -d "$ANDROID_ICONS" ]]; then
    mkdir -p "$ANDROID/app/src/main/res"
    cp -R "$ANDROID_ICONS/." "$ANDROID/app/src/main/res/"
    echo "applied Android launcher icons"
  fi
  DEST="$ANDROID/app/src/main/java/app/linkdir/desktop"
  mkdir -p "$DEST"
  cp "$MOBILE/android/"*.kt "$DEST/"
  # 正式包默认开启 minify。Rust 按名字调用 LinkDirHost，必须留下这些类和方法。
  cp "$MOBILE/android/proguard-linkdir.pro" "$ANDROID/app/proguard-linkdir.pro"
  echo "applied Android JNI keep rules"
  MANIFEST="$ANDROID/app/src/main/AndroidManifest.xml"
  python3 - "$MANIFEST" <<'PY'
import pathlib, sys
path = pathlib.Path(sys.argv[1])
text = path.read_text(encoding="utf-8")
permissions = [
    "android.permission.INTERNET",
    "android.permission.ACCESS_NETWORK_STATE",
    "android.permission.ACCESS_WIFI_STATE",
    "android.permission.FOREGROUND_SERVICE",
    "android.permission.FOREGROUND_SERVICE_DATA_SYNC",
    "android.permission.POST_NOTIFICATIONS",
    "android.permission.MANAGE_EXTERNAL_STORAGE",
    "android.permission.READ_EXTERNAL_STORAGE",
    "android.permission.WRITE_EXTERNAL_STORAGE",
    "android.permission.WAKE_LOCK",
    "android.permission.REQUEST_INSTALL_PACKAGES",
]
for permission in permissions:
    needle = f'android:name="{permission}"'
    if needle not in text:
        text = text.replace(
            "<application",
            f'    <uses-permission android:name="{permission}" />\n    <application',
            1,
        )
if "LinkDirDocumentsProvider" not in text:
    provider = """
        <provider
            android:name=".LinkDirDocumentsProvider"
            android:authorities="app.linkdir.desktop.documents"
            android:exported="true"
            android:grantUriPermissions="true"
            android:permission="android.permission.MANAGE_DOCUMENTS">
            <intent-filter>
                <action android:name="android.content.action.DOCUMENTS_PROVIDER" />
            </intent-filter>
        </provider>
"""
    text = text.replace("</application>", provider + "\n    </application>", 1)
if "LinkDirOpenProvider" not in text:
    opener = """
        <provider
            android:name=".LinkDirOpenProvider"
            android:authorities="app.linkdir.desktop.open"
            android:exported="false"
            android:grantUriPermissions="true" />
"""
    text = text.replace("</application>", opener + "\n    </application>", 1)
if "<queries>" not in text:
    queries = """
    <queries>
        <intent>
            <action android:name="android.intent.action.VIEW" />
            <data android:mimeType="*/*" />
        </intent>
        <intent>
            <action android:name="android.intent.action.VIEW" />
            <data android:mimeType="application/vnd.android.package-archive" />
        </intent>
    </queries>
"""
    text = text.replace("<application", queries + "\n    <application", 1)
elif "application/vnd.android.package-archive" not in text:
    text = text.replace(
        "</queries>",
        """        <intent>
            <action android:name="android.intent.action.VIEW" />
            <data android:mimeType="application/vnd.android.package-archive" />
        </intent>
    </queries>""",
        1,
    )
if "LinkDirShareService" not in text:
    service = """
        <service
            android:name=".LinkDirShareService"
            android:exported="false"
            android:foregroundServiceType="dataSync"
            android:stopWithTask="false" />
        <activity
            android:name=".LinkDirFolderPickerActivity"
            android:exported="false"
            android:theme="@android:style/Theme.Translucent.NoTitleBar" />
        <activity
            android:name=".LinkDirPermissionActivity"
            android:exported="false"
            android:theme="@android:style/Theme.Translucent.NoTitleBar" />
"""
    text = text.replace("</application>", service + "\n    </application>", 1)
if 'android:name=".LinkDirApp"' not in text:
    text = text.replace("<application", '<application\n        android:name=".LinkDirApp"', 1)
if "android:requestLegacyExternalStorage" not in text:
    text = text.replace("<application", '<application\n        android:requestLegacyExternalStorage="true"', 1)
path.write_text(text, encoding="utf-8")
PY
  echo "applied Android DocumentsProvider"
fi

if [[ -d "$IOS" ]]; then
  IOS_ICONS="$ROOT/apps/desktop/src-tauri/icons/ios"
  IOS_SET="$IOS/Assets.xcassets/AppIcon.appiconset"
  if [[ -d "$IOS_ICONS" && -d "$IOS_SET" ]]; then
    cp "$IOS_ICONS/"*.png "$IOS_SET/"
    echo "applied iOS app icons"
  fi
  DEST="$IOS/LinkDirFileProvider"
  mkdir -p "$DEST"
  cp "$MOBILE/ios/LinkDirFileProvider.swift" "$DEST/"
  cp "$MOBILE/ios/Info.plist" "$DEST/"
  python3 - "$IOS" <<'PY'
import pathlib, sys
root = pathlib.Path(sys.argv[1])
group = "group.app.linkdir.desktop"
entitlements = f"""<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.application-groups</key>
  <array>
    <string>{group}</string>
  </array>
</dict>
</plist>
"""
(root / "LinkDirFileProvider" / "LinkDirFileProvider.entitlements").write_text(entitlements, encoding="utf-8")
for path in root.rglob("*.entitlements"):
    text = path.read_text(encoding="utf-8")
    if group in text:
        continue
    if "</dict>" in text:
        insert = f"""  <key>com.apple.security.application-groups</key>
  <array>
    <string>{group}</string>
  </array>
"""
        path.write_text(text.replace("</dict>", insert + "</dict>", 1), encoding="utf-8")

project = root / "project.yml"
if project.exists():
    text = project.read_text(encoding="utf-8")
    if "LinkDirFileProvider:" not in text:
        text += """
  LinkDirFileProvider:
    type: app-extension
    platform: iOS
    sources:
      - path: LinkDirFileProvider
    info:
      path: LinkDirFileProvider/Info.plist
    entitlements:
      path: LinkDirFileProvider/LinkDirFileProvider.entitlements
    settings:
      base:
        PRODUCT_BUNDLE_IDENTIFIER: app.linkdir.desktop.fileprovider
        PRODUCT_NAME: LinkDirFileProvider
        IPHONEOS_DEPLOYMENT_TARGET: "16.0"
        INFOPLIST_FILE: LinkDirFileProvider/Info.plist
        CODE_SIGN_ENTITLEMENTS: LinkDirFileProvider/LinkDirFileProvider.entitlements
        LD_RUNPATH_SEARCH_PATHS: "$(inherited) @executable_path/Frameworks @executable_path/../../Frameworks"
        LIBRARY_SEARCH_PATHS:
          - $(inherited)
          - $(PROJECT_DIR)/Externals/arm64/$(CONFIGURATION)
          - $(PROJECT_DIR)/Externals/x86_64/$(CONFIGURATION)
    dependencies:
      - sdk: FileProvider.framework
      - sdk: UniformTypeIdentifiers.framework
      - sdk: SystemConfiguration.framework
      - sdk: Network.framework
      - sdk: Security.framework
      - sdk: libresolv.tbd
      - framework: liblinkdir_mobile.a
        embed: false
"""
        # 把扩展嵌进主应用。
        marker = "_iOS:\n"
        start = text.find(marker)
        needle = "    dependencies:\n"
        index = text.find(needle, start if start != -1 else 0)
        if index != -1 and "target: LinkDirFileProvider" not in text:
            insert_at = index + len(needle)
            text = text[:insert_at] + "      - target: LinkDirFileProvider\n        embed: true\n" + text[insert_at:]
        # 主应用最终链接 libapp.a 时，Xcode 不会自动带上 Rust 依赖需要的系统库。
        start = text.find(marker)
        index = text.find(needle, start if start != -1 else 0)
        if index != -1:
            insert_at = index + len(needle)
            existing = []
            pos = insert_at
            while pos < len(text):
                nl = text.find("\n", pos)
                line = text[pos:] if nl == -1 else text[pos : nl + 1]
                if line.startswith("      ") or line.startswith("        "):
                    existing.append(line)
                    pos = len(text) if nl == -1 else nl + 1
                    continue
                break
            block = "".join(existing)
            extra = ""
            for sdk in (
                "FileProvider.framework",
                "SystemConfiguration.framework",
                "Network.framework",
                "Security.framework",
                "libresolv.tbd",
            ):
                if sdk not in block:
                    extra += f"      - sdk: {sdk}\n"
            text = text[:insert_at] + extra + text[insert_at:]
        text = __import__("re").sub(
            r"(deploymentTarget:\s*\n\s*iOS:\s*)[0-9.]+",
            r"\g<1>16.0",
            text,
            count=1,
        )
        project.write_text(text, encoding="utf-8")
PY
  MOBILE_LIB="$ROOT/target/aarch64-apple-ios/release/liblinkdir_mobile.a"
  if [[ -f "$MOBILE_LIB" ]]; then
    for CONFIG in debug release; do
      mkdir -p "$IOS/Externals/arm64/$CONFIG"
      cp "$MOBILE_LIB" "$IOS/Externals/arm64/$CONFIG/liblinkdir_mobile.a"
    done
  fi
  if command -v xcodegen >/dev/null 2>&1 && [[ -f "$IOS/project.yml" ]]; then
    (cd "$IOS" && xcodegen generate)
  fi
  echo "applied iOS File Provider"
fi
