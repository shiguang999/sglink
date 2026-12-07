#!/usr/bin/env bash
# 构建鸿蒙（OpenHarmony）绑定：
#   - libsglink_ffi.so   Rust 核心 C ABI（供 JNI/C++/其他壳）
#   - libsglink_napi.so  NAPI 模块（ArkTS 直接 import）
#
# 依赖：OpenHarmony SDK（7.0-Release 或更新）
#   export OHOS_SDK_NATIVE=/path/to/ohos-sdk/.../native/native
# 产物：bindings/harmony/libs/arm64-v8a/
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
: "${OHOS_SDK_NATIVE:?set OHOS_SDK_NATIVE to the OpenHarmony native SDK dir (contains llvm/ and sysroot/)}"
TARGET="${OHOS_TARGET:-aarch64-unknown-linux-ohos}"
ABI_DIR="${OHOS_ABI_DIR:-arm64-v8a}"
TC="${OHOS_SDK_NATIVE}/llvm/bin"
export PATH="$HOME/.cargo/bin:$PATH"

echo ">> rustup target add ${TARGET}"
rustup target add "${TARGET}" >/dev/null 2>&1 || true

export "CC_$(echo "$TARGET" | tr 'a-z-' 'A-Z_')=$TC/${TARGET}-clang"
export "CXX_$(echo "$TARGET" | tr 'a-z-' 'A-Z_')=$TC/${TARGET}-clang++"
export "AR_$(echo "$TARGET" | tr 'a-z-' 'A-Z_')=$TC/llvm-ar"
export "CARGO_TARGET_$(echo "$TARGET" | tr 'a-z-' 'A-Z_')_LINKER=$TC/${TARGET}-clang"

echo ">> cargo build (ffi + napi)"
cargo build --release -p sglink-ffi -p sglink-napi --target "${TARGET}"

OUT="${ROOT}/bindings/harmony/libs/${ABI_DIR}"
mkdir -p "$OUT"
cp "${ROOT}/target/${TARGET}/release/libsglink_ffi.so" "$OUT/"
cp "${ROOT}/target/${TARGET}/release/libsglink_napi.so" "$OUT/"
echo ">> built:"
ls -lh "$OUT"
echo "提示：ArkTS 侧把 libsglink_napi.so 作为 native 库加载（module name: sglink_napi）"
