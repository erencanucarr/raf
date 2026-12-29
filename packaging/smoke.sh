#!/usr/bin/env bash
set -euo pipefail

raf --version
test -e /usr/share/applications/dev.erencan.Raf.desktop
test -e /usr/share/icons/hicolor/scalable/apps/dev.erencan.Raf.svg
grep -q "^Exec=/usr/bin/raf --gapplication-service$" /usr/share/dbus-1/services/dev.erencan.Raf.service
grep -q "^Name=org.freedesktop.FileManager1$" /usr/share/dbus-1/services/dev.erencan.Raf.FileManager1.service
grep -q "^Exec=/usr/bin/raf --gapplication-service$" /usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.raf.service
grep -q "^DBusName=org.freedesktop.impl.portal.desktop.raf$" /usr/share/xdg-desktop-portal/portals/raf.portal
grep -q "^ExecStart=/usr/bin/raf --gapplication-service$" /usr/lib/systemd/user/raf.service
command -v bsdtar

export XDG_RUNTIME_DIR HOME
XDG_RUNTIME_DIR=$(mktemp -d)
HOME=$(mktemp -d)
chmod 700 "$XDG_RUNTIME_DIR"
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman GTK_A11Y=none GDK_DEBUG=no-portals

pids=()
finish() {
  status=$?
  if [ "$status" -ne 0 ]; then
    for log in "$XDG_RUNTIME_DIR"/*.log; do
      echo "== $log"
      cat "$log"
    done
  fi
  kill "${pids[@]}" 2>/dev/null || true
}
trap finish EXIT

sway -c /dev/null >"$XDG_RUNTIME_DIR/sway.log" 2>&1 &
pids+=($!)
socket=
for _ in $(seq 100); do
  socket=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'wayland-*' -printf '%f\n' | head -n 1)
  [ -n "$socket" ] && break
  sleep 0.1
done
test -n "$socket"
export WAYLAND_DISPLAY=$socket

mkdir -p "$HOME/Pictures"
dbus-run-session -- bash -c '
  set -euo pipefail
  raf daemon >"$XDG_RUNTIME_DIR/raf.log" 2>&1 &
  for _ in $(seq 50); do raf ping >/dev/null 2>&1 && break; sleep 0.2; done
  raf ping
  raf "$HOME/Pictures"
  sleep 2
  raf config set view.default grid
  test "$(raf config get view.default)" = "\"grid\""
  raf quit
'
