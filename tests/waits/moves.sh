#!/bin/sh
# The library's files moved from one storage to another: ./tests/waits/moves.sh postgres|mysql|mariadb
#
# `media:move` as a program of its own, against the example site: killed at each of its steps and run again, two of
# it at once, beside uploads, deletions and saves, and to a store that is full, refuses, or answers with another
# file than it was given. The files go from the site's folder to a bucket and back, and tests/waits/moves.py
# compares them, and the rows of both tables, after each.
#
# It empties the database it runs on, so where it runs is not something it can be told: the database named
# media_waits on one of the three servers of tests/databases.yml, at the address written below. `./test-all.sh`
# makes and drops that database and runs this for each of the three. The site is started in a folder of this
# script's own (tests/waits/.run-moves), with a .env made of the lines below and none of the shell's variables, on
# 127.0.0.1:8963; a proxy in front of the store listens on 127.0.0.1:9963. Both are stopped when the test ends, and
# the folder of the bucket this run wrote to is emptied. (On SQLite the library keeps no file in a bucket: there
# tests/moving.rs moves files between two folders.)
#
# The store's key and secret are asked of the store's container, as ./test-all.sh asks, and
# reach the site through its environment: they are in no file and on no command line.
set -eu
unset CDPATH
cd "$(dirname "$0")"
here=$(pwd)
run="$here/.run-moves"
PORT=8963
SLOW=9963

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
        echo "usage: ./tests/waits/moves.sh postgres|mysql|mariadb (the servers of tests/databases.yml)" >&2
        exit 2
        ;;
esac
for port in $PORT $SLOW; do
    if lsof -nP -iTCP:$port -sTCP:LISTEN >/dev/null 2>&1; then
        echo "Something is already listening on port $port, which this test uses." >&2
        exit 1
    fi
done
listens=$(docker port media-tests-minio-1 9000 2>/dev/null || true)
if [ "$listens" != "127.0.0.1:9961" ]; then
    echo "The test servers' store isn't running on 127.0.0.1:9961. Start the servers with: ./tests/servers.sh up" >&2
    exit 1
fi

# Built, and found where cargo says it built it.
bin=$(cd ../../site && "$here/../../e2e/build.sh" media-site)

# This run's own folder of the bucket, by a name nothing else has.
folder="slowmoves$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')"
# The application's folder: made new each time, so nothing in it is left from another run. New files go to the store,
# through the proxy; tests/waits/moves.py starts the site with MEDIA_DISK=public where they are to go to the folder.
rm -rf "$run"
mkdir -p "$run/storage/app/public"
cat > "$run/.env" <<ENV
APP_NAME="Media Site"
APP_ENV=local
APP_KEY=
APP_DEBUG=false
APP_URL=http://127.0.0.1:$PORT
LOG_CHANNEL=stderr
LOG_LEVEL=info
DB_CONNECTION=$connection
DATABASE_URL=$url
SESSION_DRIVER=database
CACHE_STORE=database
QUEUE_CONNECTION=database
MAIL_MAILER=log
BCRYPT_ROUNDS=4
MEDIA_DISK=s3
AWS_BUCKET=media-tests
AWS_ENDPOINT=http://127.0.0.1:$SLOW
AWS_URL=http://127.0.0.1:9961/media-tests
AWS_USE_PATH_STYLE_ENDPOINT=true
AWS_DEFAULT_REGION=us-east-1
AWS_PREFIX=$folder/
ENV

# Removes this run's folder of the bucket, by its own name and nothing shorter.
emptied() {
    status=$?
    trap - EXIT INT TERM
    case "$folder" in
        slowmoves[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]*)
            docker exec media-tests-minio-1 sh -c '
                export MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000"
                mc rm --quiet --recursive --force "store/media-tests/$1/" >/dev/null 2>&1 || true
            ' sh "$folder" || true
            ;;
    esac
    exit "$status"
}
trap emptied EXIT
trap 'exit 130' INT TERM

# The store's key and secret, asked of its container unless ./test-all.sh has asked already.
store() { docker inspect media-tests-minio-1 --format '{{range .Config.Env}}{{println .}}{{end}}' | sed -n "s/^$1=//p"; }
MEDIA_TEST_STORE_KEY=${MEDIA_TEST_STORE_KEY:-$(store MINIO_ROOT_USER)}
MEDIA_TEST_STORE_SECRET=${MEDIA_TEST_STORE_SECRET:-$(store MINIO_ROOT_PASSWORD)}
# The test accounts' password, made up for this run.
WAITS_PASSWORD=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
export MEDIA_TEST_STORE_KEY MEDIA_TEST_STORE_SECRET WAITS_PASSWORD
WAITS_SITE="$bin" WAITS_FOLDER="$run" WAITS_BUCKET_FOLDER="$folder" python3 "$here/moves.py" "$1"
