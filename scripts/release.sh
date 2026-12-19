#!/usr/bin/env bash
# Ferry 发布脚本：Release 构建 → 签名 → 打包 DMG。
#
# 默认走临时签名（ad-hoc），不需要开发者账号：
#   ./scripts/release.sh
#
# 以后拿到 Developer ID 证书与公证凭据，设好环境变量即可切换成正式签名 + 公证：
#   DEVELOPER_ID="Developer ID Application: Your Name (TEAMID)" \
#   NOTARY_PROFILE="ferry-notary" \
#   ./scripts/release.sh
#
# 两个变量都从环境读取，不写进仓库。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILD="$ROOT/build/release"
APP="$BUILD/Ferry.app"
DMG="$ROOT/build/Ferry.dmg"
SCHEME="Ferry"
PROJECT="$ROOT/app/Ferry.xcodeproj"

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

DEVELOPER_ID="${DEVELOPER_ID:-}"
NOTARY_PROFILE="${NOTARY_PROFILE:-}"

echo "==> 清理旧产物"
rm -rf "$BUILD"
mkdir -p "$BUILD"

echo "==> Release 构建"
xcodebuild -project "$PROJECT" -scheme "$SCHEME" -configuration Release \
    -derivedDataPath "$ROOT/build/DerivedData" \
    build

SRC_APP="$ROOT/build/DerivedData/Build/Products/Release/Ferry.app"
if [ ! -d "$SRC_APP" ]; then
    echo "找不到构建产物：$SRC_APP" >&2
    exit 1
fi
cp -R "$SRC_APP" "$APP"

# ---- 签名 ----------------------------------------------------------------
# 现在的默认分支：临时签名（ad-hoc）。用户首次打开需要手动放行，见 README。
# 换成正式发布时，把 DEVELOPER_ID 与 NOTARY_PROFILE 设上，下面第二段会自动生效。
if [ -n "$DEVELOPER_ID" ]; then
    echo "==> Developer ID 签名：$DEVELOPER_ID"
    codesign --force --deep --options runtime --timestamp \
        --sign "$DEVELOPER_ID" "$APP"
    codesign --verify --deep --strict --verbose=2 "$APP"

    if [ -n "$NOTARY_PROFILE" ]; then
        echo "==> 公证（notarytool）"
        ZIP="$ROOT/build/Ferry-notarize.zip"
        ditto -c -k --keepParent "$APP" "$ZIP"
        xcrun notarytool submit "$ZIP" --keychain-profile "$NOTARY_PROFILE" --wait
        xcrun stapler staple "$APP"
        xcrun stapler validate "$APP"
        rm -f "$ZIP"
    else
        echo "==> 未设置 NOTARY_PROFILE，跳过公证"
    fi
else
    echo "==> 临时签名（ad-hoc）"
    # --deep 让内嵌的静态库与资源一起签；-s - 表示 ad-hoc。
    codesign --force --deep --options runtime -s - "$APP"
    codesign --verify --deep --strict --verbose=2 "$APP"
fi

echo "==> 签名信息"
codesign -dv --verbose=4 "$APP" 2>&1 | grep -E "Identifier|Signature|TeamIdentifier|flags" || true

# ---- 打包 DMG ------------------------------------------------------------
echo "==> 打包 DMG"
STAGE="$ROOT/build/dmg-stage"
rm -rf "$STAGE"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"

rm -f "$DMG"
hdiutil create -volname "Ferry" -srcfolder "$STAGE" -ov -format UDZO "$DMG"
rm -rf "$STAGE"

echo "==> 完成"
ls -lh "$DMG"
echo
echo "把 $DMG 拷到别的 Mac，按 README「首次打开」一节操作。"
