#!/usr/bin/env bash
# 编译 Rust 通用静态库并生成 UniFFI Swift 绑定，输出到 app/Generated/。
# 由 Xcode 的 Run Script 构建阶段调用，也可以手动执行。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CORE="$ROOT/core"
OUT="$ROOT/app/Generated"

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)
LIBS=()

for target in "${TARGETS[@]}"; do
    echo "==> cargo build fm-ffi ($target, release)"
    cargo build --manifest-path "$CORE/Cargo.toml" \
        --release --lib -p fm-ffi --target "$target"
    LIBS+=("$CORE/target/$target/release/libfm_ffi.a")
done

mkdir -p "$OUT"

echo "==> lipo: 合成通用静态库"
lipo -create "${LIBS[@]}" -output "$OUT/libfm_ffi.a"

echo "==> 构建 uniffi-bindgen"
cargo build --manifest-path "$CORE/Cargo.toml" \
    --release --bin uniffi-bindgen -p fm-ffi --features uniffi/cli

echo "==> 生成 Swift 绑定"
# library 模式下 uniffi-bindgen 会调用 cargo metadata，必须在 workspace 目录内执行。
(cd "$CORE" && "$CORE/target/release/uniffi-bindgen" generate \
    --library "$OUT/libfm_ffi.a" \
    --language swift \
    --out-dir "$OUT")

echo "==> 完成：$OUT"
ls -la "$OUT"
