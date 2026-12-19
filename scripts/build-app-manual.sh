#!/usr/bin/env bash
# 在未安装 Xcode 时，用 Command Line Tools 的 swiftc 手工打包 Ferry.app。
# 装好 Xcode 之后改用 xcodebuild（见 README），这个脚本只作为无 Xcode 时的兜底。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
G="$ROOT/app/Generated"
BUILD="$ROOT/build/manual"
APP="$BUILD/Ferry.app"
CONFIG="${1:-debug}"

"$ROOT/scripts/build-rust.sh"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleExecutable</key><string>Ferry</string>
    <key>CFBundleIdentifier</key><string>dev.ferry.app</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>Ferry</string>
    <key>CFBundleDisplayName</key><string>Ferry</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST

printf 'APPL????' > "$APP/Contents/PkgInfo"

SWIFT_FILES=()
while IFS= read -r -d '' f; do SWIFT_FILES+=("$f"); done < <(find "$ROOT/app/Ferry" -name '*.swift' -print0)

OPT=(-Onone -g)
if [ "$CONFIG" = "release" ]; then OPT=(-O); fi

xcrun swiftc \
    -swift-version 5 \
    -target "$(uname -m)-apple-macos14.0" \
    "${OPT[@]}" \
    -I "$G" \
    -Xcc -fmodule-map-file="$G/fm_ffiFFI.modulemap" \
    -L "$G" -lfm_ffi \
    -framework SwiftUI -framework AppKit \
    "${SWIFT_FILES[@]}" "$G/fm_ffi.swift" \
    -o "$APP/Contents/MacOS/Ferry"

codesign --force --sign - --timestamp=none "$APP" >/dev/null
echo "==> 已生成 $APP"
