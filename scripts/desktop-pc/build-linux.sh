#!/bin/bash
set -euo pipefail
windows_base=$1 target=$2 commit=$3 clean=$4 version=$5
[[ "$target" == linux-x64 && "$commit" =~ ^[0-9a-f]{40}$ && "$clean" =~ ^[01]$ ]]
[[ "$(id -un)" == kuvo ]]
base="$HOME/.kuvo-code/desktop-build"
mkdir -p "$base"
source="$base/source-$target"
export CARGO_HOME="$base/cargo" RUSTUP_HOME="$base/rustup"
export PATH="$CARGO_HOME/bin:$PATH"
export CARGO_TARGET_DIR="$base/cache-$target" CARGO_PROFILE_RELEASE_STRIP=symbols CARGO_INCREMENTAL=0
export KUVO_APP_VERSION="$version"
[[ "$clean" == 0 ]] || rm -rf -- "$CARGO_TARGET_DIR"
if [[ ! -f "$source/.commit" || $(cat "$source/.commit") != "$commit" ]]; then
    rm -rf -- "$source"
    mkdir -p "$source"
    tar -xzf "$windows_base/source.tar.gz" -C "$source"
    printf '%s\n' "$commit" > "$source/.commit"
fi
cd "$source/gpui"
cargo build --locked --release -p kuvo --bin kuvo --target x86_64-unknown-linux-gnu
cp "$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release/kuvo" "$windows_base/$target-$commit/kuvo"
