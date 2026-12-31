#!/usr/bin/env bash
# Measure how much memory the service gives back after release-memory and after the idle timer.
# Not a flake check. Needs raf, sway, swaymsg, dbus-run-session and gdbus on PATH.
set -eu
entries="${MEMORY_ENTRIES:-100000}"
list_wait="${MEMORY_LIST_WAIT:-6}"
work="$(mktemp -d)"
export HOME="$work/home" XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/home/.config"
export XDG_CACHE_HOME="$work/home/.cache" XDG_DATA_HOME="$work/home/.local/share"
export GDK_BACKEND=wayland GTK_A11Y=none GDK_DEBUG=no-portals
unset WAYLAND_DISPLAY DISPLAY SWAYSOCK DBUS_SESSION_BUS_ADDRESS
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/raf" "$HOME/big"
chmod 700 "$XDG_RUNTIME_DIR"
(cd "$HOME/big" && seq -f 'file%06g.txt' "$entries" | xargs touch)
for n in 1 2 3; do mkdir -p "$HOME/small$n"; for f in a b c d e; do touch "$HOME/small$n/$f$n.txt"; done; done
: > "$XDG_CONFIG_HOME/raf/config.toml"
cat > "$work/bus.conf" << EOF
<busconfig><type>session</type><listen>unix:tmpdir=$work</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/>
<allow own="*"/></policy></busconfig>
EOF
printf 'output HEADLESS-1 resolution 1280x800\ndefault_border none\n' > "$work/sway.conf"

inner() {
  WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman sway -c "$work/sway.conf" > "$work/sway.log" 2>&1 &
  sway_pid=$!
  raf_pid=
  trap 'kill $raf_pid $sway_pid 2> /dev/null || true' EXIT
  for _ in $(seq 200); do [ -S "$XDG_RUNTIME_DIR/wayland-1" ] && break; sleep 0.05; done
  [ -S "$XDG_RUNTIME_DIR/wayland-1" ] || { echo "memory: sway did not start"; tail -5 "$work/sway.log"; exit 1; }
  export WAYLAND_DISPLAY=wayland-1
  SWAYSOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock | head -1)
  export SWAYSOCK
  raf daemon > "$work/raf.log" 2>&1 &
  raf_pid=$!
  for _ in $(seq 100); do raf ping > /dev/null 2>&1 && break; sleep 0.1; done
  raf ping > /dev/null || { echo "memory: the service did not start"; cat "$work/raf.log"; exit 1; }
  rss() { awk '/^VmRSS/ { print $2 }' "/proc/$raf_pid/status"; }
  close_all() { swaymsg -q '[all] kill' 2> /dev/null || true; sleep 2; }
  line() { grep 'domain=memory' "$work/raf.log" | grep "reason=$1" | tail -1; }

  started=$(rss)
  raf "$HOME/big"
  sleep "$list_wait"
  for n in 1 2 3; do raf "$HOME/small$n"; sleep 0.5; done
  close_all
  before_release=$(rss)
  gdbus call --session -d dev.erencan.Raf -o /dev/erencan/Raf -m org.gtk.Actions.Activate release-memory '[]' '{}' > /dev/null || true
  sleep 1
  after_release=$(rss)
  request=$(line request)

  printf '[service]\nidle_release = 1\n' > "$XDG_CONFIG_HOME/raf/config.toml"
  sleep 1
  raf "$HOME/big"
  sleep "$list_wait"
  close_all
  before_idle=$(rss)
  idle=
  for _ in $(seq 90); do idle=$(line idle); [ -n "$idle" ] && break; sleep 1; done
  after_idle=$(rss)
  raf quit > /dev/null 2>&1 || true

  mb() { awk -v k="$1" 'BEGIN { printf "%.1f", k / 1024 }'; }
  echo "memory: $entries entries in the big folder, rss in kB (MB)"
  for name in started before_release after_release before_idle after_idle; do
    printf '  %-15s %8s kB  %7s MB\n' "$name" "${!name}" "$(mb "${!name}")"
  done
  status=0
  echo "request: ${request:-missing}"
  echo "idle:    ${idle:-missing}"
  [ -n "$request" ] || { echo "memory: release-memory logged nothing"; status=1; }
  [ -n "$idle" ] || { echo "memory: the idle timer logged nothing within 90 s"; status=1; }
  if grep -q 'CRITICAL' "$work/raf.log"; then
    echo "memory: GTK reported criticals"
    grep 'CRITICAL' "$work/raf.log" | head -5
  fi
  exit "$status"
}

export -f inner
export entries list_wait work
status=0
dbus-run-session --config-file="$work/bus.conf" -- bash -c inner || status=$?
[ -n "${MEMORY_KEEP:-}" ] && echo "memory: kept $work" || rm -rf "$work"
exit "$status"
