# For tools/test-session.sh: draws docs/images/taskbar.png again, in the real taskbar but with made-up values.
shell() { gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell --method org.gnome.Shell.Eval "$1"; }
"$b" > "$HOME/app.log" 2>&1 &
sleep 4
item="Object.values(Main.panel.statusArea).find(i => i?._indicator?.id === 'resguard')"
# A display with 200%, for sharp letters.
display="--session --dest org.gnome.Mutter.DisplayConfig --object-path /org/gnome/Mutter/DisplayConfig --method org.gnome.Mutter.DisplayConfig"
read -r serial connector mode <<< "$(gdbus call $display.GetCurrentState |
  sed -E "s/^\(uint32 ([0-9]+), \[\(\('([^']+)'[^[]*\[\('([^']+)'.*/\1 \2 \3/")"
gdbus call $display.ApplyMonitorsConfig "$serial" 1 "[(0, 0, 2.0, 0, true, [('$connector', '$mode', {})])]" "{}" > /dev/null
sleep 1
# The same signs as in src/sample.rs.
text=$'34%   \u2061!\u2062\U0010F5A1\u200980%\u2064   \U0010F5A2\u200947%   ↓5.2M   ↑86K'
# The clock would lie over it.
place=$(shell "Main.panel.statusArea.dateMenu.container.hide(); $item._label.set_text('$text'); 1" > /dev/null; sleep .5
  shell "Math.floor($item.get_transformed_position()[0]) + ' ' + Math.ceil($item.width)" | grep -oE '[0-9]+ [0-9]+')
read -r x width <<< "$place"
gdbus call --session --dest org.gnome.Shell.Screenshot --object-path /org/gnome/Shell/Screenshot \
  --method org.gnome.Shell.Screenshot.ScreenshotArea "$((x / 2))" 0 "$((width / 2))" 32 false "$out/taskbar.png" > /dev/null
echo "target/session/taskbar.png: $width x 64"
