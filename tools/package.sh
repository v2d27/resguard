#!/usr/bin/env bash
# Builds the files of a release in dist/: the package, its checksum and the installer.
set -euo pipefail
cd "$(dirname "$0")/.."
name="resguard-linux-x86_64.tar.gz"
RESGUARD_VERSION="${RESGUARD_VERSION:-$(git describe --tags --always --dirty)}"
export RESGUARD_VERSION
cargo build --release --locked
rm -rf dist
install -Dm755 "${CARGO_TARGET_DIR:-target}/release/resguard" dist/resguard/resguard
cp --parents ui/icon.svg icons/resguard-icons.ttf packaging/resguard.service packaging/resguard.desktop \
  packaging/gnome-extension/metadata.json packaging/gnome-extension/extension.js LICENSE dist/resguard/
tar -C dist --owner=0 --group=0 -czf "dist/$name" resguard
rm -r dist/resguard
(cd dist && sha256sum "$name" > "$name.sha256")
cp install.sh dist/
ls -l dist
