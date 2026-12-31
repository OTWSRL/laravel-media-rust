#!/bin/sh
# Everything, in one command: ./test-all.sh
# It stops at the first failure and exits with that step's status.
#
# ./test-all.sh --quick runs the part that needs no Docker, in a few minutes: the lock file,
# the example proxy's lines against the admin's README, format, lint, the Rust tests on SQLite
# with files in a folder, and the crate as it is packed.
# It is the check before a push; the whole script is the check before a release.
#
# ./test-all.sh --part <part> runs one of the parts the whole is in, for where a run may take only so
# long: rust, postgres, mysql, mysql80, mariadb and copies. Each of the four in the middle is everything that runs on that
# server, mysql80 being the oldest MySQL, which has the Rust tests alone. copies is the browser tests and the two copies, and
# rust is what else there is. It is the whole only when every one has passed on one commit, which is what the last line of
# each names. The two of copies run by names of their own as well: copies-browsers, and copies-stack, which builds the image.
# `parts_of` below says which step is in which, and `servers_of` which servers a part asks for. On GitHub each of the
# smallest is a job of its own.
#
# The whole script then checks the package and the example site with the oldest Rust that Cargo.toml promises
# (tests/oldest-rust.sh), which has to be installed: without it the script stops and says how. It runs the Rust tests on
# PostgreSQL, MySQL and MariaDB with the tests of
# the library in a real bucket (on SQLite the library keeps no file in a bucket, and the tests
# of that run in their place) and on MySQL 8.0.19 and MariaDB 10.6, the oldest the framework runs on, the test of
# changes that wait on each of the first three (the example site on 127.0.0.1:8963, started and
# stopped by tests/waits/waits.sh), the test of the
# places two administrators change at once on each of those three (the same site and port,
# tests/waits/places.sh), the test of a
# store that is slow on each of the three servers and of an upload that waits for SQLite's one
# writer (the same site and port, and a proxy in front of the store on 127.0.0.1:9963, started
# and stopped by tests/waits/slow.sh), the test of copies that are told to stop while a change is on
# its way, on each of the four databases (the same site and ports, tests/waits/stops.sh), the test
# of files that are moved to another storage by a command that is killed, doubled and met by others,
# on each of the three servers (the same site and ports, tests/waits/moves.sh), the largest
# deletions against the site with three quarters of a thread's stack (tests/waits/depth.sh), the
# browser tests of the library's screens (the example site on 127.0.0.1:8961, started and stopped by
# the test runner), and the two-copy test: the example site built into an image, two web copies
# behind a load balancer and a queue worker, their rows in PostgreSQL and their files in MinIO.
#
# What it uses, and what it starts and removes:
# - The six servers of tests/databases.yml, the Compose project `media-tests`: PostgreSQL on
#   54961, MySQL on 33961 and 8.0.19 on 33964, MariaDB on 33962 and 10.6 on 33963, and MinIO on 9961, on this
#   machine's own address.
#   They have to be running: ./tests/servers.sh up starts them, and this script never starts,
#   stops or removes one. On them it makes and drops only its own databases (`media_tests`,
#   `media_waits`, `media_stack` and the copies of the first that the framework makes for tests running at
#   once, and the databases of three bytes a character named `media_tests_mb3_...`) and writes
#   only into its own folders of the store's buckets.
# - One run at a time: a second run would drop the first one's databases under it. The script
#   keeps a lock (a link in tests/ that names its process: tests/lock.sh) from before it drops
#   anything until it ends, and refuses to start while another run of this checkout that is
#   alive holds it. Two checkouts share the servers and are not held apart: run one at a time.
# - The two-copy stack, which it starts on 127.0.0.1:8961 (and each copy on 8971 and 8972, for
#   the test alone) and removes: every container and the
#   image carry a label with this run's own number, and at the end what carries that label is
#   removed, and nothing else, whatever happened.
# - The store's key and secret are asked of the store's container, and the test accounts'
#   password and the application key are made up here for the run. None is printed or written.
set -eu
# A shell that sets this would send `cd` to another folder of the same name.
unset CDPATH
unset E2E_DATABASE E2E_DATABASE_URL
# Compose reads its project, its files and more from the shell. Here they are on its command line.
for name in $(env | sed -n 's/^\(COMPOSE_[A-Za-z0-9_]*\)=.*/\1/p'); do
    unset "$name"
