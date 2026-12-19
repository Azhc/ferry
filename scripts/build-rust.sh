#!/usr/bin/env bash
# 编译 Rust 通用静态库并生成 UniFFI Swift 绑定，输出到 app/Generated/。
# 由 Xcode 的 Run Script 构建阶段调用，也可以手动执行。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CORE="$ROOT/core"
OUT="$ROOT/app/Generated"

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

# 与 Xcode 工程里的 MACOSX_DEPLOYMENT_TARGET 保持一致。
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"

# Debug 构建只编本机架构（省一半时间）；Release 与发布脚本编通用库。
if [ "${FERRY_BUILD_MODE:-release}" = "debug" ]; then
    case "$(uname -m)" in
        arm64) TARGETS=(aarch64-apple-darwin) ;;
        x86_64) TARGETS=(x86_64-apple-darwin) ;;
        *) TARGETS=(aarch64-apple-darwin) ;;
    esac
    PROFILE_FLAG=""
    PROFILE_DIR="debug"
else
    TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)
    PROFILE_FLAG="--release"
    PROFILE_DIR="release"
fi
LIBS=()

for target in "${TARGETS[@]}"; do
    echo "==> cargo build fm-ffi ($target, $PROFILE_DIR)"
    cargo build --manifest-path "$CORE/Cargo.toml" \
        $PROFILE_FLAG --lib -p fm-ffi --target "$target"
    LIBS+=("$CORE/target/$target/$PROFILE_DIR/libfm_ffi.a")
done

mkdir -p "$OUT"

echo "==> lipo: 合成通用静态库"
lipo -create "${LIBS[@]}" -output "$OUT/libfm_ffi.a"

echo "==> 构建 uniffi-bindgen"
cargo build --manifest-path "$CORE/Cargo.toml" \
    $PROFILE_FLAG --bin uniffi-bindgen -p fm-ffi --features uniffi/cli

echo "==> 生成 Swift 绑定"
# library 模式下 uniffi-bindgen 会调用 cargo metadata，必须在 workspace 目录内执行。
(cd "$CORE" && "$CORE/target/release/uniffi-bindgen" generate \
    --library "$OUT/libfm_ffi.a" \
    --language swift \
    --out-dir "$OUT")

echo "==> 完成：$OUT"
ls -la "$OUT"
