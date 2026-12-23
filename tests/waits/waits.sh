#!/bin/sh
# Changes that wait, on a real server: ./tests/waits/waits.sh postgres|mysql|mariadb
#
# The Rust tests run each in one transaction on one connection, so they can't make one request
# wait for another. Here the example site runs as a program of its own, on the database named
# media_waits on one of the three servers of tests/databases.yml, and tests/waits/waits.py holds
# rows from a second connection while requests wait for them: a person who is changed while
# their change waits is refused, and a size written while its file is deleted is not left behind.
#
# It empties the database it runs on, so where it runs is not something it can be told: the
# server is one of three names, and the address of each is written below. `./test-all.sh` makes
# and drops that database and runs this for each server. The site is started in a folder of
# this script's own (tests/waits/.run), with a .env made of the lines below and none of the
# shell's variables, on 127.0.0.1:8963, and stopped when the test ends.
set -eu
unset CDPATH
cd "$(dirname "$0")"
here=$(pwd)
run="$here/.run"
PORT=8963

case "${1:-}" in
    postgres)
        connection=postgres
        url="postgres://postgres@127.0.0.1:54961/media_waits"
        ;;
    mysql)
        connection=mysql
        url="mysql://root@127.0.0.1:33961/media_waits"
        ;;
    mariadb)
        connection=mariadb
        url="mariadb://root@127.0.0.1:33962/media_waits"
        ;;
    *)
        echo "usage: ./tests/waits/waits.sh postgres|mysql|mariadb (the servers of tests/databases.yml)" >&2
        exit 2
        ;;
esac
if lsof -nP -iTCP:$PORT -sTCP:LISTEN >/dev/null 2>&1; then
    echo "Something is already listening on port $PORT, which this test uses." >&2
    exit 1
fi

# Built, and found where cargo says it built it.
bin=$(cd ../../site && "$here/../../e2e/build.sh" media-site)

# The application's folder: made new each time, so nothing in it is left from another run.
rm -rf "$run"
mkdir -p "$run/storage/app/public"
# Eight places for uploads on their way, where a copy has four unless told: the test fills the
# four turns a copy has for looking at uploads and needs a fifth upload let in to wait for one.
cat > "$run/.env" <<ENV
APP_NAME="Media Site"
APP_ENV=local
APP_KEY=
APP_DEBUG=false
APP_URL=http://127.0.0.1:$PORT
LOG_CHANNEL=stderr
LOG_LEVEL=warn
DB_CONNECTION=$connection
DATABASE_URL=$url
SESSION_DRIVER=database
CACHE_STORE=database
QUEUE_CONNECTION=database
MAIL_MAILER=log
BCRYPT_ROUNDS=4
ADMIN_UPLOADS_AT_ONCE=8
ENV
cd "$run"

# The test accounts' password, made up for this run and handed on through the environment.
WAITS_PASSWORD=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
site() {
    env -i PATH="$PATH" HOME="$HOME" E2E_PASSWORD="$WAITS_PASSWORD" "$bin" "$@"
}
site key:generate >/dev/null
site migrate:fresh --force >/dev/null
site e2e:seed >/dev/null

served=
stop() {
    status=$?
    trap - EXIT INT TERM
    if [ -n "$served" ]; then
        kill "$served" 2>/dev/null || true
        wait "$served" 2>/dev/null || true
    fi
    exit "$status"
}
trap stop EXIT
trap 'exit 130' INT TERM
env -i PATH="$PATH" HOME="$HOME" "$bin" serve --host 127.0.0.1 --port "$PORT" > "$run/site.log" 2>&1 &
served=$!
tries=0
until curl -s -o /dev/null -f "http://127.0.0.1:$PORT/up"; do
    tries=$((tries + 1))
    if [ "$tries" -gt 60 ] || ! kill -0 "$served" 2>/dev/null; then
        echo "The site didn't answer on port $PORT." >&2
        tail -n 20 "$run/site.log" >&2 || true
        exit 1
    fi
    sleep 1
done

status=0
WAITS_PASSWORD="$WAITS_PASSWORD" WAITS_SITE="$bin" WAITS_FOLDER="$run" python3 "$here/waits.py" "$1" || status=$?
if [ "$status" -ne 0 ]; then
    tail -n 30 "$run/site.log" | cut -c1-300 >&2 || true
fi
exit "$status"
