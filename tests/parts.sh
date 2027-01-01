#!/bin/sh
# Checks that no step of ./test-all.sh falls between its parts: ./tests/parts.sh
#
# The script can be run in parts, each by itself, and a step that none of them ran would be
# missed without a word. This runs a copy of the script in an empty folder, where everything it
# calls is a stand-in that writes down how it was called: once whole and once for each part. What
# the parts ran together has to be what the whole ran, and none of the tests may be in two of them. Each part
# has to ask for the servers that its job in .github/workflows/ci.yml starts, for every one of them and for no other. Then a
# step is left without a part, and another is added that says none: both have to stop the script before it has run anything.
# And a server ends while it is asked, by each program that asks one: that has to be the reason the script gives.
set -eu
unset CDPATH E2E_DATABASE E2E_DATABASE_URL
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM
mkdir "$work/e2e" "$work/tests" "$work/tests/waits" "$work/bin"
cp test-all.sh Cargo.lock "$work/"
cp tests/databases.yml tests/lock.sh "$work/tests/"
WORK=$work
export WORK

# Writes down its name, what it was given and which databases it was told, and does nothing. If what it wrote down fits
# $ASKS, its answer is $SAYS, and the server $ENDS ends: at once, or a moment after an answer that isn't 0.
cat >"$work/bin/stand-in" <<'STANDIN'
#!/bin/sh
line="$(basename "$0") $* | ${MEDIA_TEST_DATABASE_URL:-} ${MEDIA_TEST_MB3_DATABASE_URL:-} ${MEDIA_TEST_STORE_REQUIRED:-}"
printf '%s\n' "$line" >>"$WORK/ran"
if [ -n "${ASKS:-}" ] && printf '%s\n' "$line" | grep -qE "$ASKS"; then
    [ "$SAYS" -eq 0 ] && when=ended || when=ending
    echo "$ENDS" >"$WORK/$when"
    exit "$SAYS"
fi
STANDIN
# That moment is over when somebody has waited for it, and nobody here has to.
cat >"$work/bin/sleep" <<'STANDIN'
#!/bin/sh
[ ! -f "$WORK/ending" ] || mv "$WORK/ending" "$WORK/ended"
STANDIN
# The start script refuses what the script checks that it refuses.
cat >"$work/e2e/serve.sh" <<'STANDIN'
#!/bin/sh
if [ -n "${E2E_DATABASE_URL:-}" ]; then echo "E2E_DATABASE_URL is not read" >&2; exit 1; fi
echo "E2E_DATABASE is one of sqlite, postgres, mysql or mariadb" >&2
exit 1
STANDIN
# Nothing listens on any port.
printf '#!/bin/sh\nexit 1\n' >"$work/bin/lsof"
# The servers named in $UP run and hold nothing, and there is no other.
cat >"$work/bin/docker" <<'STANDIN'
#!/bin/sh
for word in "$@"; do
    case "$word" in media-tests-*-1) ;; *) continue ;; esac
    server=${word#media-tests-}
    server=${server%-1}
    echo "$server" >>"$WORK/asked"
    case " $UP " in *" $server "*) ;; *) exit 1 ;; esac
done
case "$*" in
    *ExitCode*) echo "the last words of $server"; exit ;;
esac
case "$1" in
    compose) exec "$WORK/bin/compose" "$@" ;;
    inspect) if [ "$(cat "$WORK/ended" 2>/dev/null)" = "$server" ]; then echo exited; else echo "running healthy"; fi ;;
    logs) echo "the last words of $server" ;;
    network) echo 172.31.96.0/24 ;;
    port) sed -n "/^  $server:\$/,/healthcheck:/s/.*\"\(127.0.0.1:[0-9]*\):$3\".*/\1/p" tests/databases.yml ;;
esac
STANDIN
cat >"$work/bin/git" <<'STANDIN'
#!/bin/sh
case "$*" in "rev-parse --short HEAD") echo abc1234 ;; esac
STANDIN
chmod +x "$work/bin/"* "$work/e2e/serve.sh"
for tool in cargo compose curl npm npx python3; do ln -s stand-in "$work/bin/$tool"; done
for file in built locked oldest-rust parts proxied proxy waits/depth waits/moves waits/places waits/slow waits/stops waits/waits; do
    ln -s "$work/bin/stand-in" "$work/tests/$file.sh"
