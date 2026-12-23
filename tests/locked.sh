#!/bin/sh
# Checks the lock of ./test-all.sh (tests/lock.sh): ./tests/locked.sh
#
# In a folder of its own, laid out as this repository is: a copy of tests/lock.sh, and stand-ins
# for a run that are scripts named test-all.sh and started in that folder, since that is what
# the lock knows a run by. Never at the real lock's place: a run that is going on keeps its lock.
set -eu
unset CDPATH
cd "$(dirname "$0")/.."
ROUNDS=${MEDIA_TESTS_LOCK_ROUNDS:-60}
work=$(cd "$(mktemp -d)" && pwd -P)
started=
tidy() {
    for one in $started; do
        kill "$one" 2>/dev/null || true
        wait "$one" 2>/dev/null || true
    done
    rm -rf "$work"
}
trap tidy EXIT
mkdir "$work/tests" "$work/elsewhere"
cp tests/lock.sh "$work/tests/lock.sh"
mkfifo "$work/never"
cd "$work"
lock_here="$work/tests/.test-all.lock"

# A run that is alive: a process whose command is a script named test-all.sh, started in this
# folder. It waits at a pipe nobody writes to, so it starts no process of its own, and ends when
# it is told to.
printf '#!/bin/sh\nread nothing < "%s"\n' "$work/never" > "$work/test-all.sh"
# A run that takes the lock itself and then waits the same way, saying that it holds it.
# One that is refused says so as it ends.
mkdir "$work/takes"
cat > "$work/takes/test-all.sh" <<RUN
#!/bin/sh
cd "$work"
trap 'echo "\$\$" >> "$work/over"' EXIT
. ./tests/lock.sh
lock
echo "\$\$" >> "$work/held"
read nothing < "$work/never"
RUN
# The same script in another project's folder: a stranger of the same name.
cp "$work/test-all.sh" "$work/elsewhere/test-all.sh"

alive() {
    sh "$work/test-all.sh" &
    started="$started $!"
    holder=$!
}
ended() {
    kill "$1" 2>/dev/null || true
    wait "$1" 2>/dev/null || true
}
# Waits until a run that takes the lock itself has said that it holds it or has ended, refused:
# never for a run that goes on holding a lock it should not have.
settled() {
    tries=0
    until [ -s "$work/held" ] || [ -s "$work/over" ]; do
        tries=$((tries + 1))
        [ "$tries" -lt 400 ] || { echo "A run neither took the lock nor ended." >&2; exit 1; }
        sleep 0.05
    done
}
# Waits until the lock's functions can see where a stand-in was started: until then it is a
# process that has not yet become the script.
until_seen() {
    tries=0
    until ps -p "$1" -o command= 2>/dev/null | grep -q 'test-all\.sh'; do
        tries=$((tries + 1))
        [ "$tries" -lt 100 ] || { echo "A stand-in for a run never started." >&2; exit 1; }
        sleep 0.05
    done
}

# 1. Beside a run that is alive, a second run is refused, and the lock is still the first one's.
alive
until_seen "$holder"
ln -s "$holder" "$lock_here"
if said=$(sh -c '. ./tests/lock.sh; lock; echo took it' 2>&1); then
    echo "A second run took the lock beside a run that is alive: $said" >&2
    exit 1
fi
case "$said" in
    "Another ./test-all.sh is running (process $holder)"*) ;;
    *) echo "The refusal doesn't name the run that holds the lock: $said" >&2; exit 1 ;;
esac
if [ "$(readlink "$lock_here")" != "$holder" ]; then
    echo "A refused run changed the lock." >&2
    exit 1
fi
# And a run that doesn't hold the lock doesn't give it back.
sh -c '. ./tests/lock.sh; unlock'
if [ "$(readlink "$lock_here" 2>/dev/null)" != "$holder" ]; then
    echo "A run that didn't hold the lock removed it." >&2
    exit 1
fi

# The stand-in for a run has no process of its own: one would go on after it, and after this test.
if [ -n "$(pgrep -P "$holder" || true)" ]; then
    echo "The stand-in for a run started a process of its own, which is left when the run is ended." >&2
    exit 1
fi

# 2. The first run is killed and leaves its lock behind: the next run takes it over, holds it
# under its own number, and removes it when it ends.
ended "$holder"
said=$(sh -c '. ./tests/lock.sh; lock; echo "held by $(readlink "$LOCK") as $$"; unlock; [ ! -L "$LOCK" ] && echo gone')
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

# 3. A lock whose number is another program's (the number was given out again) is taken over too:
# this test's own number, which is no test-all.sh.
ln -s "$$" "$lock_here"
said=$(sh -c '. ./tests/lock.sh; lock; unlock; [ ! -L "$LOCK" ] && echo gone' 2>&1) || true
if [ "$said" != "gone" ]; then
    echo "A lock held by a process that is no test-all.sh was not taken over: $said" >&2
    exit 1
fi
# And the number of a stranger of the same name: a test-all.sh that is alive, started in another
# project's folder.
(cd "$work/elsewhere" && exec sh ./test-all.sh) &
stranger=$!
started="$started $stranger"
until_seen "$stranger"
ln -s "$stranger" "$lock_here"
said=$(sh -c '. ./tests/lock.sh; lock; unlock; [ ! -L "$LOCK" ] && echo gone' 2>&1) || true
ended "$stranger"
if [ "$said" != "gone" ]; then
    echo "A lock that names another project's test-all.sh was not taken over: $said" >&2
    exit 1
fi

