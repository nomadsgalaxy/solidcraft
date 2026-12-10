#!/bin/bash
set -eu
cd "$HOME/work/teams-parts-library-design"
mkdir -p captures capture-home/data capture-home/cache capture-home/config
export XDG_DATA_HOME="$PWD/capture-home/data"
export XDG_CACHE_HOME="$PWD/capture-home/cache"
export XDG_CONFIG_HOME="$PWD/capture-home/config"
export XDG_RUNTIME_DIR="/run/user/$(id -u)"
export LP_NUM_THREADS=4 WINIT_UNIX_BACKEND=x11
export LD_LIBRARY_PATH="$HOME/work/teams-in-app-mockups/runtime/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
Xvfb :191 -screen 0 1800x1200x24 -nolisten tcp > captures/xvfb.log 2>&1 &
xvfb_pid=$!
trap 'kill "$xvfb_pid" 2>/dev/null || true' EXIT
export DISPLAY=:191
sleep 1
scenes=(detail review-note disconnected local source-switch team-root project recent library-context library-drag library-dropped file-menu open save-as connect-url connect-browser connect-success account connect-keychain connect-expired permission)
if [ "$#" -gt 0 ]; then scenes=("$@"); fi
devices=(phone desktop)
if [ -n "${TEAMS_CAPTURE_DEVICE:-}" ]; then devices=("$TEAMS_CAPTURE_DEVICE"); fi
for device in "${devices[@]}"; do
  for tone in light dark; do
    for scene in "${scenes[@]}"; do
      SOLIDCRAFT_TEAMS_MOCKUP="$scene" timeout 120s nice target/ci/examples/teams_mockups "$PWD/captures" app "$device" "$tone" > "captures/$device-$tone-$scene.log" 2>&1
    done
  done
done
