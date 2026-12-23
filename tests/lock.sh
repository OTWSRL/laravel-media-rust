#!/bin/sh
# The lock of a whole ./test-all.sh run, which that script reads in: `lock` and `unlock`.
#
# A whole run drops every database named `media_tests_...` on the three servers before it makes
# its own. A second run beside it would drop the first one's under it. So a run takes this lock
# before it drops anything and gives it back when it ends, and refuses to start while another
# run holds it and is alive.
#
# The lock is a folder with the run's process number in a file. One place for every checkout:
# what two runs share is the servers, and those are one set for a machine. ./tests/locked.sh
# gives the functions another place, to test them.
LOCK=${MEDIA_TESTS_LOCK_FOR_ITS_OWN_TEST:-/tmp/media-tests.test-all.lock}
locked=

# Takes the lock, or says who holds it and stops. A lock whose holder is no longer a running
# test-all.sh was left by a run that was killed: it is taken over.
lock() {
    if ! mkdir "$LOCK" 2>/dev/null; then
        holder=$(cat "$LOCK/pid" 2>/dev/null || true)
        case "$holder" in
            '' | *[!0-9]*) holder= ;;
        esac
        if [ -n "$holder" ] && kill -0 "$holder" 2>/dev/null \
            && ps -p "$holder" -o command= 2>/dev/null | grep -q 'test-all\.sh'; then
            echo "Another ./test-all.sh is running (process $holder): it would lose its databases to this one." >&2
            echo "Wait for it to end, and run this again." >&2
            exit 1
        fi
        # Only what a run puts there is removed: the one file, then the folder if it is empty.
        rm -f "$LOCK/pid"
        rmdir "$LOCK" 2>/dev/null || true
        if ! mkdir "$LOCK" 2>/dev/null; then
            echo "The lock $LOCK can't be taken: another run took it just now, or it isn't this script's." >&2
            exit 1
        fi
    fi
    echo "$$" > "$LOCK/pid"
    locked=yes
}
# Gives the lock back, if this run holds it.
unlock() {
    if [ -n "$locked" ] && [ "$(cat "$LOCK/pid" 2>/dev/null || true)" = "$$" ]; then
        rm -f "$LOCK/pid"
        rmdir "$LOCK" 2>/dev/null || true
    fi
    locked=
}
