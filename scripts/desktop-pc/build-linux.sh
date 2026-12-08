#!/bin/bash
set -euo pipefail
windows_base=$1 target=$2 commit=$3 clean=$4 version=$5
[[ ( "$target" == linux-x64 || "$target" == linux-arm64 ) && "$commit" =~ ^[0-9a-f]{40}$ && "$clean" =~ ^[01]$ ]]
[[ "$(id -un)" == kuvo ]]
base="$HOME/.kuvo-code/desktop-build"
mkdir -p "$base"
source="$base/source-$target"
export CARGO_HOME="$base/cargo" RUSTUP_HOME="$base/rustup"
export PATH="$CARGO_HOME/bin:$PATH"
export CARGO_TARGET_DIR="$base/cache-$target" CARGO_PROFILE_RELEASE_STRIP=symbols CARGO_INCREMENTAL=0
export KUVO_APP_VERSION="$version" GITHUB_SHA="$commit"
[[ "$clean" == 0 ]] || rm -rf -- "$CARGO_TARGET_DIR"
if [[ ! -f "$source/.commit" || $(cat "$source/.commit") != "$commit" ]]; then
    rm -rf -- "$source"
    mkdir -p "$source"
    # (-m: as new as now. With their commit's time, what changed since the last commit built here may be
    # older than that build, and Cargo would keep the old one's.)
    tar -xmzf "$windows_base/source.tar.gz" -C "$source"
    printf '%s\n' "$commit" > "$source/.commit"
fi
cd "$source/gpui"
triple=x86_64-unknown-linux-gnu
if [[ "$target" == linux-arm64 ]]; then
    triple=aarch64-unknown-linux-gnu
    rustup target add "$triple"
    # Only target crates use the ARM compiler and pkg-config search path.
    # Host build scripts and procedural macros still use the native toolchain.
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
    export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
    export CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++
    export AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar
    export PKG_CONFIG_ALLOW_CROSS=1
    export PKG_CONFIG_LIBDIR_aarch64_unknown_linux_gnu=/usr/lib/aarch64-linux-gnu/pkgconfig:/usr/share/pkgconfig
    export PKG_CONFIG_PATH_aarch64_unknown_linux_gnu=
fi
cargo build --locked --release -p kuvo --bin kuvo --target "$triple"
binary="$CARGO_TARGET_DIR/$triple/release/kuvo"
if [[ "$target" == linux-arm64 ]]; then
    # Fail before publishing if the ELF is for the wrong platform or has unresolved
    # shared libraries in the installed Ubuntu ARM64 multiarch environment.
    header=$(LC_ALL=C readelf -h "$binary")
    printf '%s\n' "$header"
    grep -Eq 'Machine: *AArch64' <<< "$header"
    LC_ALL=C readelf -d "$binary"
    qemu-aarch64 /lib/ld-linux-aarch64.so.1 --list "$binary"
fi
cp "$binary" "$windows_base/$target-$commit/kuvo"