# 4. What is at the lock's place and is no link of this script's making is left as it is.
mkdir "$lock_here"
if said=$(sh -c '. ./tests/lock.sh; lock; echo took it' 2>&1); then
    echo "A run started though a folder lies where its lock goes: $said" >&2
    exit 1
fi
rmdir "$lock_here"
ln -s "not a number" "$lock_here"
if said=$(sh -c '. ./tests/lock.sh; lock; echo took it' 2>&1) || [ "$(readlink "$lock_here")" != "not a number" ]; then
    echo "A run took over a link that names no process: $said" >&2
    exit 1
fi
rm -f "$lock_here"

# 5. Runs that start in the same instant: one holds the lock, and every other is refused. Many
# rounds, with nothing there and with a lock left by a run that is gone.
round=0
while [ "$round" -lt "$ROUNDS" ]; do
    round=$((round + 1))
    : > "$work/held"
    : > "$work/over"
    rm -f "$lock_here"
    if [ $((round % 2)) -eq 0 ]; then
        # A number no process has: left by a run that was killed.
        ln -s 99999999 "$lock_here"
    fi
    runs=
    for one in 1 2 3 4; do
        (cd "$work/takes" && exec sh ./test-all.sh) >/dev/null 2>&1 &
        runs="$runs $!"
    done
    started="$started $runs"
    # Every run has either said that it holds the lock or ended, refused.
    tries=0
    while :; do
        holding=$(wc -l < "$work/held" | tr -d ' ')
        over=$(wc -l < "$work/over" | tr -d ' ')
        if [ $((holding + over)) -ge 4 ]; then break; fi
        tries=$((tries + 1))
        [ "$tries" -lt 600 ] || { echo "Round $round: runs that started together neither took the lock nor ended." >&2; exit 1; }
        sleep 0.05
    done
    if [ "$holding" != 1 ]; then
        echo "Round $round: $holding runs that started in the same instant hold the lock, and one should." >&2
        exit 1
    fi
    if [ "$(readlink "$lock_here")" != "$(cat "$work/held")" ]; then
        echo "Round $round: the lock names $(readlink "$lock_here"), and the run that says it holds it is $(cat "$work/held")." >&2
        exit 1
    fi
    for one in $runs; do
        ended "$one"
    done
    started=
done
rm -f "$lock_here"

# 6. While one run takes over a lock that was left, a second leaves that lock alone. The run that
# takes over is a stand-in that holds the takeover's own link; the lock is one left by a dead run.
alive
taker=$holder
until_seen "$taker"
: > "$work/held"
: > "$work/over"
ln -s 99999999 "$lock_here"
ln -s "$taker" "$lock_here.taking"
(cd "$work/takes" && exec sh ./test-all.sh) >/dev/null 2>"$work/said" &
second=$!
started="$started $second"
sleep 2
if [ "$(readlink "$lock_here" 2>/dev/null)" != 99999999 ] || [ -s "$work/held" ]; then
    echo "A run removed a lock that another run was taking over: the lock names '$(readlink "$lock_here" 2>/dev/null)'." >&2
    exit 1
fi
# The takeover ends with the first run holding the lock: the second is refused, by that run's number.
rm -f "$lock_here"
ln -s "$taker" "$lock_here"
rm -f "$lock_here.taking"
settled
if [ "$(readlink "$lock_here")" != "$taker" ] || [ -s "$work/held" ] || ! grep -q "Another ./test-all.sh is running (process $taker)" "$work/said"; then
    echo "A run that waited for a takeover was not refused by the run that took the lock: $(cat "$work/said")" >&2
    exit 1
fi
rm -f "$lock_here"

# 7. A run that takes a lock over removes the link it judged, and no other. A copy of the lock's
# functions waits two seconds where the real ones go straight on, between making the takeover's
# link and removing the lock; in that wait the lock that was left is replaced by a live run's.
mkdir "$work/paused" "$work/paused/tests"
sed 's/^            # The one run that may remove a lock that was left\..*$/            sleep 2/' tests/lock.sh > "$work/paused/tests/lock.sh"
if [ "$(grep -c '^            sleep 2$' "$work/paused/tests/lock.sh")" != 1 ]; then
    echo "The copy of tests/lock.sh that waits could not be made: the line it waits at is no longer there." >&2
    exit 1
fi
cat > "$work/paused/test-all.sh" <<RUN
#!/bin/sh
cd "$work/paused"
trap 'echo "\$\$" >> "$work/over"' EXIT
. ./tests/lock.sh
lock
echo "\$\$" >> "$work/held"
read nothing < "$work/never"
RUN
: > "$work/held"
: > "$work/over"
ln -s 99999999 "$work/paused/tests/.test-all.lock"
(cd "$work/paused" && exec sh ./test-all.sh) >/dev/null 2>"$work/said" &
second=$!
started="$started $second"
sleep 1
# The live run: a test-all.sh started in the copy's own folder.
(cd "$work/paused" && exec sh "$work/test-all.sh") &
live=$!
started="$started $live"
until_seen "$live"
rm -f "$work/paused/tests/.test-all.lock"
ln -s "$live" "$work/paused/tests/.test-all.lock"
settled
if [ "$(readlink "$work/paused/tests/.test-all.lock" 2>/dev/null)" != "$live" ] || [ -s "$work/held" ]; then
    echo "A run that took over a lock removed the lock a live run had taken meanwhile: the lock names '$(readlink "$work/paused/tests/.test-all.lock" 2>/dev/null)', and held says '$(cat "$work/held")'." >&2
    exit 1
fi
ended "$live"
ended "$taker"

echo "One ./test-all.sh at a time: a second is refused while the first is alive ($ROUNDS rounds of four at once)."
