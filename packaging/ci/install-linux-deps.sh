#!/bin/sh
# Build and test dependencies on Debian/Ubuntu (CI runners and containers;
# also fine for a developer machine). Run as root or with sudo available.
set -eu
SUDO=""
[ "$(id -u)" -eq 0 ] || SUDO="sudo"
export DEBIAN_FRONTEND=noninteractive
$SUDO apt-get update -q
$SUDO apt-get install -y -q --no-install-recommends \
    ca-certificates curl git xz-utils zstd python3 python3-venv \
    build-essential cmake ninja-build pkg-config \
    clang libclang-dev \
    libgtk-4-dev qt6-base-dev \
    dpkg-dev fakeroot lintian file \
    xvfb xauth
