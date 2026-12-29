#!/usr/bin/env bash
# Builds Tomis and puts its installers for this system in dist/.
# Needs: cargo install cargo-packager --version 0.11.8 --locked
set -euo pipefail
cd "$(dirname "$0")/.."

case "$(uname -s)" in
  Linux)
    formats=deb,appimage
    # The AppImage tools are AppImages, which can't be mounted everywhere.
    export APPIMAGE_EXTRACT_AND_RUN=1
    # Their own strip can't read newer libraries. Cargo strips the app.
    export NO_STRIP=1
    # The packager downloads this file with permissions that appimagetool then
    # rejects, but it leaves an existing one alone.
    run="${XDG_CACHE_HOME:-$HOME/.cache}/.cargo-packager/AppImage/AppRun-$(uname -m)"
    if [ ! -f "$run" ]; then
      mkdir -p "$(dirname "$run")"
      curl --fail --silent --show-error --location --retry 3 --output "$run.part" \
        "https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/$(basename "$run")"
      mv "$run.part" "$run"
    fi
    chmod 755 "$run"
    ;;
  Darwin) formats=app,dmg ;;
  *) formats=nsis ;;
esac

cargo packager --release -p tomis --formats "$formats"