done

# Runs the copy with the options given. What it said is in $work/said, the steps it named in
# $work/steps, and what it ran in $work/ran.
run() {
    rm -f "$work/ran" "$work/asked" "$work/ended" "$work/ending"
    : >"$work/ran"
    : >"$work/asked"
    status=0
    PATH="$work/bin:$PATH" "$work/test-all.sh" "$@" >"$work/said" 2>&1 || status=$?
    grep '^== ' "$work/said" >"$work/steps" || true
}
fail() {
    echo "tests/parts.sh: $1" >&2
    sed 's/^/    /' "$work/said" >&2
    exit 1
}

parts=$(sed -n "s/^PARTS='\(.*\)'$/\1/p" test-all.sh)
[ -n "$parts" ] || { : >"$work/said"; fail "test-all.sh names no parts"; }
# The jobs on GitHub are the parts, each with the servers it starts.
jobs=$(sed -n 's/^ *- { part: \([a-z0-9-]*\), servers: .*$/\1/p' .github/workflows/ci.yml | tr '\n' ' ')
[ "${jobs% }" = "$parts" ] || { : >"$work/said"; fail "the jobs of .github/workflows/ci.yml ($jobs) aren't the parts of test-all.sh ($parts)"; }
starts() { sed -n "s/^ *- { part: $1, servers: '*\([a-z0-9 ]*\)'* }$/\1/p" .github/workflows/ci.yml; }
lines() { printf '%s\n' "$@" | sort -u; }
# The servers there are: all of them, until a part is run with those of its own job.
all=$(sed -n '/^services:/,$s/^  \([a-z0-9]*\):$/\1/p' tests/databases.yml | tr '\n' ' ')
UP=$all
export UP

run
[ "$status" -eq 0 ] || fail "the whole script ended with $status"
grep -qxF "All checks passed." "$work/said" || fail "the whole script doesn't say its word"
# shellcheck disable=SC2086 # Each server is a line of its own.
[ "$(sort -u "$work/asked")" = "$(lines $all)" ] || fail "the whole script asked for $(sort -u "$work/asked" | tr '\n' ' '), and there are $all"
for what in steps ran; do sort -u "$work/$what" >"$work/whole.$what"; : >"$work/together.$what"; done
for part in $parts; do
    # The store is started with any of them.
    UP="$(starts "$part") minio"
    run --part "$part"
    [ "$status" -eq 0 ] || fail "the part $part ended with $status"
    grep -qxF "Part $part of test-all.sh passed, on commit abc1234." "$work/said" || fail "the part $part doesn't say its name and the commit"
    # shellcheck disable=SC2086 # As above.
    [ "$(sort -u "$work/asked")" = "$(lines $UP)" ] || fail "the part $part asked for $(sort -u "$work/asked" | tr '\n' ' '), and its job starts $UP"
    for what in steps ran; do
        sort -u "$work/$what" >"$work/this"
        ! cmp -s "$work/this" "$work/whole.$what" || fail "the part $part is the whole script"
        cat "$work/this" >>"$work/together.$what"
        cp "$work/this" "$work/$part.$what"
    done
done
for what in steps ran; do
    sort -u "$work/together.$what" >"$work/this"
    if ! diff "$work/whole.$what" "$work/this" >"$work/said"; then fail "the parts together ran something else than the whole script (<) did"; fi
done
# What every part needs is run in each. A test is run in one.
grep -E '^(cargo|npx playwright|python3|(depth|moves|places|slow|stops|waits)\.sh) ' "$work/together.ran" | sort | uniq -d >"$work/said"
[ ! -s "$work/said" ] || fail "more than one part ran these"
# The name before the hyphen stands for all the parts that begin with it.
# shellcheck disable=SC2086 # Each part is a line of its own.
for group in $(printf '%s\n' $parts | sed -n 's/-.*//p' | sort -u); do
    UP="$(for part in $(printf '%s\n' $parts | grep "^$group-"); do starts "$part"; done | sort -u | tr '\n' ' ') minio"
    run --part "$group"
    [ "$status" -eq 0 ] || fail "the part $group ended with $status"
    for what in steps ran; do
        sort -u "$work/$group"-*."$what" >"$work/its.$what"
        sort -u "$work/$what" >"$work/this"
        if ! diff "$work/its.$what" "$work/this" >"$work/said"; then fail "the part $group ran something else than its own parts (<) did"; fi
    done
