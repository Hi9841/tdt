#!/usr/bin/env bash
set -euo pipefail

if [[ ${1-} != --session ]]; then
  exec xvfb-run -a dbus-run-session -- bash "$0" --session "${1:-/usr/bin/tdt}"
fi

binary=$2
scratch=$(mktemp -d)
app_pid=
trap '
  if [[ -n $app_pid ]]; then
    kill "$app_pid" 2>/dev/null || true
    wait "$app_pid" 2>/dev/null || true
  fi
  rm -rf -- "$scratch"
' EXIT

export HOME=$scratch XDG_RUNTIME_DIR=$scratch/runtime XDG_CONFIG_HOME=$scratch/config XDG_DATA_HOME=$scratch/data
unset WAYLAND_DISPLAY WAYLAND_SOCKET TDT_PREVIEW_STATE VOICE_STT_MODEL_DIR
install -d -m 700 -- "$XDG_RUNTIME_DIR"
log="$XDG_DATA_HOME/tdt/tdt.log"
"$binary" > "$scratch/output" 2>&1 &
app_pid=$!
for _ in {1..100}; do
  if grep -q 'TDT window opened successfully' "$log" 2>/dev/null; then
    "$binary" --show
    "$binary" --toggle
    "$binary" --stop
    echo 'Installed TDT opens an X11 window and accepts shortcut commands.'
    exit 0
  fi
  kill -0 "$app_pid" 2>/dev/null || break
  sleep 0.1
done
cat "$scratch/output" >&2
if [[ -f $log ]]; then cat "$log" >&2; fi
exit 1
