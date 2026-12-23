#!/bin/sh
# The Media Settings screen on a real server: ./tests/waits/places.sh postgres|mysql|mariadb
#
# What two administrators do to the places at once, and what becomes of a change whose sender
# loses the right while it waits, can't be made by the Rust tests: each of those runs in one
# transaction on one connection. Here the example site runs as a program of its own, on the
# database named media_waits on one of the three servers of tests/databases.yml, with the test
# servers' store, MinIO, named as a service of the operator's own, and tests/waits/places.py
# holds rows from a second connection while changes of the places wait for them.
#
# It empties the database it runs on, so where it runs is not something it can be told: the
# server is one of three names, and the address of each is written below. `./test-all.sh` makes
# and drops that database and runs this for each server. The site is started in a folder of
# this script's own (tests/waits/.run-places), with a .env made of the lines below and none of
# the shell's variables, on 127.0.0.1:8963, and stopped when the test ends; the folder of the
# bucket this run wrote to is emptied.
#
# The store's key and secret are asked of the store's container, as ./test-all.sh asks, and
# reach the test through its environment: they are in no file and on no command line.
set -eu
unset CDPATH
cd "$(dirname "$0")"
here=$(pwd)
run="$here/.run-places"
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
        echo "usage: ./tests/waits/places.sh postgres|mysql|mariadb (the servers of tests/databases.yml)" >&2
        exit 2
        ;;
esac
if lsof -nP -iTCP:$PORT -sTCP:LISTEN >/dev/null 2>&1; then
    echo "Something is already listening on port $PORT, which this test uses." >&2
    exit 1
fi
listens=$(docker port media-tests-minio-1 9000 2>/dev/null || true)
if [ "$listens" != "127.0.0.1:9961" ]; then
    echo "The test servers' store isn't running on 127.0.0.1:9961. Start the servers with: ./tests/servers.sh up" >&2
    exit 1
fi

# Built, and found where cargo says it built it.
bin=$(cd ../../site && "$here/../../e2e/build.sh" media-site)

# This run's own folder of the bucket, by a name nothing else has.
folder="places$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')"
# The application's folder: made new each time, so nothing in it is left from another run.
rm -rf "$run"
mkdir -p "$run/storage/app/public"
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
MEDIA_STORAGE_TRUSTED=http://127.0.0.1:9961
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
    # This run's folder of the bucket, by its own name and nothing shorter.
    case "$folder" in
        places[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]*)
            docker exec media-tests-minio-1 sh -c '
                export MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000"
                mc rm --quiet --recursive --force "store/media-tests/$1/" >/dev/null 2>&1 || true
            ' sh "$folder" || true
            ;;
    esac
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

# The store's key and secret, asked of its container unless ./test-all.sh has asked already.
store() { docker inspect media-tests-minio-1 --format '{{range .Config.Env}}{{println .}}{{end}}' | sed -n "s/^$1=//p"; }
MEDIA_TEST_STORE_KEY=${MEDIA_TEST_STORE_KEY:-$(store MINIO_ROOT_USER)}
MEDIA_TEST_STORE_SECRET=${MEDIA_TEST_STORE_SECRET:-$(store MINIO_ROOT_PASSWORD)}
export MEDIA_TEST_STORE_KEY MEDIA_TEST_STORE_SECRET
status=0
WAITS_PASSWORD="$WAITS_PASSWORD" WAITS_SITE="$bin" WAITS_FOLDER="$run" WAITS_BUCKET_FOLDER="$folder" \
    python3 "$here/places.py" "$1" || status=$?
if [ "$status" -ne 0 ]; then
    tail -n 30 "$run/site.log" | cut -c1-300 >&2 || true
fi
exit "$status"
