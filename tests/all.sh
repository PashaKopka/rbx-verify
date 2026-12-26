#!/bin/sh
# Every offline check, with independent parts running side by side.
# Never contacts the real Studio.
set -u
cd "$(dirname "$0")/.."
cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings || exit 1
logs=$(mktemp -d)
cargo test --locked --no-run --message-format=json 2>/dev/null |
    sed -n '/"overflow_checks":[a-z]*,"test":true/s/.*"executable":"\([^"]*\)".*/\1/p' | sort -u > "$logs/tests"
[ -s "$logs/tests" ] || { echo "no tests were built"; exit 1; }
part() {
    name=$1
    shift
    if "$@" > "$logs/$name.log" 2>&1; then
        echo "ok      $name $(sed -n 's/^test result: ok. \([0-9]* passed\).*/\1/p' "$logs/$name.log")"
    else
        echo "FAILED  $name"
        cat "$logs/$name.log"
        touch "$logs/failed"
    fi
}
while read -r test; do
    name=${test##*/}
    part "${name%-*}" "$test" --include-ignored --test-threads 8 &
done < "$logs/tests"
part harness.luau luau tests/harness.luau &
part session.luau lune run tests/session.luau &
part cloud.luau lune run tests/cloud.luau &
wait
[ -e "$logs/failed" ]
failed=$?
rm -r "$logs"
[ "$failed" -ne 0 ]
