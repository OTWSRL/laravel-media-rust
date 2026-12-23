#!/bin/sh
# Checks the lock of ./test-all.sh (tests/lock.sh): ./tests/locked.sh
#
# In a folder of its own, never at the real lock's place: a run that is going on keeps its lock.
set -eu
unset CDPATH
cd "$(dirname "$0")/.."
work=$(mktemp -d)
holder=
trap 'if [ -n "$holder" ]; then kill "$holder" 2>/dev/null || true; fi; rm -f "$work/lock/pid" "$work/test-all.sh" "$work/never"; rmdir "$work/lock" "$work" 2>/dev/null || true' EXIT
MEDIA_TESTS_LOCK_FOR_ITS_OWN_TEST="$work/lock"
export MEDIA_TESTS_LOCK_FOR_ITS_OWN_TEST

# A run that is alive: a process whose command is a script named test-all.sh. It waits at a pipe
# nobody writes to, so it starts no process of its own, and ends when it is told to.
mkfifo "$work/never"
printf '#!/bin/sh\nread nothing < "%s"\n' "$work/never" > "$work/test-all.sh"
sh "$work/test-all.sh" &
holder=$!
mkdir "$work/lock"
echo "$holder" > "$work/lock/pid"

# Beside it, a second run is refused, and the lock is still the first one's.
if said=$(sh -c '. ./tests/lock.sh; lock; echo took it' 2>&1); then
    echo "A second run took the lock beside a run that is alive: $said" >&2
    exit 1
fi
case "$said" in
    "Another ./test-all.sh is running (process $holder)"*) ;;
    *) echo "The refusal doesn't name the run that holds the lock: $said" >&2; exit 1 ;;
esac
if [ "$(cat "$work/lock/pid")" != "$holder" ]; then
    echo "A refused run changed the lock." >&2
    exit 1
fi
# And a run that doesn't hold the lock doesn't give it back.
sh -c '. ./tests/lock.sh; unlock'
if [ "$(cat "$work/lock/pid" 2>/dev/null)" != "$holder" ]; then
    echo "A run that didn't hold the lock removed it." >&2
    exit 1
fi

# The stand-in for a run has no process of its own: one would go on after it, and after this test.
if [ -n "$(pgrep -P "$holder" || true)" ]; then
    echo "The stand-in for a run started a process of its own, which is left when the run is ended." >&2
    exit 1
fi

# The first run is killed and leaves its lock behind: the next run takes it over, holds it under
# its own number, and removes it when it ends.
kill "$holder"
wait "$holder" 2>/dev/null || true
holder=
said=$(sh -c '. ./tests/lock.sh; lock; echo "held by $(cat "$LOCK/pid") as $$"; unlock; [ ! -e "$LOCK" ] && echo gone')
case "$said" in
    "held by "*" as "*"
gone")
        first=${said#held by }
        if [ "${first%% as *}" != "$(printf '%s' "${first#* as }" | head -n 1)" ]; then
            echo "The lock was not held under the run's own number: $said" >&2
            exit 1
        fi
        ;;
    *) echo "A lock left by a run that is gone was not taken over and given back: $said" >&2; exit 1 ;;
esac

# A lock whose number is another program's (the number was given out again) is taken over too.
mkdir "$work/lock"
echo "$$" > "$work/lock/pid"
said=$(sh -c '. ./tests/lock.sh; lock; unlock; [ ! -e "$LOCK" ] && echo gone' 2>&1) || true
if [ "$said" != "gone" ]; then
    echo "A lock held by a process that is no test-all.sh was not taken over: $said" >&2
    exit 1
fi
echo "One ./test-all.sh at a time: a second is refused while the first is alive."
