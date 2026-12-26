#!/bin/sh
# Stands in for pgrep and flatpak, so no test ever opens the real Studio.
# The file "pids" lists the running fake Studios. Without it one is running.
# The file "real" names one that is a true process, which a test may close.
case "${0##*/}" in
    pgrep)
        [ -f pids ] || { echo 100; exit; }
        real=$(cat real 2>/dev/null)
        while read -r pid; do
            [ "$pid" = "$real" ] && ! grep -q 'State:.[^Z]' "/proc/$pid/status" 2>/dev/null && continue
            echo "$pid"
        done < pids
        ;;
    flatpak)
        [ "$*" = "run org.vinegarhq.Vinegar" ] || exit 9
        echo run >> launches
        [ "$CASE" = no_launch ] && exit 1
        [ -f pids ] || echo 100 > pids
        echo "20$(wc -l < launches | tr -d ' ')" >> pids
        ;;
esac
