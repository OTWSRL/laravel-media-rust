#!/bin/sh
# The lock of a whole ./test-all.sh run, which that script reads in: `lock` and `unlock`.
#
# A whole run drops every database named `media_tests_...` on the three servers before it makes
# its own. A second run beside it would drop the first one's under it. So a run takes this lock
# before it drops anything and gives it back when it ends, and refuses to start while another
# run holds it and is alive.
#
# The lock is a symbolic link whose target is the run's process number. Making a link fails
# when one is there, so taking the lock and saying who holds it is one step: there is no moment
# at which a lock exists and names nobody. It lies in this repository's own folder, tests/, and
# git doesn't keep it. A holder is alive when a process of that number is running, is a
# test-all.sh, and was started in this repository's folder: a process of another project that
# was given the number of a run that was killed is not taken for that run.
#
# It is read in from the repository's folder, which ./test-all.sh has gone to. ./tests/locked.sh
# reads a copy in from a folder of its own, to test it.
REPOSITORY=$(pwd -P)
LOCK="$REPOSITORY/tests/.test-all.lock"
locked=

# The folder the process $1 was started in and stayed in. Nothing, when it can't be learnt.
folder_of() {
    if [ -e "/proc/$1/cwd" ]; then
        (cd -P "/proc/$1/cwd" 2>/dev/null && pwd -P) || true
    elif command -v lsof >/dev/null 2>&1; then
        lsof -a -d cwd -p "$1" -Fn 2>/dev/null | sed -n 's/^n//p' | head -n 1
    fi
}

# Whether the process $1 is a run of this repository's test-all.sh that is alive. A process
# whose folder can't be learnt is taken for one: a run is then refused that might have started,
# and never started beside one that is going on.
runs_here() {
    kill -0 "$1" 2>/dev/null || return 1
    ps -p "$1" -o command= 2>/dev/null | grep -q 'test-all\.sh' || return 1
    its=$(folder_of "$1")
    [ -z "$its" ] || [ "$its" = "$REPOSITORY" ]
}

# The process number a link names, or nothing when the path is no link of this script's making.
named_by() {
    its=$(readlink "$1" 2>/dev/null || true)
    case "$its" in
        '' | *[!0-9]*) ;;
        *) printf '%s' "$its" ;;
    esac
}

# Takes the lock, or says who holds it and stops. A link whose holder is no longer a run of
# this repository was left by a run that was killed: it is taken over, by one run at a time.
lock() {
    tries=0
    # Where a folder lies, `ln` would make the link inside it and say it had made one: a folder
    # there, or a link that leads to one, is no lock of this script's, and nothing is made in it.
    until [ ! -d "$LOCK" ] && ln -s -n "$$" "$LOCK" 2>/dev/null; do
        holder=$(named_by "$LOCK")
        if [ -d "$LOCK" ] || [ -z "$holder" ]; then
            if [ -e "$LOCK" ] || [ -L "$LOCK" ]; then
                echo "$LOCK is there and is no lock this script made. Look at it, remove it, and run this again." >&2
                exit 1
            fi
            # It went between the two looks: the run that held it has just ended.
        elif runs_here "$holder"; then
            echo "Another ./test-all.sh is running (process $holder): it would lose its databases to this one." >&2
            echo "Wait for it to end, and run this again." >&2
            exit 1
        elif [ ! -d "$LOCK.taking" ] && ln -s -n "$$" "$LOCK.taking" 2>/dev/null; then
            # The one run that may remove a lock that was left. It removes the link it judged,
            # and no other: a run that took the lock meanwhile keeps it.
            if [ "$(named_by "$LOCK")" = "$holder" ]; then
                rm -f "$LOCK"
            fi
            rm -f "$LOCK.taking"
        else
            taking=$(named_by "$LOCK.taking")
            if [ -n "$taking" ] && ! runs_here "$taking"; then
                echo "A run was killed while it took over a lock that was left: $LOCK.taking names process $taking, which is gone." >&2
                echo "Remove $LOCK.taking and $LOCK, and run this again." >&2
                exit 1
            fi
        fi
        tries=$((tries + 1))
        if [ "$tries" -gt 50 ]; then
            echo "The lock $LOCK could not be taken: other runs keep taking it. Run this again." >&2
            exit 1
        fi
        [ "$tries" -lt 3 ] || sleep 1
    done
    locked=yes
}
# Gives the lock back, if this run holds it.
unlock() {
    if [ -n "$locked" ] && [ "$(named_by "$LOCK")" = "$$" ]; then
        rm -f "$LOCK"
    fi
    locked=
}
