#!/bin/bash
# Provision only the dedicated Ubuntu-kuvo-build distro, not another WSL installation. Run as its root,
# from Windows (build.ps1), as the distro itself was set up: its build user has no sudo.
set -euo pipefail
[[ "$(id -u)" == 0 && "$(dpkg --print-architecture)" == amd64 && "${WSL_DISTRO_NAME:-}" == Ubuntu-kuvo-build ]] || {
    echo 'ARM64 provisioning is for the Ubuntu-kuvo-build distro, as root.' >&2
    exit 1
}
. /etc/os-release
[[ "$ID" == ubuntu && "$VERSION_CODENAME" == jammy ]] || {
    echo 'ARM64 provisioning expects the Ubuntu 22.04 build distro.' >&2
    exit 1
}
# (None that takes the x64 one's place, which the x64 build uses: apt is told to remove nothing.)
packages=(
    gcc-aarch64-linux-gnu g++-aarch64-linux-gnu binutils-aarch64-linux-gnu
    pkg-config qemu-user
    libc6-dev:arm64 libfontconfig1-dev:arm64 libfreetype6-dev:arm64
    libx11-dev:arm64 libx11-xcb-dev:arm64 libxcb1-dev:arm64
    libxcb-render0-dev:arm64 libxcb-shape0-dev:arm64 libxcb-xfixes0-dev:arm64
    libxcb-randr0-dev:arm64 libxcb-xkb-dev:arm64 libxcb-sync-dev:arm64
    libxcb-present-dev:arm64 libxcb-composite0-dev:arm64 libxcb-shm0-dev:arm64
    libxcb-icccm4-dev:arm64 libxcb-image0-dev:arm64 libxcb-keysyms1-dev:arm64
    libxcb-util-dev:arm64 libxcb-cursor-dev:arm64
    libxkbcommon-dev:arm64 libxkbcommon-x11-dev:arm64 libwayland-dev:arm64
    libvulkan-dev:arm64 libegl1-mesa-dev:arm64 libgl1-mesa-dev:arm64
    libasound2-dev:arm64 libdbus-1-dev:arm64
)
missing=()
for package in "${packages[@]}"; do
    if [[ "$(dpkg-query -W -f='${Status}' "$package" 2>/dev/null || true)" != 'install ok installed' ]]; then
        missing+=("$package")
    fi
done
(("${#missing[@]}" > 0)) || exit 0
# Ubuntu's amd64 archive and ARM64 ports are separate mirrors. Use a dedicated
# sources file for these commands, leaving the distro's ordinary sources untouched.
sources=$(mktemp)
trap 'rm -f -- "$sources"' EXIT
chmod 644 "$sources"
cat > "$sources" <<'SOURCES'
deb [arch=amd64] http://archive.ubuntu.com/ubuntu jammy main universe
deb [arch=amd64] http://archive.ubuntu.com/ubuntu jammy-updates main universe
deb [arch=amd64] http://security.ubuntu.com/ubuntu jammy-security main universe
deb [arch=arm64] http://ports.ubuntu.com/ubuntu-ports jammy main universe
deb [arch=arm64] http://ports.ubuntu.com/ubuntu-ports jammy-updates main universe
deb [arch=arm64] http://ports.ubuntu.com/ubuntu-ports jammy-security main universe
SOURCES
dpkg --add-architecture arm64
export DEBIAN_FRONTEND=noninteractive
apt_options=(-o "Dir::Etc::sourcelist=$sources" -o Dir::Etc::sourceparts=- -o APT::Get::List-Cleanup=0)
apt-get "${apt_options[@]}" update
apt-get "${apt_options[@]}" install -y --no-remove --no-install-recommends "${packages[@]}"
