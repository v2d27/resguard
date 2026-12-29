#!/usr/bin/env bash
# Builds Resguard and installs it for the current user. No root needed.
#   ./install.sh            build, install, start now and at login
#   ./install.sh remove     stop and uninstall (the settings file is kept)
set -euo pipefail
cd "$(dirname "$0")"
bin="$HOME/.local/bin/resguard"
service="$HOME/.config/systemd/user/resguard.service"
desktop="$HOME/.local/share/applications/resguard.desktop"
icon="$HOME/.local/share/icons/hicolor/scalable/apps/resguard.svg"
font="$HOME/.local/share/fonts/resguard-icons.ttf"
uuid="resguard@local"
extension="$HOME/.local/share/gnome-shell/extensions/$uuid"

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

if [[ "${1:-}" == remove ]]; then
  systemctl --user disable --now resguard.service || true
  rm -f "$bin" "$service" "$desktop" "$icon" "$font"
  set_extension off
  rm -rf "$extension"
  systemctl --user daemon-reload
  echo "Removed. Settings are still in ~/.config/resguard"
  exit 0
fi

# Low priority and not all cores, so the computer stays usable during the build.
jobs="${JOBS:-$(( ($(nproc) * 2 + 2) / 3 ))}"
nice -n 15 cargo build --release -j "$jobs"
target="${CARGO_TARGET_DIR:-target}"

install -Dm755 "$target/release/resguard" "$bin.new"
mv "$bin.new" "$bin"
install -Dm644 packaging/resguard.service "$service"
install -Dm644 packaging/resguard.desktop "$desktop"
install -Dm644 ui/icon.svg "$icon"
# Only when it changed: Resguard compares its age with the start of GNOME.
cmp -s icons/resguard-icons.ttf "$font" || install -Dm644 icons/resguard-icons.ttf "$font"
install -Dm644 -t "$extension" packaging/gnome-extension/metadata.json packaging/gnome-extension/extension.js
set_extension on
systemctl --user daemon-reload
systemctl --user enable resguard.service
# A copy that was started by hand would keep the old version alive.
"$bin" quit 2>/dev/null || true
systemctl --user restart resguard.service
echo "Resguard is running in the taskbar."
if ! gnome-extensions info "$uuid" 2>/dev/null | grep -qE 'State: (ACTIVE|ENABLED)'; then
  echo "Log out and in once to get the symbols, and left click = switch format, right click = menu."
fi
