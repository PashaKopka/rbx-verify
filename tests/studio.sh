#!/bin/sh
# Stands in for pgrep and flatpak, so no test ever opens the real Studio.
# The file "pids" lists the running fake Studios. Without it one is running.
case "${0##*/}" in
    pgrep)
        [ -f pids ] || { echo 100; exit; }
        cat pids
        ;;
    flatpak)
        [ "$*" = "run org.vinegarhq.Vinegar" ] || exit 9
        echo run >> launches
        [ "$CASE" = no_launch ] && exit 1
        [ -f pids ] || echo 100 > pids
        echo "20$(wc -l < launches | tr -d ' ')" >> pids
        ;;
esac