done
# What the tests read. Nothing a shell exported under these names plays a part.
unset MEDIA_TEST_DATABASE_URL MEDIA_TEST_STORE_KEY MEDIA_TEST_STORE_SECRET MEDIA_TEST_STORE_REQUIRED
unset MEDIA_TEST_STORE_ADDRESS
unset MEDIA_TEST_MB3_DATABASE_URL MEDIA_TEST_MB3_REQUIRED
cd "$(dirname "$0")"
# Every script is read to its end before anything runs. On a Mac, sh ends with 0 when a mistake in the writing stops a
# script that has set a trap, and that would look like a run that passed.
for script in test-all.sh tests/*.sh; do sh -n "$script"; done
# Each of them is run with --part, and together they are the whole. What stands before the hyphen is a part as well:
# all of those that begin with it.
PARTS='rust postgres mysql mysql80 mariadb copies-browsers copies-stack'
usage() {
    echo "usage: ./test-all.sh [--quick | --part $(printf '%s' "$PARTS" | tr ' ' '|')]" >&2
    exit 2
}
quick=
part=
case "${1:-}" in
    '') ;;
    --quick) quick=1 ;;
    --part)
        [ "$#" -eq 2 ] || usage
        for known in $PARTS; do
            case "$known" in "$2" | "$2"-*) part=$2 ;; esac
        done
        [ -n "$part" ] || usage
        ;;
    *) usage ;;
esac

PROJECT=media-tests
PORT=8961
run=
image=
# The lock of a whole run: `lock` and `unlock`, and where the lock is. tests/locked.sh tests them.
. ./tests/lock.sh

# The parts a step is run in, by its name. A step that isn't here would be missed by every part, so
# it stops the script, whichever way it is run: tests/parts.sh.
parts_of() {
    case "$1" in
        "The lock file holds one version of the framework" | \
            "The start script takes a server's name and no address, and runs the binary cargo built" | \
            "The servers: PostgreSQL, MySQL, MariaDB and MinIO") echo "$PARTS" ;;
        "Rust tests on postgres" | *", on postgres") echo postgres ;;
        "Rust tests on mysql" | *", on mysql") echo mysql ;;
        "Rust tests on mariadb" | *", on mariadb") echo mariadb ;;
        "Rust tests on MySQL 8.0.19") echo mysql80 ;;
        # On SQLite, and on the server that has no part of its own.
        "The admin's README and the example proxy say the same" | \
            "Rust: format, lint" | \
            "The oldest Rust that Cargo.toml promises" | \
            "Rust tests on "* | \
            "The crate as it is packed" | \
            "Changes that wait, on "* | \
            "The places an administrator chooses, on "* | \
            "A store that is slow, on "* | \
            "Copies that are told to stop, on "* | \
            "Files that are moved to another storage, on "* | \
            "How deep a deletion goes, on "*) echo rust ;;
        "Browser tests of the library's screens, on SQLite with files in a folder") echo copies-browsers ;;
        "The two-copy stack: nothing of an earlier run in its way" | \
            "The image" | \
            "The stack: the tables, the roles, the accounts, two web copies, a worker, the load balancer" | \
            "Two copies and a worker as one") echo copies-stack ;;
    esac
}
# The servers of tests/databases.yml that a part asks for, beside the store, which every one of them uses. The whole asks
# for all of them.
servers_of() {
    case "$1" in
        rust) echo mariadb106 ;;
        postgres | mysql | mysql80 | mariadb) echo "$1" ;;
        copies | copies-stack) echo postgres ;;
        copies-browsers) ;;
        '') echo "postgres mysql mysql80 mariadb mariadb106" ;;
    esac
}
in_a_part() {
    if [ -z "$(parts_of "$1")" ]; then
        echo "The step \"$1\" is in no part, so ./test-all.sh --part would never run it. Say in parts_of, in test-all.sh, which part runs it." >&2
        exit 1
    fi
}
# Begins a step. What it runs stands behind `here`, which says whether the step is run this time.
step() {
    in_a_part "$1"
    now=
    for its in $(parts_of "$1"); do
        case "$its" in "${part:-$its}" | "$part"-*) now=1 ;; esac
    done
    if [ -n "$now" ]; then printf '\n== %s\n' "$1"; fi
}
here() { [ -n "$now" ]; }

# Asked of every step before the first, and not of the last one after most of an hour.
sed -n 's/^ *step "\(.*\)"$/\1/p' test-all.sh | while IFS= read -r name; do in_a_part "$name"; done

# What is tested, for a part's word: the commit it began on.
commit=$(git rev-parse --short HEAD 2>/dev/null || echo unknown)
if [ -n "$(git status --porcelain 2>/dev/null)" ]; then commit="$commit and what isn't committed"; fi

postgres() { docker exec media-tests-postgres-1 psql -U postgres "$@"; }
mysql() { docker exec media-tests-mysql-1 mysql -uroot "$@"; }
mysql80() { docker exec media-tests-mysql80-1 mysql -uroot "$@"; }
mariadb() { docker exec media-tests-mariadb-1 mariadb -uroot "$@"; }
mariadb106() { docker exec media-tests-mariadb106-1 mariadb -uroot "$@"; }
# what its step calls it | the server | its address
SERVERS='postgres|postgres|postgres://postgres@127.0.0.1:54961
mysql|mysql|mysql://root@127.0.0.1:33961
mariadb|mariadb|mariadb://root@127.0.0.1:33962
MariaDB 10.6|mariadb106|mariadb://root@127.0.0.1:33963
MySQL 8.0.19|mysql80|mysql://root@127.0.0.1:33964'

step "The lock file holds one version of the framework"
# Spatie's crates take any Laravel Rust from 0.3 up, and the admin takes 0.7. A lock file can hold
# an earlier or a later one beside 0.7, and nothing compiles. See "Installing" in the README.
versions=$(awk '/^name = "laravel-rust"$/ { getline; print }' Cargo.lock)
if [ "$versions" != 'version = "0.7.0"' ]; then
    echo "Cargo.lock holds these versions of laravel-rust, and should hold 0.7.0 alone:" >&2
    echo "$versions" >&2
    echo "Put it right with: cargo update -p laravel-rust@<the other version> --precise 0.7.0" >&2
    exit 1
fi

step "The start script takes a server's name and no address, and runs the binary cargo built"
# It empties the database it runs on. Each of these must be refused before anything is built or run.
for asked in 'postgres://postgres@127.0.0.1:54961/media_e2e' 'mysql${E2E_PASSWORD}' 'sqlite ' 'POSTGRES' '/media_e2e' "$(printf 'mysql\nDB_DATABASE=x')"; do
    if said=$(E2E_DATABASE="$asked" E2E_PASSWORD='/precious?x=' ./e2e/serve.sh 2>&1); then
        echo "e2e/serve.sh ran with E2E_DATABASE=$asked" >&2
        exit 1
    fi
    case "$said" in
        "E2E_DATABASE is one of sqlite, postgres, mysql or mariadb"*) ;;
        *)
            echo "e2e/serve.sh was not stopped by its own rule for E2E_DATABASE=$asked: $said" >&2
            exit 1
            ;;
    esac
done
if said=$(E2E_DATABASE_URL='postgres://postgres@127.0.0.1:54961/media_e2e' E2E_PASSWORD=x ./e2e/serve.sh 2>&1); then
    echo "e2e/serve.sh ran with E2E_DATABASE_URL set" >&2
    exit 1
fi
case "$said" in
    "E2E_DATABASE_URL is not read"*) ;;
    *)
        echo "e2e/serve.sh did not refuse E2E_DATABASE_URL: $said" >&2
        exit 1
        ;;
esac
./tests/built.sh
./tests/locked.sh
./tests/parts.sh

step "The admin's README and the example proxy say the same"
# The admin's README teaches an nginx block and names tests/stack/nginx.conf as where its lines
# are run and attacked. The check is tried on changed copies first, then on the two files.
if here; then
    ./tests/proxied.sh
    ./tests/proxy.sh
fi

step "Rust: format, lint"
if here; then
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
fi

# The crate as it would be published.
packed_crate() {
    step "The crate as it is packed"
    here || return 0
    # `--offline`: the list needs nothing from a registry, and asking one would tell it this
    # crate's name and its admin's version before either is published.
    packed=$(cargo package --list --allow-dirty --offline)
    # Only what git keeps is published. Cargo writes the first three itself.
    while IFS= read -r file; do
        case "$file" in .cargo_vcs_info.json | Cargo.toml.orig | Cargo.lock) continue ;; esac
        if ! git ls-files --error-unmatch -- "$file" >/dev/null 2>&1; then
            echo "The crate would publish $file, which git doesn't keep." >&2
            exit 1
        fi
    done <<LIST
$packed
LIST
    # Everything the build reads goes out: the sources, and the migration the crate carries.
    git ls-files -- src database/migrations build.rs | while IFS= read -r file; do
        if ! printf '%s\n' "$packed" | grep -qxF -- "$file"; then
            echo "The crate would be published without $file." >&2
            exit 1
        fi
    done
    # Cargo packs and builds the crate alone only once the admin it names is on a registry at
    # the version it names. Until then the two checks above stand for it.
}

if [ -n "$quick" ]; then
    step "Rust tests on SQLite, with files in a folder"
    cargo test --workspace --locked
    packed_crate
    printf '\nQuick: the three database servers, the bucket, the browser tests and the two copies were not run.\n'
    exit 0
fi

step "The oldest Rust that Cargo.toml promises"
# Before the long part: a machine that doesn't have it is told so at once.
if here; then ./tests/oldest-rust.sh; fi

step "The servers: PostgreSQL, MySQL, MariaDB and MinIO"
if ! docker info >/dev/null 2>&1; then
    echo "Docker isn't running, and the rest needs it. Start Docker and run this again." >&2
    exit 1
fi
servers=$(servers_of "$part")
for server in $servers minio; do
    state=$(docker inspect --format '{{.State.Status}} {{if .State.Health}}{{.State.Health.Status}}{{end}}' "media-tests-$server-1" 2>/dev/null || true)
    if [ "$state" != "running healthy" ]; then
        echo "The test server media-tests-$server-1 isn't running and healthy (it is: ${state:-not there})." >&2
        echo "Start them with:  ./tests/servers.sh up${part:+ $servers}" >&2
        echo "and remove them when you are done with:  ./tests/servers.sh down" >&2
        exit 1
    fi
done
# The tests reach the servers by their ports, and this script by their containers' names. Where
# the two don't meet, the tests would run on whatever else listens there: each container is
# asked where it listens.
ports_of() {
    case "$1" in
        postgres) echo "5432 54961" ;;
        mysql) echo "3306 33961" ;;
        mysql80) echo "3306 33964" ;;
        mariadb) echo "3306 33962" ;;
        mariadb106) echo "3306 33963" ;;
        minio) echo "9000 9961" ;;
    esac
}
for server in $servers minio; do
    set -- "$server" $(ports_of "$server")
    listens=$(docker port "media-tests-$1-1" "$2" 2>/dev/null || true)
    if [ "$listens" != "127.0.0.1:$3" ]; then
        echo "media-tests-$1-1 listens on '$listens' and not on 127.0.0.1:$3: it wasn't made from tests/databases.yml." >&2
        exit 1
    fi
done
# The store's buckets are made when it is started. One that has been running since before there were tests of private files
# has none for them.
if ! docker exec media-tests-minio-1 sh -c '
    export MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000"
    mc ls store/media-closed store/media-listed >/dev/null 2>&1'; then
    echo "The store has no buckets for private files: it was started with an earlier tests/servers.sh." >&2
    echo "Start the servers anew: ./tests/servers.sh down, then ./tests/servers.sh up." >&2
    exit 1
fi

# Drops a database of this script's own and no other: one of the two it makes, or a copy of the
# tests' database by the exact names the framework gives its copies.
drop() {
    case "$2" in
        media_tests | media_stack | media_waits) ;;
        media_tests_mb3_table_unit_* | media_tests_mb3_spaties_unit_* | media_tests_mb3_unit_* | media_tests_unit_* | media_tests_*)
            number=${2#media_tests_}
            number=${number#mb3_}
            number=${number#table_}
            number=${number#spaties_}
            case "${number#unit_}" in *[!0-9]* | "") echo "Not dropping '$2'." >&2; return 0 ;; esac ;;
        *) echo "Not dropping '$2'." >&2; return 0 ;;
    esac
    case "$1" in
        postgres) postgres -qc "DROP DATABASE IF EXISTS \"$2\" WITH (FORCE)" >/dev/null 2>&1 || true ;;
        mysql) mysql -e "DROP DATABASE IF EXISTS \`$2\`" >/dev/null 2>&1 || true ;;
        mysql80) mysql80 -e "DROP DATABASE IF EXISTS \`$2\`" >/dev/null 2>&1 || true ;;
        mariadb) mariadb -e "DROP DATABASE IF EXISTS \`$2\`" >/dev/null 2>&1 || true ;;
        mariadb106) mariadb106 -e "DROP DATABASE IF EXISTS \`$2\`" >/dev/null 2>&1 || true ;;
    esac
}
drop_copies() {
    for server in $servers; do
        case "$server" in
            postgres) copies=$(postgres -Atc "SELECT datname FROM pg_database WHERE datname LIKE 'media\_tests\_%'" 2>/dev/null || true) ;;
            *) copies=$("$server" -N -B -e "SHOW DATABASES LIKE 'media\_tests\_%'" 2>/dev/null || true) ;;
        esac
        for copy in $copies; do drop "$server" "$copy"; done
    done
}
# Removes what this run made: its databases, its folders of the buckets, its containers and its image.
made_databases=
tidy_up() {
    status=$?
    trap - EXIT INT TERM
    unlock
    if [ -n "$run" ]; then
        printf '\n== Removing what this run made\n'
        mine="label=media-tests.run=$run"
        for container in $(docker ps -aq --filter "$mine"); do
            docker rm -f -v "$container" >/dev/null 2>&1 || true
        done
        docker image rm "$image" >/dev/null 2>&1 || true
        # Its folder of the bucket, by its own name and nothing shorter.
        case "$run" in
            run[0-9a-f][0-9a-f][0-9a-f][0-9a-f]*)
                docker exec media-tests-minio-1 sh -c '
                    export MC_HOST_store="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000"
                    mc rm --quiet --recursive --force "store/media-stack/$1/" >/dev/null 2>&1 || true
                    mc rm --quiet --recursive --force "store/media-stack/$1-settings/" >/dev/null 2>&1 || true
                    mc rm --quiet --recursive --force "store/media-tests/$1-settings/" >/dev/null 2>&1 || true
                    mc rm --quiet --recursive --force "store/media-closed/$1-private/" >/dev/null 2>&1 || true
                ' sh "$run" || true
                ;;
        esac
        left=$(
            docker ps -aq --filter "$mine"
            docker image ls -q "$image"
        )
        if [ -n "$left" ]; then
            echo "Still here, and this run's: $left" >&2
            [ "$status" -ne 0 ] || status=1
        else
            echo "Nothing of this run's stack is left: no container and no image."
        fi
    fi
    if [ -n "$made_databases" ]; then
        drop_copies
        for server in $servers; do
            for database in media_tests media_waits media_stack; do drop "$server" "$database"; done
        done
    fi
    exit "$status"
}
trap tidy_up EXIT
# An interrupt ends the script through the same door.
trap 'exit 130' INT TERM

lock
made_databases=yes
drop_copies
for server in $servers; do
    for database in media_tests media_waits media_stack; do
        drop "$server" "$database"
        case "$server" in
            postgres) postgres -qc "CREATE DATABASE $database" ;;
            *) "$server" -e "CREATE DATABASE $database" ;;
        esac
    done
done
# Databases created with a character set of three bytes a character, for tests/characters.rs.
# The framework gives each running test a numbered copy of the database it is told, and would
# make a missing copy with the server's own set, which keeps every character: so the copies
# two tests at once can ask for are made here, as such a site's database was made.
for server in $servers; do
    [ "$server" != postgres ] || continue
    for number in 1 2 3 4; do
        for copy in "media_tests_mb3_unit_$number" "media_tests_mb3_table_unit_$number" "media_tests_mb3_spaties_unit_$number"; do
            "$server" -e "CREATE DATABASE \`$copy\` CHARACTER SET utf8mb3"
        done
    done
done

# The store's key and secret, asked of its container. Exported, they reach the tests and
# Compose through the environment, and are on no command line.
store() { docker inspect media-tests-minio-1 --format '{{range .Config.Env}}{{println .}}{{end}}' | sed -n "s/^$1=//p"; }
MEDIA_TEST_STORE_KEY=$(store MINIO_ROOT_USER)
MEDIA_TEST_STORE_SECRET=$(store MINIO_ROOT_PASSWORD)
# With this set, a test of the bucket that finds no key fails where it would otherwise say so and pass.
MEDIA_TEST_STORE_REQUIRED=1
export MEDIA_TEST_STORE_KEY MEDIA_TEST_STORE_SECRET MEDIA_TEST_STORE_REQUIRED

# How a server stands, and since when: the same before a step and after it, unless the server ended in between. SQLite is
# none, and always the same.
stands() { [ "$1" = sqlite ] || docker inspect --format '{{.State.Status}} since {{.State.StartedAt}}' "media-tests-$1-1" 2>/dev/null || true; }
# Stops the script if <server> doesn't stand as it did, with that as the reason and the server's last words. What was asked
# of it from then on says only that a connection was lost, or refused. After a step that failed it is given a moment: a
# server writes its last words before it is gone.
still_stands() {
    [ "$3" -eq 0 ] || sleep 3
    [ "$(stands "$1")" != "$2" ] || return 0
    echo >&2
    case "$1" in
        # It keeps its files in memory and ends when that is full, which Docker says and its log doesn't.
        minio) docker inspect --format 'Exit code {{.State.ExitCode}}, and its memory was full: {{.State.OOMKilled}}.' "media-tests-$1-1" >&2 || true ;;
        *) docker logs --tail 60 "media-tests-$1-1" >&2 || true ;;
    esac
    echo "The server media-tests-$1-1 ended while this step ran, and that is why the step failed. Above are its last words." >&2
    exit 1
}
# Runs what asks a server, and the store: <server> <command..>. It ends as the command does, unless one of the two ended.
asks() {
    asked=$1
    shift
    began=$(stands "$asked")
    store_began=$(stands minio)
    status=0
    "$@" || status=$?
    still_stands "$asked" "$began" "$status"
    still_stands minio "$store_began" "$status"
    return "$status"
}
# The Rust tests on one server: <server> <its address>.
tests_on() {
    case "$1" in
        postgres) asks "$1" env MEDIA_TEST_DATABASE_URL="$2/media_tests" cargo test --workspace --locked ;;
        # With the second variable set, a test of the three-byte databases that finds none fails.
        *)
            asks "$1" env MEDIA_TEST_DATABASE_URL="$2/media_tests" MEDIA_TEST_MB3_DATABASE_URL="$2/media_tests_mb3" \
                MEDIA_TEST_MB3_REQUIRED=1 cargo test --workspace --locked
            ;;
    esac
}

# With its rows in SQLite the library keeps no file in a bucket: the tests of a bucket say so
# there and do nothing, and tests/sqlite.rs asks the store what a site that was moved to SQLite
# with a bucket chosen still does with the files that lie in it.
step "Rust tests on SQLite, with the library in a folder and the store for what a moved site left in a bucket"
if here; then asks sqlite cargo test --workspace --locked; fi
# The list is read on its own descriptor: the commands in the loop have the terminal to themselves.
while IFS='|' read -r name server url <&3; do
    step "Rust tests on $name"
    if here; then tests_on "$server" "$url"; fi
done 3<<LIST
$SERVERS
LIST

packed_crate

# Requests that wait for a row another connection holds, which the Rust tests can't make: each
# of those runs in one transaction on one connection.
for server in postgres mysql mariadb; do
    step "Changes that wait, on $server"
    if here; then asks "$server" ./tests/waits/waits.sh "$server"; fi
done

# Two administrators at the places at once, and a change of the places whose sender loses the
# right while it waits: the Media Settings screen against the same site, with the test servers'
# store named as a service of the operator's own.
for server in postgres mysql mariadb; do
    step "The places an administrator chooses, on $server"
    if here; then asks "$server" ./tests/waits/places.sh "$server"; fi
done

# A store that takes seconds to take a file: what everyone else gets meanwhile, and what becomes
# of an upload whose sender is changed while its file is on its way, whose sender hangs up, and
# whose session the database ends. On SQLite, which is a file of the test's own folder, the
# library keeps no file in a bucket: there the files are in a folder, and what is asked is what
# becomes of an upload whose sender is changed while it waits for the database's one writer.
for server in sqlite postgres mysql mariadb; do
    step "A store that is slow, on $server"
    if here; then asks "$server" ./tests/waits/slow.sh "$server"; fi
done

# A copy that a deployment tells to stop: what it leaves of an upload, a deletion, a change of the
# storages and a connection test that is on its way, with its sender gone; and what a stop leaves
# that comes to its deadline, found and removed with the README's own words. On SQLite the files
# are in a folder, and the store is there for the connection test of a bucket saved before.
for server in sqlite postgres mysql mariadb; do
    step "Copies that are told to stop, on $server"
    if here; then asks "$server" ./tests/waits/stops.sh "$server"; fi
done

# The files moved from the site's folder to the store and back, by a command that is killed at each of its steps and run
# again, by two at once, beside uploads and deletions, and to a store that is full, refuses or gives back something else.
for server in postgres mysql mariadb; do
    step "Files that are moved to another storage, on $server"
    if here; then asks "$server" ./tests/waits/moves.sh "$server"; fi
done

# The largest deletions there are, against the site as cargo builds it for development, where a
# long chain of calls takes the most stack: with the stack a thread usually has, and with three quarters.
for server in sqlite postgres mysql mariadb; do
    step "How deep a deletion goes, on $server"
    if here; then asks "$server" ./tests/waits/depth.sh "$server"; fi
done

browsers() {
    step "Browser tests of the library's screens, on SQLite with files in a folder"
    here || return 0
    # The stack below serves on the same port, so this comes first and ends before it starts.
    if lsof -nP -iTCP:8961 -sTCP:LISTEN >/dev/null 2>&1; then
        echo "Something is listening on port 8961, and it isn't this script's application." >&2
        exit 1
    fi
    npm ci --no-audit --no-fund
    npx tsc --noEmit -p .
    npx playwright test
}
browsers

random() { od -An -N"$1" -tx1 /dev/urandom | tr -d ' \n'; }
# The example a site may copy, then what is the test's alone.
compose() {
    docker compose --env-file /dev/null -p "$PROJECT" -f tests/stack/compose.yml -f tests/stack/compose.test.yml "$@"
}
two_copies() {
    step "The two-copy stack: nothing of an earlier run in its way"
    here || return 0
    theirs=$(docker ps -aq --filter "label=media-tests.run")
    if [ -n "$theirs" ]; then
        echo "Containers of an earlier two-copy run are still here:" >&2
        docker ps -a --filter "label=media-tests.run" --format '  {{.Names}} ({{.Status}})' >&2
        echo "Look at them, remove them, and run this again." >&2
        exit 1
    fi
    for port in $PORT 8971 8972; do
        if lsof -nP -iTCP:$port -sTCP:LISTEN >/dev/null 2>&1; then
            echo "Something is already listening on port $port, which the two-copy test uses. Stop it and run this again." >&2
            exit 1
        fi
    done
    # The stack gives its load balancer one fixed address on the servers' network, and tells its
    # copies to believe that address alone. So the network has to be the one tests/databases.yml names.
    subnet=$(docker network inspect media-tests_default --format '{{range .IPAM.Config}}{{.Subnet}}{{end}}' 2>/dev/null || true)
    if [ "$subnet" != "172.31.96.0/24" ]; then
        echo "The servers' network has the addresses '$subnet', and tests/databases.yml names 172.31.96.0/24." >&2
        echo "The servers were started from an earlier file: ./tests/servers.sh down, then ./tests/servers.sh up." >&2
        exit 1
    fi

    run="run$(random 8)"
    image="media-tests-site:$run"

    step "The image"
    # Built from the folder that holds this repository and the admin's beside it.
    if [ -n "${CARGO_BUILD_JOBS:-}" ]; then
        docker build --load --label "media-tests.run=$run" --build-arg "CARGO_BUILD_JOBS=$CARGO_BUILD_JOBS" \
            -f tests/stack/Dockerfile -t "$image" ..
    else
        docker build --load --label "media-tests.run=$run" -f tests/stack/Dockerfile -t "$image" ..
    fi

    STACK_PASSWORD=$(random 16)
    APP_KEY="base64:$(head -c 32 /dev/urandom | base64)"
    MEDIA_STACK_IMAGE="$image"
    MEDIA_STACK_RUN="$run"
    export STACK_PASSWORD APP_KEY MEDIA_STACK_IMAGE MEDIA_STACK_RUN
    # The servers' containers are of the same project and no part of this file: they are left as
    # they are, and Compose is told not to speak of them.
    export COMPOSE_IGNORE_ORPHANS=1

    step "The stack: the tables, the roles, the accounts, two web copies, a worker, the load balancer"
    asks postgres compose up -d --no-build migrate install seed web worker proxy
    tries=0
    until curl -s -o /dev/null -f "http://127.0.0.1:$PORT/up"; do
        tries=$((tries + 1))
        if [ "$tries" -gt 120 ]; then
            echo "The stack didn't answer on port $PORT." >&2
            compose logs --tail 40 migrate install seed web worker proxy >&2 || true
            exit 1
        fi
        sleep 1
    done

    step "Two copies and a worker as one"
    asks postgres two_copies_as_one
}
# The logs of the stack's own are said before anything is said of the servers.
two_copies_as_one() {
    python3 tests/stack/stack.py && return
    failed=$?
    compose logs --tail 60 web worker >&2 || true
    return "$failed"
}
two_copies

if [ -n "$part" ]; then
    printf '\nPart %s of test-all.sh passed, on commit %s.\n' "$part" "$commit"
else
    printf '\nAll checks passed.\n'
fi
