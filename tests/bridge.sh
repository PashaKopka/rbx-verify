#!/bin/sh
set -eu
read_call() {
    IFS= read -r line
    printf '%s\n' "$line" >> calls
}
reply() {
    read_call
    printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"
}
if [ -n "${QUEUE_TRACE:-}" ]; then
    echo "start $N" >> "$QUEUE_TRACE"
    if [ "$CASE" = hang ]; then read_call; read_call; exit; fi
    /bin/sleep 0.04
fi
reply 1 '{"protocolVersion":"2025-06-18"}'
read_call
extra=''
if [ "$CASE" = future ]; then extra=',"session_id":{}'; fi
reply 2 '{"tools":[{"name":"list_roblox_studios"},{"name":"get_studio_state"},{"name":"start_stop_play","inputSchema":{"properties":{"is_start":{},"studio_id":{}'"$extra"'}}}]}'
edit='{\"id\":\"a\",\"placeId\":42,\"mode\":\"Edit\"}'
play='{\"id\":\"a\",\"placeId\":42,\"mode\":\"Play\"}'
studios=$edit
case "$CASE" in
    closed) studios='' ;;
    ambiguous) studios="$edit,$edit" ;;
    wrong) studios='{\"placeId\":43}' ;;
    unpublished) studios='{\"file\":\"local\"}' ;;
    play) studios=$play ;;
esac
list() {
    reply "$1" '{"content":[{"type":"text","text":"{\"studios\":['"$studios"']}"}]}'
}
list 3
if [ "$CASE" = disconnect ]; then read_call; exit; fi
mode=Edit
case "$CASE" in
    takeover) studios=$play ;;
    replaced) studios='{\"id\":\"b\",\"placeId\":42,\"mode\":\"Edit\"}' ;;
    state_mismatch) mode=Play ;;
esac
reply 4 '{"content":[{"type":"text","text":"- Current Studio Mode: '"$mode"'"}]}'
if [ -n "${QUEUE_TRACE:-}" ]; then echo "end $N" >> "$QUEUE_TRACE"; fi
list 5
while read_call; do exit 1; done
