#!/bin/sh
set -eu
read_call() {
    IFS= read -r line || return 1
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
reply 2 '{"tools":[{"name":"execute_luau","inputSchema":{"properties":{"studio_id":{},"datamodel_type":{},"code":{}}}},{"name":"list_roblox_studios"},{"name":"get_studio_state"},{"name":"start_stop_play","inputSchema":{"properties":{"is_start":{},"studio_id":{}'"$extra"'}}}]}'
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
offset=0
if [ "$CASE" = delayed ]; then
    studios=''
    list 3
    studios=$edit
    offset=1
fi
list $((3+offset))
if [ "$CASE" = disconnect ]; then read_call; exit; fi
mode=Edit
case "$CASE" in
    takeover) studios=$play ;;
    replaced) studios='{\"id\":\"b\",\"placeId\":42,\"mode\":\"Edit\"}' ;;
    state_mismatch) mode=Play ;;
esac
reply $((4+offset)) '{"content":[{"type":"text","text":"- Current Studio Mode: '"$mode"'"}]}'
if [ -n "${QUEUE_TRACE:-}" ]; then echo "end $N" >> "$QUEUE_TRACE"; fi
list $((5+offset))
if [ -f edit-reply ]; then
    read_call
    case "$CASE" in
        transient) printf 'dirty' > src/Shared.luau; printf 'private' > src/Shared.luau ;;
        added) printf 'new' > src/New.luau ;;
        deleted) /bin/rm src/Shared.luau ;;
        changed) printf 'dirty' > src/Shared.luau ;;
        post_play) studios=$play ;;
        post_replace) studios='{\"id\":\"b\",\"placeId\":42,\"mode\":\"Edit\"}'  ;;
        broken) exit ;;
    esac
    /bin/cat edit-reply
    list $((7+offset))
    reply $((8+offset)) '{"content":[{"type":"text","text":"- Current Studio Mode: Edit"}]}'
    list $((9+offset))
fi
while read_call; do exit 1; done
