#!/usr/bin/env bash
# Installs what building on Debian or Ubuntu needs, plus any packages named.
set -euo pipefail
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  clang libfontconfig-dev libwayland-dev libx11-xcb-dev \
  libxkbcommon-x11-dev pkg-config "$@"
