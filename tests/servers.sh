#!/bin/sh
# Starts, or removes, what the tests run on besides SQLite and a folder: PostgreSQL, MySQL,
# MariaDB and MinIO, the Compose project `media-tests` of tests/databases.yml.
#
#   ./tests/servers.sh up               start them and make the store's buckets
#   ./tests/servers.sh up <server>...   start those alone, by their names in the file, and the store
#   ./tests/servers.sh down             remove them, with everything they hold
#
# `./test-all.sh` uses them and never starts or removes them: that is this script's, run by a
# person. `up` starts only where nothing of the project exists, and `down` removes the
# project by its name on its own command line, whatever a shell set for Compose.
#
# The store's key and secret are made up here, at each `up`, and handed to its container
# through the environment. They are written nowhere: whoever needs them asks the container.
set -eu
unset CDPATH
for name in $(env | sed -n 's/^\(COMPOSE_[A-Za-z0-9_]*\)=.*/\1/p'); do
    unset "$name"
done
cd "$(dirname "$0")/.."
PROJECT=media-tests
compose() { docker compose --env-file /dev/null -p "$PROJECT" -f tests/databases.yml "$@"; }

case "${1:-}" in
    up)
        theirs=$(docker ps -aq --filter "label=com.docker.compose.project=$PROJECT")
        if [ -n "$theirs" ]; then
            echo "Containers of the Compose project \`$PROJECT\` are already here:" >&2
            docker ps -a --filter "label=com.docker.compose.project=$PROJECT" --format '  {{.Names}} ({{.Status}})' >&2
            echo "Use them as they are, or remove them first with: ./tests/servers.sh down" >&2
            exit 1
        fi
        random() { od -An -N"$1" -tx1 /dev/urandom | tr -d ' \n'; }
        MEDIA_TESTS_STORE_KEY="tests$(random 6)"
        MEDIA_TESTS_STORE_SECRET=$(random 20)
        export MEDIA_TESTS_STORE_KEY MEDIA_TESTS_STORE_SECRET
        shift
        if [ $# -gt 0 ]; then compose up -d --wait minio "$@"; else compose up -d --wait; fi
        # Two buckets whose files anyone may read by their address and nobody may list: what a
        # public bucket of a site's uploads is. One for the Rust tests, one for the two copies.
        # The store's own tool is told the key through its environment, inside the container.
        for bucket in media-tests media-stack; do
            docker exec "$PROJECT-minio-1" sh -c '
                export MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000"
                mc mb --quiet --ignore-existing "store/$1" >/dev/null || exit 1
                printf "{\"Version\":\"2012-10-17\",\"Statement\":[{\"Effect\":\"Allow\",\"Principal\":{\"AWS\":[\"*\"]},\"Action\":[\"s3:GetObject\"],\"Resource\":[\"arn:aws:s3:::%s/*\"]}]}" "$1" > /tmp/read-by-address.json
                mc anonymous set-json /tmp/read-by-address.json "store/$1" >/dev/null
            ' sh "$bucket"
        done
        # And two for private files: one that is closed to everyone, as such a bucket has to be, and one whose files
        # nobody may read and everybody may list.
        docker exec "$PROJECT-minio-1" sh -c '
            export MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000"
            mc mb --quiet --ignore-existing store/media-closed store/media-listed >/dev/null || exit 1
            printf "{\"Version\":\"2012-10-17\",\"Statement\":[{\"Effect\":\"Allow\",\"Principal\":{\"AWS\":[\"*\"]},\"Action\":[\"s3:ListBucket\"],\"Resource\":[\"arn:aws:s3:::media-listed\"]}]}" > /tmp/list.json
            mc anonymous set-json /tmp/list.json store/media-listed >/dev/null
        '
        echo "Up, on 127.0.0.1: ${*:-PostgreSQL 54961, MySQL 33961 and 33964 (8.0.19), MariaDB 33962 and 33963 (10.6)}${1:+,} and MinIO 9961."
        ;;
    down)
        # The file asks for the two values even to remove what it describes.
        MEDIA_TESTS_STORE_KEY=unused MEDIA_TESTS_STORE_SECRET=unused
        export MEDIA_TESTS_STORE_KEY MEDIA_TESTS_STORE_SECRET
        compose down --volumes
        left=$(docker ps -aq --filter "label=com.docker.compose.project=$PROJECT")
        if [ -n "$left" ]; then
            echo "Still here: $left" >&2
            exit 1
        fi
        echo "Nothing of \`$PROJECT\` is left."
        ;;
    *)
        echo "usage: ./tests/servers.sh up [server...]|down" >&2
        exit 2
        ;;
esac
