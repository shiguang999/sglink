# 交叉编译 SgLink Rust 核心为 Windows DLL（mingw-w64），用于在 macOS/Linux 上产出 sglink_ffi.dll
# 注意：只能编译 Rust 核心；C++ 桌面客户端需要 MSVC + Windows SDK，必须在 Windows 上构建。
FROM rust:1.100.1-bookworm

RUN apt-get update && apt-get install -y --no-install-recommends \
      gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64 binutils-mingw-w64-x86-64 \
    && rm -rf /var/lib/apt/lists/*

# 仓库 rust-toolchain.toml 固定 1.100.1；镜像基础版本与其一致，target 直接可用
RUN rustup target add x86_64-pc-windows-gnu

# 让 sglink-transport（含 tokio/quinn）也只在 unix 平台编译
WORKDIR /src
ENV CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc \
    CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++ \
    AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar \
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc

CMD ["bash", "-c", "rustup target add x86_64-pc-windows-gnu >/dev/null 2>&1 || true; /usr/local/cargo/bin/cargo build --release -p sglink-ffi --target x86_64-pc-windows-gnu"]
