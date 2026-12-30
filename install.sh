#!/usr/bin/env bash
# Installs Resguard for the current user. No root needed.
#   curl -fsSL https://github.com/v2d27/resguard/releases/latest/download/install.sh | bash
#   curl -fsSL https://github.com/v2d27/resguard/releases/latest/download/install.sh | bash -s remove
# Inside a copy of the source code it builds the program instead of downloading it:
#   ./install.sh            build, install, start now and at login
#   ./install.sh remove     stop and uninstall (the settings file is kept)
set -euo pipefail

releases="${RESGUARD_RELEASES:-https://github.com/v2d27/resguard/releases/latest/download}"
package="resguard-linux-x86_64.tar.gz"
bin="$HOME/.local/bin/resguard"
service="$HOME/.config/systemd/user/resguard.service"
desktop="$HOME/.local/share/applications/resguard.desktop"
icon="$HOME/.local/share/icons/hicolor/scalable/apps/resguard.svg"
font="$HOME/.local/share/fonts/resguard-icons.ttf"
uuid="resguard@local"
new_extension=""
extension="$HOME/.local/share/gnome-shell/extensions/$uuid"
tmp=""

fail() { echo "resguard: $*" >&2; exit 1; }

# Adds the helper extension to the list of enabled ones, or takes it out; the others stay as they are.
set_extension() {
  python3 - "$1" "$uuid" <<'PY'
import ast, subprocess, sys
action, uuid = sys.argv[1:]
key = ["org.gnome.shell", "enabled-extensions"]
text = subprocess.check_output(["gsettings", "get", *key], text=True).strip().removeprefix("@as ")
old = ast.literal_eval(text)
new = [e for e in old if e != uuid] + ([uuid] if action == "on" else [])
if new != old:
    subprocess.check_call(["gsettings", "set", *key, str(new)])
PY
}

remove() {
  systemctl --user disable --now resguard.service || true
  rm -f "$bin" "$service" "$desktop" "$icon" "$font"
  set_extension off
  rm -rf "$extension"
  systemctl --user daemon-reload
  echo "Removed. Settings are still in ~/.config/resguard"
}

check_computer() {
  [[ $EUID -ne 0 ]] || fail "run this as your normal user, without sudo"
  local tool
  for tool in curl tar sha256sum python3 gsettings systemctl; do
    command -v "$tool" >/dev/null || fail "\"$tool\" is missing"
  done
  command -v gnome-shell >/dev/null || fail "this needs the GNOME desktop of Ubuntu"
}

# Fills $tmp with the files of the newest release.
download() {
  [[ "$(uname -m)" == x86_64 ]] || fail "there is no ready package for $(uname -m), build it from the source code"
  echo "Downloading Resguard..."
  curl -fsSL --retry 3 -o "$tmp/$package" "$releases/$package" || fail "download failed: $releases/$package"
  curl -fsSL --retry 3 -o "$tmp/$package.sha256" "$releases/$package.sha256" || fail "download failed: $releases/$package.sha256"
  (cd "$tmp" && sha256sum --check --quiet "$package.sha256") || fail "the download is damaged, try again"
  tar -xzf "$tmp/$package" -C "$tmp"
  "$tmp/resguard/resguard" --help >/dev/null || fail "the program does not run here, it needs Ubuntu 24.04 or newer"
}

# install_files <folder with the source layout> <program>
install_files() {
  local from="$1" program="$2"
  install -Dm755 "$program" "$bin.new"
  mv "$bin.new" "$bin"
  install -Dm644 "$from/packaging/resguard.service" "$service"
  install -Dm644 "$from/packaging/resguard.desktop" "$desktop"
  install -Dm644 "$from/ui/icon.svg" "$icon"
  # Only when it changed: Resguard compares its age with the start of GNOME.
  cmp -s "$from/icons/resguard-icons.ttf" "$font" || install -Dm644 "$from/icons/resguard-icons.ttf" "$font"
  local part
  for part in extension.js metadata.json; do
    cmp -s "$from/packaging/gnome-extension/$part" "$extension/$part" || new_extension=1
  done
  install -Dm644 -t "$extension" "$from/packaging/gnome-extension/metadata.json" "$from/packaging/gnome-extension/extension.js"
  set_extension on
  systemctl --user daemon-reload
  systemctl --user enable resguard.service
  # A copy that was started by hand would keep the old version alive.
  "$bin" quit 2>/dev/null || true
  systemctl --user restart resguard.service
}

main() {
  if [[ "${1:-}" == remove ]]; then
    remove
    return
  fi
  [[ $# -eq 0 ]] || fail "unknown option \"$1\""
  check_computer

  # Empty when the script comes from a pipe.
  local self="${BASH_SOURCE[0]:-}" here=""
  [[ ! -f "$self" ]] || here="$(cd "$(dirname "$self")" && pwd)"
  if [[ -n "$here" ]] && grep -qsx 'name = "resguard"' "$here/Cargo.toml"; then
    cd "$here"
    # The newest release tag, with the commit behind it when there are later changes.
    RESGUARD_VERSION="${RESGUARD_VERSION:-$(git describe --tags --always --dirty 2>/dev/null || true)}"
    export RESGUARD_VERSION
    # Low priority and not all cores, so the computer stays usable during the build.
    nice -n 15 cargo build --release -j "${JOBS:-$(( ($(nproc) * 2 + 2) / 3 ))}"
    install_files "$here" "${CARGO_TARGET_DIR:-target}/release/resguard"
  else
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    download
    install_files "$tmp/resguard" "$tmp/resguard/resguard"
  fi

  echo "Resguard is running in the taskbar. Version: $("$bin" --version | cut -d" " -f2)"
  if ! gnome-extensions info "$uuid" 2>/dev/null | grep -qE 'State: (ACTIVE|ENABLED)'; then
    echo "Log out and in once to get the symbols, colours, and left click = switch format, right click = menu."
  elif [[ -n "$new_extension" ]]; then
    echo "Log out and in once to get the new taskbar item. Until then \"!\" may stand before a high value instead of a colour."
  fi
}

# Last line: a download that stops half way runs nothing.
main "$@"
