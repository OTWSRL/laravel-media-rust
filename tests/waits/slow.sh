#!/bin/sh
# A store that is slow: ./tests/waits/slow.sh sqlite|postgres|mysql|mariadb
#
# A bucket in another region takes seconds to take a file. Here the example site keeps its files
# in the test servers' store, MinIO, and reaches it through a proxy of this test's own that hands
# a file on at one megabyte a second. tests/waits/slow.py then asks what everyone else gets while
# one person's file is on its way, and what becomes of an upload whose sender is changed
# meanwhile, whose sender hangs up, and whose session the database ends.
#
# On SQLite the library keeps no file in a bucket, so there the site keeps its files in a folder
# of its own, and what is asked is what becomes of an upload whose sender is changed while the
# upload waits for the database's one writer.
#
# It empties the database it runs on, so where it runs is not something it can be told: a file of
# its own for SQLite, or the database named media_waits on one of the three servers of
# tests/databases.yml, at the address written below. `./test-all.sh` makes and drops that
# database and runs this for each of the four. The site is started in a folder of this script's
# own (tests/waits/.run-slow), with a .env made of the lines below and none of the shell's
# variables, on 127.0.0.1:8963; the proxy listens on 127.0.0.1:9963. Both are stopped when the
# test ends, and the folder of the bucket this run wrote to is emptied.
#
# The store's key and secret are asked of the store's container, as ./test-all.sh asks, and
# reach the site through its environment: they are in no file and on no command line.
set -eu
unset CDPATH
cd "$(dirname "$0")"
here=$(pwd)
run="$here/.run-slow"
PORT=8963
SLOW=9963

case "${1:-}" in
    sqlite)
        connection=sqlite
        url="sqlite://storage/app/waits.sqlite?mode=rwc"
        ;;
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
        echo "usage: ./tests/waits/slow.sh sqlite|postgres|mysql|mariadb (the servers of tests/databases.yml)" >&2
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
folder="slow$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')"
# The application's folder: made new each time, so nothing in it is left from another run.
rm -rf "$run"
mkdir -p "$run/storage/app"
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
ENV
# On the three servers the files go to the store, through the proxy. On SQLite the library keeps
# its files on this server's disk and in no bucket: there the site would not start with these.
if [ "$connection" != sqlite ]; then
    cat >> "$run/.env" <<ENV
MEDIA_DISK=s3
AWS_BUCKET=media-tests
AWS_ENDPOINT=http://127.0.0.1:$SLOW
AWS_URL=http://127.0.0.1:9961/media-tests
AWS_USE_PATH_STYLE_ENDPOINT=true
AWS_DEFAULT_REGION=us-east-1
AWS_PREFIX=$folder/
ENV
else
    mkdir -p "$run/storage/app/public"
fi

# Removes this run's folder of the bucket, by its own name and nothing shorter.
emptied() {
    status=$?
    trap - EXIT INT TERM
    case "$folder" in
        slow[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]*)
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
WAITS_SITE="$bin" WAITS_FOLDER="$run" WAITS_BUCKET_FOLDER="$folder" python3 "$here/slow.py" "$1"
