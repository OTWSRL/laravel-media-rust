#!/bin/sh
# Checks that the admin's README and this package's example say the same about a proxy in
# front: ./tests/proxy.sh [the admin's README] [the example's nginx.conf]
#
# The admin's README shows an nginx block and says that its lines are this package's
# tests/stack/nginx.conf, which the two-copy test runs and attacks. So what is tested here is
# what is taught there only while the two agree. The lines that matter are compared: every
# `location` and its pattern, each `client_max_body_size` and `proxy_request_buffering` with
# where it stands (everywhere, or in which location), the two lines without which a body that
# declares no length is kept all the same (`proxy_http_version`, and the `Connection` header
# handed on), and `max_fails` on the copies. Comments, spaces and every other line are each
# file's own.
#
# It reads the two files and writes nothing. ./tests/proxied.sh tests it on changed copies.
set -eu
unset CDPATH
cd "$(dirname "$0")/.."
readme=${1:-../laravel-admin-rust/README.md}
example=${2:-tests/stack/nginx.conf}
for file in "$readme" "$example"; do
    if [ ! -r "$file" ]; then
        echo "The proxy's lines can't be compared: $file can't be read." >&2
        exit 1
    fi
done

# The README's block: the first block of nginx lines after the paragraph "A proxy in front".
block=$(awk '
    /^\*\*A proxy in front\.\*\*/ { after = 1 }
    after && /^```nginx$/ && !done { inside = 1; next }
    inside && /^```$/ { inside = 0; done = 1 }
    inside { print }
' "$readme")
if [ -z "$block" ]; then
    echo "The admin's README ($readme) has no nginx block after its paragraph \"A proxy in front\"." >&2
    exit 1
fi

# What a file of nginx lines says in the lines that matter, one fact a line, sorted.
said() {
    awk '
        { sub(/#.*$/, ""); gsub(/^[ \t]+|[ \t]+$/, "") }
        $0 == "" { next }
        /^location .*\{$/ {
            where = $0; sub(/^location[ \t]+/, "", where); sub(/[ \t]*\{$/, "", where)
            print "a location: " where
            depth = 1; next
        }
        where != "" && /\{$/ { depth++ }
        where != "" && /^\}/ { depth--; if (depth == 0) where = ""; next }
        /^(client_max_body_size|proxy_request_buffering|proxy_http_version)[ \t]/ || /^proxy_set_header[ \t]+Connection[ \t]/ {
            gsub(/[ \t]+/, " ")
            print (where == "" ? "everywhere" : "in the location " where) ": " $0
        }
    ' | sort
}
# What a text says of a copy that is not to be counted as failed: `server web:8000 … max_fails=N`.
fails() {
    sed -n 's/.*server web:8000[^;]*max_fails=\([0-9][0-9]*\).*/the copies: max_fails=\1/p' "$1" | sort -u
}

taught=$(printf '%s\n' "$block" | said; fails "$readme")
tested=$(said < "$example"; fails "$example")
if [ -z "$(fails "$readme")" ] || [ -z "$(fails "$example")" ]; then
    echo "One of the two says nothing of \`max_fails\` on \`server web:8000\`: $readme, $example." >&2
    exit 1
fi
if [ "$taught" != "$tested" ]; then
    echo "The admin's README and the example proxy don't say the same." >&2
    printf '%s\n' "$taught" | while IFS= read -r line; do
        printf '%s\n' "$tested" | grep -qxF -- "$line" || echo "  only in $readme: $line" >&2
    done
    printf '%s\n' "$tested" | while IFS= read -r line; do
        printf '%s\n' "$taught" | grep -qxF -- "$line" || echo "  only in $example: $line" >&2
    done
    exit 1
fi
echo "The admin's README and tests/stack/nginx.conf say the same about a proxy in front."
