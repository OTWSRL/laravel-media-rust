#!/bin/sh
# How deep a deletion goes: ./tests/waits/depth.sh sqlite|postgres|mysql|mariadb
#
# A deletion through the library's screen, and Spatie's own command for clearing media, each
# run a long chain of calls for every file, and a program built without optimisation keeps more
# of each call on its stack than a released one. One version of this package ended the whole
# site there with a stack overflow, at the first deletion. So the largest deletions there are
# are run here against the site as cargo builds it for development: the most files one request
# may name, and the command over a library of three hundred, each with the stack a thread
# usually has and again with three quarters of it. tests/waits/depth.py asks that each is answered as
# done and that the site is still there, and says why the files are uploaded with the usual
# stack both times.
#
# It empties the database it runs on, so where it runs is not something it can be told: a file of
# its own for SQLite, or the database named media_waits on one of the three servers of
# tests/databases.yml. The site is started in a folder of this script's own (tests/waits/.run-depth),
# with a .env made of the lines below and none of the shell's variables, on 127.0.0.1:8963, with
# its files in that folder, and stopped when the test ends.
set -eu
unset CDPATH
cd "$(dirname "$0")"
here=$(pwd)
run="$here/.run-depth"
PORT=8963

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
        echo "usage: ./tests/waits/depth.sh sqlite|postgres|mysql|mariadb (the servers of tests/databases.yml)" >&2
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
# Places for uploads on their way: the test sends eight at a time, to fill the library quickly.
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

# The test accounts' password, made up for this run.
WAITS_PASSWORD=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
export WAITS_PASSWORD
WAITS_SITE="$bin" WAITS_FOLDER="$run" python3 "$here/depth.py" "$@"
