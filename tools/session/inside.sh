# Part of tools/test-session.sh: starts the desktop, then runs the test script.
gsettings set org.gnome.shell enabled-extensions "['resguard@local']"
# Unsafe mode allows pictures of the taskbar.
gnome-shell --unsafe-mode --headless --wayland --no-x11 --wayland-display wl-test --virtual-monitor 1600x960 > "$HOME/shell.log" 2>&1 &
shell=$!
for _ in $(seq 60); do [[ -S $XDG_RUNTIME_DIR/wl-test ]] && break; sleep .25; done
sleep 2
mkfifo "$HOME/display"
WAYLAND_DISPLAY=wl-test Xwayland -displayfd 4 -shm -noreset -geometry 1040x740 4> "$HOME/display" > "$HOME/x.log" 2>&1 &
x=$!
read -r number < "$HOME/display"
export DISPLAY=":$number" RESGUARD_SOCKET="$XDG_RUNTIME_DIR/resguard.sock"

grab() { ffmpeg -loglevel error -f x11grab -video_size 1040x740 -i "$DISPLAY" -frames:v 1 -y "$out/$1.png"; }
click() { python3 "$tools/x11.py" click "$1" "$2"; }
wheel() { python3 "$tools/x11.py" wheel "$@"; }
write() { python3 "$tools/x11.py" type "$1"; }
move() { python3 "$tools/x11.py" move "$1" "$2"; }
close_window() { python3 "$tools/x11.py" close; }
menu() { python3 "$tools/menu.py"; }
taskbar() {
  gdbus call --session --dest org.gnome.Shell.Screenshot --object-path /org/gnome/Shell/Screenshot \
    --method org.gnome.Shell.Screenshot.ScreenshotArea 900 0 700 32 false "$out/$1.png" > /dev/null
}
cpu() { cat "/proc/$1/task/"*/schedstat | awk '{ s += $1 } END { printf "%d", s / 1000 }'; }

source "$1" >&3 2>&3
"$b" quit 2> /dev/null
sleep .5
kill "$x" "$shell"
