#!/bin/bash
# Launch via Launch Services so macOS checks the agent's own Accessibility grant.
set -euo pipefail
export LC_ALL=C
usage() { echo "usage: $0 start [flags] | stop | status | request-accessibility" >&2; exit 2; }
fail() { echo "$*" >&2; exit 1; }

verb="${1:-}"
[ -n "$verb" ] || usage
shift
case "$verb" in
  start)
    for flag in "$@"; do
      case "$flag" in
        --no-overrides|--per-summon-panels) ;;
        --seed-delay-ms=*) [[ "${flag#*=}" =~ ^[0-9]+$ ]] || usage ;;
        --seed-rect-offset=*) [[ "${flag#*=}" =~ ^[-+]?[0-9]+([.][0-9]+)?$ ]] || usage ;;
        *) usage ;;
      esac
    done ;;
  stop|status|request-accessibility) [ "$#" -eq 0 ] || usage ;;
  *) usage ;;
esac

cd -P "$(dirname "$0")/.."
app="$PWD/target/release/OrthantDev.app"
run="$PWD/target/run"
state="$run/started"

# A reused PID or another checkout's process must never receive a signal.
start_time() { ps -p "$1" -o lstart= 2>/dev/null; }
is_ours() {
  [ -n "$started" ] && [ "$(start_time "$pid")" = "$started" ] &&
    [ "$(ps -ww -p "$pid" -o comm= 2>/dev/null)" = "$app/Contents/MacOS/OrthantDev" ]
}

case "$verb" in
  stop)
    [ -f "$state" ] || fail "No recorded OrthantDev process."
    pid="$(sed -n 's/^pid=//p' "$state")"
    started="$(sed -n 's/^lstart=//p' "$state")"
    [[ "$pid" =~ ^[1-9][0-9]*$ ]] && [ -n "$started" ] || fail "Invalid process record."
    if is_ours; then
      kill -TERM "$pid"
      for ((i=0; i<50; i++)); do is_ours || break; sleep 0.1; done
      if is_ours; then fail "OrthantDev pid=$pid did not stop."; fi
      echo "stopped pid=$pid"
    else
      echo "Recorded OrthantDev pid=$pid no longer matches. No signal sent."
    fi
    rm -f "$state"
    exit 0 ;;
  status)
    if pids="$(pgrep -x OrthantDev)"; then echo "running: pid $pids"; else echo "running: no"; fi
    latest=""
    for log in "$run"/*.log; do
      if [ -f "$log" ] && [ "$log" -nt "$latest" ]; then latest="$log"; fi
    done
    if [ -n "$latest" ]; then
      echo "log=$latest"
      grep -F '[orthant] accessibility:' "$latest" | tail -n 1 || true
    fi
    if [ -d "$app" ]; then codesign -d -r- "$app" 2>&1; else echo "bundle: none"; fi
    exit 0 ;;
  request-accessibility) set -- --request-accessibility ;;
esac

timeout="${START_TIMEOUT:-20}"
[[ "$timeout" =~ ^[1-9][0-9]*$ ]] || usage
if pgrep -x OrthantDev >/dev/null; then
  fail "OrthantDev is already running. Stop it first."
elif [ "$?" -ne 1 ]; then
  fail "Cannot check for a running OrthantDev."
fi
[ -d "$app" ] || fail "Build OrthantDev with tool/rust_bundle_mac.sh first."
codesign --verify --strict -R='identifier "app.orthant.dev" and certificate leaf[subject.CN] = "Orthant Dev Signing"' "$app"
mkdir -p "$run"
log="$run/$verb-$(date +%Y%m%d-%H%M%S)-$$.log"
: > "$log"
echo "log=$log"
if [ "$#" -gt 0 ]; then set -- --args "$@"; fi
open -n "$app" --stdout "$log" --stderr "$log" "$@"

pid=""
for ((i=0; i<timeout*5; i++)); do
  if [ "$verb" = request-accessibility ]; then
    if grep -F '[orthant] accessibility: requested ' "$log"; then exit 0; fi
  else
    if grep -E '^\[orthant\] hotkey: (refused|handler failed|host failed)( |$)' "$log" >&2; then
      exit 3
    fi
    if [ -z "$pid" ]; then
      pid="$(sed -nE 's/^\[orthant\] started pid=([1-9][0-9]*)( .*|$)/\1/p' "$log")"
      if [ -n "$pid" ]; then
        started="$(start_time "$pid" || true)"
        if is_ours; then
          # Keep a slow launch stoppable even if registration times out.
          printf 'pid=%s\nlstart=%s\nlog=%s\n' "$pid" "$started" "$log" > "$state"
          echo "pid=$pid"
        fi
      fi
    fi
    if [ -n "$pid" ] && grep -Eq '^\[orthant\] hotkey: registered id=summon( |$)' "$log"; then
      is_ours || fail "OrthantDev pid=$pid disappeared during startup."
      grep -F '[orthant] accessibility:' "$log"
      if ! grep -Fxq '[orthant] accessibility: trusted=true' "$log"; then
        echo "Grant OrthantDev Accessibility access with $0 request-accessibility." >&2
      fi
      exit 0
    fi
  fi
  sleep 0.2
done
cat "$log" >&2
fail "Timed out waiting for OrthantDev after $timeout seconds. See $log."
