#!/bin/sh
# Checks the check of the proxy's lines (tests/proxy.sh): ./tests/proxied.sh
#
# On copies of the admin's README and of the example proxy, in a folder of its own: as they
# are the two agree, and with one line of one side changed the check fails and names that line.
set -eu
unset CDPATH
cd "$(dirname "$0")/.."
readme=../laravel-admin-rust/README.md
example=tests/stack/nginx.conf
work=$(mktemp -d)
trap 'rm -f "$work/README.md" "$work/nginx.conf" "$work/said"; rmdir "$work" 2>/dev/null || true' EXIT

fresh() { cp "$readme" "$work/README.md"; cp "$example" "$work/nginx.conf"; }
# Changes the one line of a copy that holds `$2` to hold `$3`, or adds a line after it (`$4`).
change() {
    awk -v old="$2" -v new="$3" -v after="${4:-}" '
        index($0, old) && !done { at = index($0, old); $0 = substr($0, 1, at - 1) new substr($0, at + length(old)); done = 1
                                  print; if (after != "") print after; next }
        { print }
        END { if (!done) exit 3 }
    ' "$work/$1" > "$work/said" || { echo "The test's own change found no line with: $2" >&2; exit 1; }
    cp "$work/said" "$work/$1"
}
# The check must fail on the copies and say `$2`.
differs() {
    if said=$(./tests/proxy.sh "$work/README.md" "$work/nginx.conf" 2>&1); then
        echo "The check passed though $1." >&2
        exit 1
    fi
    case "$said" in
        *"$2"*) ;;
        *) echo "The check failed for $1 without naming the line ($2): $said" >&2; exit 1 ;;
    esac
}

fresh
./tests/proxy.sh "$work/README.md" "$work/nginx.conf" >/dev/null

fresh; change README.md 'client_max_body_size 2m;' 'client_max_body_size 1m;'
differs "the README takes less everywhere" 'everywhere: client_max_body_size 1m;'
fresh; change nginx.conf 'client_max_body_size 11m;' 'client_max_body_size 12m;'
differs "the example takes more at the address for uploads" 'client_max_body_size 12m;'
fresh; change nginx.conf 'proxy_request_buffering off;' 'proxy_request_buffering on;'
differs "the example keeps bodies" 'everywhere: proxy_request_buffering on;'
fresh; change nginx.conf '        proxy_request_buffering off;' '        # proxy_request_buffering off;'
differs "the example no longer says that bodies are handed on" 'everywhere: proxy_request_buffering off;'
fresh; change nginx.conf '            client_max_body_size 11m;' '            client_max_body_size 11m;' '            proxy_request_buffering on;'
differs "the example keeps uploads" 'proxy_request_buffering on;'
fresh; change README.md 'location ~ ^/admin/[^/]+/upload$ {' 'location ~ ^/admin/.*upload {'
differs "the README's address for uploads is another" 'a location: ~ ^/admin/.*upload'
fresh; change nginx.conf 'location ~ ^/admin/[^/]+/upload$ {' 'location ~ ^/admin/[^/]+/upload {'
differs "the example's address for uploads is another" 'a location: ~ ^/admin/[^/]+/upload'
fresh; change nginx.conf 'resolve max_fails=0;' 'resolve max_fails=1 fail_timeout=3s;'
differs "the example counts a refused upload against a copy" 'the copies: max_fails=1'
fresh; change nginx.conf 'resolve max_fails=0;' 'resolve;'
differs "the example says nothing of failed copies" 'max_fails'
fresh; change nginx.conf '        proxy_http_version 1.1;' '        proxy_http_version 1.0;'
differs "the example speaks to the copies in a way that keeps a body of no declared length" 'everywhere: proxy_http_version 1.0;'
fresh; change nginx.conf '        proxy_http_version 1.1;' '        # proxy_http_version 1.1;'
differs "the example no longer says how it speaks to the copies" 'everywhere: proxy_http_version 1.1;'
fresh; change nginx.conf '        proxy_set_header Connection "";' '        proxy_set_header Connection close;'
differs "the example hands another Connection header on" 'everywhere: proxy_set_header Connection close;'
fresh; change README.md 'proxy_set_header Connection "";' '# proxy_set_header Connection "";'
differs "the README no longer clears the Connection header" 'everywhere: proxy_set_header Connection "";'
fresh; change README.md '```nginx' '```text'
differs "the README has no block" 'no nginx block'

echo "The check of the proxy's lines fails for each line that differs, and names it."
