# Example for tools/test-session.sh: pages, menu, warning, and memory after opening the window many times.
"$b" > "$HOME/app.log" 2>&1 &
p=$!
sleep 2
"$b" status
menu
"$b" test-warning
sleep 1
grab warning
"$b" open 5
sleep 2
grab settings
memory() { awk '/^Pss_Anon/ { print $2 " KB" }' "/proc/$p/smaps_rollup"; }
for round in 1 2 3; do
  for i in $(seq 10); do "$b" open 0; sleep .2; close_window; sleep .1; done
  sleep 1.5
  echo "memory after $((round * 10)) windows: $(memory)"
done
before=$(cpu $p)
sleep 10
echo "processor in 10 seconds, window closed: $(($(cpu $p) - before)) microseconds"
cat "$HOME/app.log"
