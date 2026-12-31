#!/usr/bin/env bash
# Look at a guests' entrance (docs/MEETINGS.md) as a stranger does, from a computer outside. Task T370p.
#   tools/dark-probe.sh <host> [<port>] [<address to connect to>]
# Every request without a guest link has to end with no byte of an answer. Exits 1 if one gets any, 2 if it cannot tell.
set -u
host="${1:-}"
port="${2:-443}"
at="${3:-$host}"
[ -n "$host" ] || { echo "usage: $0 <host> [<port>] [<address>]" >&2; exit 2; }
command -v openssl >/dev/null || { echo "openssl is missing" >&2; exit 2; }

if ! openssl s_client -connect "$at:$port" -servername "$host" -brief </dev/null 2>&1 | grep -q "TLSv1.3"; then
    echo "no TLS 1.3 connection to $at:$port as $host: nothing was shown" >&2
    exit 2
fi

bad=0
look() {
    local name="$1" got
    # The pause keeps the connection open after the request, as a client does that waits for its answer. openssl itself may
    # wait longer than the server.
    got=$({ printf '%b' "$2"; sleep 2; } | timeout 8 openssl s_client -connect "$at:$port" -servername "$host" -quiet -verify_quiet 2>/dev/null | wc -c)
    if [ "$got" -eq 0 ]; then echo "ok    $name"; else echo "BAD   $name: $got bytes"; bad=1; fi
}
gate=$(printf 'A%.0s' $(seq 43))
look "a home page" "GET / HTTP/1.1\r\nHost: $host\r\n\r\n"
look "the lab's page" "GET /guest/ HTTP/1.1\r\nHost: $host\r\n\r\n"
look "a made-up link" "GET /m/$gate HTTP/1.1\r\nHost: $host\r\n\r\n"
look "a made-up link's API" "POST /m/$gate/v1/guest/lookup HTTP/1.1\r\nHost: $host\r\nOrigin: https://$host\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"
look "no HTTP at all" "hello\r\n\r\n"
exit "$bad"
