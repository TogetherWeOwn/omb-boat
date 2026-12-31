#!/bin/sh
set -eu
cd "${FAKE_DIR:?}"
echo "$*" >> calls
read -r end < expiry
id=$2
now=$3
mode=${FAULT:-normal}
case $1 in
    info)
        state=running
        if [ "$now" -ge "$end" ]; then state=expired; fi
        case $mode in
            wrong) id=test-other ;;
            stopped) state=off ;;
            stale) now=0 ;;
            malformed) end=unknown ;;
            unavailable) [ ! -f attempted ] || exit 1 ;;
        esac
        echo "$id $state $now $end"
        ;;
    extend)
        [ "$now" -lt "$end" ] && [ "$4" = 60 ] || exit 2
        case $mode in
            stall) exec sleep 8 ;;
            empty-success) echo ok; exit 0 ;;
            transient) if [ ! -f attempted ]; then touch attempted; exit 1; fi ;;
            short) echo "$((end + 1))" > expiry; exit 0 ;;
        esac
        touch attempted
        echo "$((now + 60))" > expiry
        case $mode in
            lost) exit 1 ;;
            lost-timeout) exec sleep 8 ;;
        esac
        echo ok
        ;;
    *) exit 2 ;;
esac