done

# A server that ended is the reason, whatever was said by what asked it, and no reason while it stands. What asks one is
# known by the server's name or port in what it was given, and tried in the part that runs it. The two copies are on the
# servers by their own files.
export ASKS ENDS SAYS
port_of() { sed -n "/^  $1:\$/,/healthcheck:/s/.*\"127.0.0.1:\([0-9]*\):.*/\1/p" tests/databases.yml; }
# Runs <part>, in which <server> ends, and holds that it is the reason.
ends() {
    ENDS=$2
    run --part "$1"
    [ "$status" -eq 1 ] && grep -qx "the last words of $2" "$work/said" &&
        grep -q "^The server media-tests-$2-1 ended while this step ran, and that is why the step failed\." "$work/said" ||
        fail "$2 ended while it was asked by what fits \"$ASKS\" and said $SAYS, and that isn't the reason"
}
for part in $parts; do
    UP="$(starts "$part") minio"
    for server in sqlite $(starts "$part"); do
        its=" $server |:$(port_of "$server")/"
        case "$part $server" in
            "copies-stack postgres") asking='^compose .* up
^python3 ' ;;
            "rust sqlite") asking="^cargo test .*\|   1\$
$(sed -n 's/^\([a-z]*\)\.sh sqlite .*/^\1.sh sqlite /p' "$work/rust.ran")" ;;
            *" sqlite") continue ;;
            *) asking=$(grep -E "$its" "$work/$part.ran" | cut -d' ' -f1 | sort -u | sed "s#.*#^&.*($its)#") ;;
        esac
        [ -n "$asking" ] || fail "nothing asks $server in the part $part"
        while IFS= read -r ASKS <&3; do
            SAYS=7
            if [ "$server" = sqlite ]; then ends "$part" minio; else ends "$part" "$server"; fi
            # The scripts are run in one way, which is tried with cargo in all its cases.
            case "$ASKS" in *.sh*) continue ;; esac
            # Each asks the store too.
            SAYS=0
            ends "$part" minio
            [ "$server" != sqlite ] || continue
            ends "$part" "$server"
            SAYS=7
            ENDS=
            run --part "$part"
            [ "$status" -eq 7 ] && ! grep -q 'ended while' "$work/said" || fail "$server stands, and what fits \"$ASKS\" failed for a reason of its own"
        done 3<<LIST
$asking
LIST
    done
done
ASKS=
UP=$all

# What is no part is refused, and so is more than one: the others would be left out without a word.
for asked in '' nothing every "$parts"; do
    run --part "$asked"
    [ "$status" -eq 2 ] && grep -q '^usage: ' "$work/said" && [ ! -s "$work/ran" ] || fail "--part '$asked' wasn't refused"
done
run --part
[ "$status" -eq 2 ] && grep -q '^usage: ' "$work/said" || fail "--part without a name wasn't refused"
# shellcheck disable=SC2086 # Each part is an argument of its own here.
run --part $parts
[ "$status" -eq 2 ] && grep -q '^usage: ' "$work/said" || fail "--part with two names wasn't refused"

# A step without a part stops the script before it has run anything, whichever way it is run.
stopped() {
    # shellcheck disable=SC2086 # As above.
    for option in '' --quick $(printf -- '--part=%s ' $parts); do
        case "$option" in --part=*) run --part "${option#--part=}" ;; '') run ;; *) run "$option" ;; esac
        [ "$status" -eq 1 ] && [ ! -s "$work/ran" ] && grep -qF "$1" "$work/said" || fail "$2 didn't stop the script (${option:-whole})"
    done
}
sed 's/^\( *\)"The crate as it is packed"/\1"-"/' test-all.sh >"$work/test-all.sh"
! cmp -s test-all.sh "$work/test-all.sh" || fail "there is no step to take the part of"
stopped 'The step "The crate as it is packed" is in no part' "a step whose part was taken away"
{ cat test-all.sh; printf '\nstep "Something new on $name"\necho new\n'; } >"$work/test-all.sh"
stopped 'The step "Something new on $name" is in no part' "a new step that says no part"
