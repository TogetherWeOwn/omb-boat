#!/bin/sh
set -eu
cd "$1"
shift
case "$1" in
accept)
    test "$#" = 4
    echo "$*" >> accepts
    test ! -f fail-accept
    if test -f current; then
        read -r kind generation rest < current
        test "$2" -ge "$generation"
    fi
    if test "$3" = null; then
        echo "cancelled $2" > current
    else
        at=$(($3 - $4))
        if test "$at" -lt 0; then at=0; fi
        echo "armed $2 $at" > current
    fi
    ;;
status)
    test "$#" = 1
    result=$(cat current)
    if test -f override; then result=$(cat override); fi
    if test -f hold; then
        mv hold captured
        ticks=0
        while test -f captured; do
            ticks=$((ticks + 1))
            test "$ticks" -lt 500
            sleep 0.01
        done
    fi
    printf '%s\n' "$result"
    test ! -f fail-status
    ;;
*) exit 2 ;;
esac
