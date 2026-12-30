#!/usr/bin/env bash
# Runs a test script against a real Resguard in a GNOME session of its own, without a visible window.
# Your desktop, settings and services are not touched: HOME is a temporary folder, and systemctl, pkexec
# and notify-send are replaced by scripts that only write down what they were asked. docker, snap, find and nmcli
# only look; mounting and the firewall are refused, and only files of the test go to a trash. Processes are the real ones: never press "End" on one that the test did not start.
#   tools/test-session.sh my-test.sh [program]      (program: target/release/resguard)
# The test script can use:
#   $b              the program                   $shell           process number of gnome-shell
# Only what the test script prints is shown; messages of the desktop are in target/session/desktop.log.
#   grab NAME       picture target/session/NAME.png
#   click X Y       press the left button there   move X Y         only move the mouse
#   close_window    close the Resguard window     menu             texts of the taskbar menu
#   wheel X Y N     turn the wheel N steps down  write TEXT       small letters, digits, . - and | for Tab
#   cpu PID         processor time used so far, in microseconds
#   taskbar NAME    picture of the real taskbar, target/session/NAME.png
# Needs: gnome-shell Xwayland ffmpeg python3
set -euo pipefail
cd "$(dirname "$0")/.."
script="$(realpath "$1")"
program="$(realpath "${2:-target/release/resguard}")"
out="$PWD/target/session"
mkdir -p "$out"
tmp="$(mktemp -d)"
# The desktop mounts folders of its own, which must be gone first.
finish() {
  for m in doc gvfs; do fusermount3 -uz "$tmp/run/$m" 2> /dev/null || true; done
  rm -rf "$tmp" || true
}
trap finish EXIT
mkdir -m700 "$tmp/run" "$tmp/home" "$tmp/bin"
for tool in notify-send pkexec; do
  printf '#!/bin/bash\necho "$*" >> "$HOME/%s.log"\n' "$tool" > "$tmp/bin/$tool"
done
# Questions are answered by the real one, everything else is refused.
cat > "$tmp/bin/systemctl" <<'SH'
#!/bin/bash
echo "$*" >> "$HOME/systemctl.log"
case "$1 $2" in "--system show" | "--system --no-pager" | "--system cat") exec /usr/bin/systemctl "$@" ;;
  "--user show") exit 0 ;; esac  # This session has no services of its own.
exit 1
SH
# HOME is a temporary folder, but Docker, snap and /tmp are the real ones: they may only be looked at.
cat > "$tmp/bin/docker" <<'SH'
#!/bin/bash
echo "$*" >> "$HOME/docker.log"
case "$1 $2" in "system df" | "ps "* | "logs "*) exec /usr/bin/docker "$@" ;; esac
echo "refused in the test session" >&2; exit 1
SH
# Connections, disks and the firewall are the real ones too.
cat > "$tmp/bin/nmcli" <<'SH'
#!/bin/bash
echo "$*" >> "$HOME/nmcli.log"
[[ "$*" == "-t -f "*" connection show" ]] && exec /usr/bin/nmcli "$@"
echo "refused in the test session" >&2; exit 1
SH
for tool in udisksctl ufw nft iptables mount umount; do
  printf '#!/bin/bash\necho "%s $*" >> "$HOME/refused.log"\necho "refused in the test session" >&2; exit 1\n' "$tool" > "$tmp/bin/$tool"
done
# Only files in the temporary HOME may go to its own trash.
cat > "$tmp/bin/gio" <<'SH'
#!/bin/bash
echo "$*" >> "$HOME/gio.log"
if [[ "$1" == trash ]]; then
  for a in "${@:2}"; do case "$a" in --list | --restore | --) ;; "$HOME"/* | trash:///*) [[ "$a" != *..* ]] || exit 1 ;;
    *) echo "refused in the test session" >&2; exit 1 ;; esac; done
  exec /usr/bin/gio "$@"
fi
echo "refused in the test session" >&2; exit 1
SH
cat > "$tmp/bin/find" <<'SH'
#!/bin/bash
for a in "$@"; do case "$a" in -delete | -exec* | -ok*) echo "$*" >> "$HOME/find.log"; echo "refused in the test session" >&2; exit 1 ;; esac; done
exec /usr/bin/find "$@"
SH
cat > "$tmp/bin/snap" <<'SH'
#!/bin/bash
[[ "$1" == list ]] && exec /usr/bin/snap "$@"
echo "refused in the test session" >&2; exit 1
SH
chmod +x "$tmp/bin/"*
# The own extension and symbols, as after an installation and a new login.
ours="$tmp/home/.local/share"
install -Dm644 -t "$ours/gnome-shell/extensions/resguard@local" packaging/gnome-extension/*
install -Dm644 -t "$ours/fonts" icons/resguard-icons.ttf
touch -d 2020-01-01 "$ours/fonts/resguard-icons.ttf"
timeout "${SECONDS_MAX:-90}" env -i PATH="$tmp/bin:/usr/bin:/bin" LANG=en_US.UTF-8 USER="$USER" HOME="$tmp/home" \
  XDG_RUNTIME_DIR="$tmp/run" XDG_CURRENT_DESKTOP=ubuntu:GNOME GNOME_SHELL_SESSION_MODE=ubuntu XDG_SESSION_TYPE=wayland \
  LIBGL_ALWAYS_SOFTWARE=1 b="$program" out="$out" tools="$PWD/tools/session" \
  dbus-run-session -- bash "$PWD/tools/session/inside.sh" "$script" 3>&1 > "$out/desktop.log" 2>&1
