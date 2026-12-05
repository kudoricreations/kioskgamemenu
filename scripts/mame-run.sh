#!/bin/sh
# The attract-mode launcher owns the game process group and its shutdown grace.
if [ "${KIOSK_ATTRACT_SUPERVISED:-}" = 1 ]; then
    exec /usr/bin/mame "$@"
fi
# MAME on KMS ignores SIGTERM, so "kiosk-loop.sh stop" would leave it running
# and holding the display. This stands in for it and ends it the hard way.
/usr/bin/mame "$@" &
pid=$!
trap 'kill -KILL "$pid"' TERM INT
wait "$pid"
status=$?
# wait returns early when a trapped signal arrives; collect the real end.
wait "$pid" 2>/dev/null
exit "$status"
