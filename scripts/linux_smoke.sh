#!/bin/bash
# Start the installed app on a virtual display, open a model from the command
# line, wait until its project is shown, and quit with the keyboard.
#   dbus-run-session -- xvfb-run -a bash scripts/linux_smoke.sh
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
home="$(mktemp -d)"
export HOME="$home" XDG_DATA_HOME="$home/data" XDG_CONFIG_HOME="$home/config" XDG_CACHE_HOME="$home/cache"
app=""
cleanup() {
    [[ -n "$app" ]] && kill "$app" 2>/dev/null || true
    # The desktop may still be writing here, which is not a failure of the app.
    rm -rf "$home" 2>/dev/null || true
}
trap cleanup EXIT
fail() {
    echo "FAIL: $*" >&2
    cat "$home/app.log" >&2 || true
    exit 1
}
wait_for() { # seconds, description, command...
    local seconds="$1" what="$2"
    shift 2
    for ((i = 0; i < seconds * 2; i++)); do
        if "$@" >/dev/null 2>&1; then return 0; fi
        sleep 0.5
    done
    fail "$what"
}
built() { compgen -G "$home/data/app.cadpad.desktop/artifacts/*/*/*.bin"; }
gone() { ! kill -0 "$app" 2>/dev/null; }
no_helpers() { ! pgrep -u "$(id -u)" -f 'cadpad-(worker-guard|native-worker)'; }

command -v Cadpad >/dev/null || { echo 'FAIL: Cadpad is not installed' >&2; exit 1; }
command -v metacity >/dev/null && metacity >/dev/null 2>&1 &
mkdir -p "$home/smoke-project"
cp "$root/fixtures/kernel/M12/F1/f1.cadpad" "$home/smoke-project/box.cadpad"
Cadpad >"$home/app.log" 2>&1 &
app=$!
wait_for 60 "the window did not appear" xdotool search --onlyvisible --class '^Cadpad$'
# At once: a file handed over while the first copy still starts must not be lost.
timeout 30 Cadpad "$home/smoke-project/box.cadpad" || fail "the second launch did not hand over its file"
wait_for 60 "the requested project was not opened" xdotool search --name 'smoke-project'
wait_for 60 "the model was not built" built
[[ -f "$home/smoke-project/.cadpad/project.json" ]] || fail "the project was not initialized"
xdotool key --clearmodifiers ctrl+q
wait_for 30 "Ctrl+Q did not quit" gone
app=""
wait_for 15 "a worker process was left behind" no_helpers
echo "Smoke test passed"
