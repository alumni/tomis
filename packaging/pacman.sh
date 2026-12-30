#!/usr/bin/env bash
# Makes the Arch Linux package from what package.sh built, and puts it in
# dist/. Needs makepkg, which refuses to run as root.
set -euo pipefail
cd "$(dirname "$0")"
root=$(cd .. && pwd)

mkdir -p "$root/dist" "$root/target/pacman"
export BUILDDIR=$root/target/pacman
export PKGDEST=$root/dist
export PKGEXT=.pkg.tar.zst
# Nothing is compiled, so what the app needs to run needn't be installed here.
makepkg --force --nodeps
