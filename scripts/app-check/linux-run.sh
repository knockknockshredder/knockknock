#!/usr/bin/env bash
# Starts a display server with software rendering and runs a command inside it:
#   linux-run.sh x11|wayland <command...>
set -euo pipefail
system=$1
shift

XDG_RUNTIME_DIR="$(mktemp -d)" # mktemp makes it 0700, as Wayland requires
export XDG_RUNTIME_DIR
# Lavapipe only. Newer Mesa drops the architecture from the file name.
icd=(/usr/share/vulkan/icd.d/lvp_icd*.json)
test -f "${icd[0]}" || { echo "no lavapipe in /usr/share/vulkan/icd.d" >&2; exit 1; }
export VK_ICD_FILENAMES="${icd[0]}"

wait_for() {
  for _ in $(seq 50); do
    if "$@" >/dev/null 2>&1; then return; fi
    sleep 0.2
  done
  echo "timed out: $*" >&2
  exit 1
}

case "$system" in
  x11)
    export DISPLAY=:99
    Xvfb "$DISPLAY" -screen 0 1920x1080x24 &
    server=$!
    wait_for xdpyinfo
    # A window manager, so that minimise, maximise and move mean something.
    inner='openbox >/dev/null 2>&1 & sleep 2; exec "$@"'
    ;;
  wayland)
    config="$XDG_RUNTIME_DIR/sway.conf"
    # `XWAYLAND=force` is for measuring 0.7.1, whose AppImage asks for X11.
    cat >"$config" <<EOF
xwayland ${XWAYLAND:-disable}
output HEADLESS-1 resolution 1920x1080
for_window [app_id="org.knockknockapp.shredder"] floating enable
EOF
    WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman sway -c "$config" &
    server=$!
    wait_for bash -c "ls $XDG_RUNTIME_DIR/sway-ipc.*.sock && test -S $XDG_RUNTIME_DIR/wayland-1"
    export WAYLAND_DISPLAY=wayland-1
    SWAYSOCK="$(echo "$XDG_RUNTIME_DIR"/sway-ipc.*.sock)"
    export SWAYSOCK
    if [ "${XWAYLAND:-disable}" != disable ]; then
      # Only programs sway starts learn the X display, so ask through one.
      swaymsg exec "printenv DISPLAY > $XDG_RUNTIME_DIR/display" >/dev/null
      wait_for test -s "$XDG_RUNTIME_DIR/display"
      DISPLAY="$(cat "$XDG_RUNTIME_DIR/display")"
      export DISPLAY
    fi
    inner='exec "$@"'
    ;;
  *)
    echo "unknown system $system" >&2
    exit 1
    ;;
esac
trap 'kill "$server" 2>/dev/null || true' EXIT

# The session bus starts the portal services, which inherit the display from here.
dbus-run-session -- bash -c "$inner" _ "$@"
