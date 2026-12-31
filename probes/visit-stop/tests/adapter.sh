#!/bin/sh
set -eu
printf '%s\n' "$*" >> calls

if test -f "fail-$1"; then exit 1; fi
if test -f "reply-$1"; then cat "reply-$1"; exit 0; fi
if test -f "hold-$1"; then
    touch "waiting-$1"
    for i in $(seq 1 500); do
        test -f "hold-$1" || break
        sleep 0.01
    done
    test ! -f "hold-$1" || exit 1
fi

case "$1" in
    now) cat clock ;;
    power) echo '200 idle 400' ;;
    sleep) echo '200 true 600' ;;
    backup) echo verified ;;
    arm) echo "armed $2 $3" ;;
    stop)
        echo pending > machine
        test ! -f lose-stop || exit 1
        echo accepted ;;
    inspect) echo "$2 $(cat machine)" ;;
    cancel)
        echo 'running original' > machine
        echo accepted ;;
    resume)
        test "$(cat machine)" = off
        echo "$2" >> resumes
        echo pending > machine
        test ! -f lose-resume || exit 1
        echo accepted ;;
    health)
        test "$(cat machine)" = "running $2"
        if test -f cold; then echo starting; else echo healthy; fi ;;
    receipt)
        test "$#" -eq 3
        test "$2" = home.test
        case "$3" in ''|*[!a-zA-Z0-9._-]*) exit 1 ;; esac
        file="receipt-$3"
        test -f "$file" && test ! -L "$file" || exit 1
        cat "$file" ;;
    serve)
        test "$2" = home.test
        test "$(cat machine)" = "running $4"
        test ! -f cold
        if test ! -f "receipt-$3"; then
            echo "$2 $3 $4" > "receipt-$3"
            echo "$2 $3 $4" >> deliveries
        fi
        test ! -f lose-serve || exit 1
        echo served ;;
    *) exit 2 ;;
esac
