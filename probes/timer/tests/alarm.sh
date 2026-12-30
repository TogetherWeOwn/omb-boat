#!/bin/sh
set -eu
cd "$1"
case "$2" in
    status)
        test "$#" = 2
        record=$(cat record)
        echo "$record" >> reads
        case "$record" in
            hang) exec sleep 60 ;;
            error) echo 'armed 99 0'; exit 1 ;;
        esac
        echo "$record"
        ;;
    due)
        test "$#" = 6
        echo "$3 $4 $5" >> calls
        if test -f retry; then
            echo "retry $3 $4 1 $(cat retry)" > record
            rm retry
            exit 1
        fi
        if test -f stall; then
            echo 'armed 8 1' > record
            rm stall
            exec sleep 60
        fi
        "$6" "$3" "$4" "$5"
        echo "delivered $3 $4" > record
        ;;
    *) exit 2 ;;
esac
