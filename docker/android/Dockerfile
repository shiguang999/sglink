# SgLink Android APK 构建镜像（Linux 容器内完成 Rust+JNI+APK）
#
# 用途：在 macOS/Linux 上用 Docker 构建 apps/android-shell 的精简壳 APK（arm64-v8a + x86_64）
# 注意：全量 CrossDesk App（client/apps/android）用 Gradle+AGP，另见 docs/全平台构建方案.md
FROM ubuntu:22.04

ARG DEBIAN_FRONTEND=noninteractive
ENV ANDROID_HOME=/opt/android-sdk \
    ANDROID_SDK_ROOT=/opt/android-sdk \
    JAVA_HOME=/usr/lib/jvm/java-17-openjdk-amd64 \
    CARGO_HOME=/opt/cargo \
    RUSTUP_HOME=/opt/rustup \
    PATH=/opt/cargo/bin:/opt/android-sdk/cmdline-tools/latest/bin:/opt/android-sdk/platform-tools:$PATH

RUN apt-get update && apt-get install -y --no-install-recommends \
      curl ca-certificates unzip zip openjdk-17-jdk-headless build-essential \
      clang cmake pkg-config git python3 \
    && rm -rf /var/lib/apt/lists/*

# Rust
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
    && rustup target add aarch64-linux-android x86_64-linux-android

# Android command-line tools + SDK/NDK
ARG CMDTOOLS_URL=https://dl.google.com/android/repository/commandlinetools-linux-13114758_latest.zip
RUN mkdir -p "$ANDROID_HOME/cmdline-tools" && cd /tmp \
    && curl -sSL -o cmdtools.zip "$CMDTOOLS_URL" && unzip -q cmdtools.zip -d "$ANDROID_HOME/cmdline-tools" \
    && mv "$ANDROID_HOME/cmdline-tools/cmdline-tools" "$ANDROID_HOME/cmdline-tools/latest" \
    && rm cmdtools.zip \
    && yes | sdkmanager --licenses >/dev/null \
    && sdkmanager "platform-tools" "platforms;android-34" "build-tools;34.0.0" "ndk;26.1.10909125" >/dev/null

WORKDIR /src
