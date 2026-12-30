#!/usr/bin/env bash
# Builds Tomis and puts its installers for this system in dist/.
# Needs Python 3 and: cargo install cargo-packager --version 0.11.8 --locked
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

python=$(command -v python3 || command -v python)
"$python" packaging/third-party-licenses.py target/licenses/THIRD-PARTY-LICENSES.txt
cargo packager --release -p tomis --formats "$formats"

# For distributions without a package. It unpacks into ~/.local or /usr/local.
if [ "$(uname -s)" = Linux ]; then
  version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
  name=tomis_${version}_$(uname -m)
  tree=target/tarball/$name
  rm -rf target/tarball
  install -D -m 755 target/release/tomis "$tree/bin/tomis"
  install -D -m 644 packaging/tomis.desktop "$tree/share/applications/tomis.desktop"
  install -D -m 644 packaging/icons/tomis.svg \
    "$tree/share/icons/hicolor/scalable/apps/tomis.svg"
  install -D -m 644 -t "$tree/share/doc/tomis" \
    README.md LICENSE-MIT LICENSE-APACHE target/licenses/THIRD-PARTY-LICENSES.txt
  tar --create --gzip --owner=0 --group=0 --directory target/tarball \
    --file "dist/$name.tar.gz" "$name"

  # Only Arch Linux and its relatives have this. CI uses a container.
  if command -v makepkg > /dev/null; then packaging/pacman.sh; fi
fi
