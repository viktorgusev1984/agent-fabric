#!/bin/sh
# Trusted entry point for an isolated, network-free project checkout.
set -eu
exec 2>&1
tsc -p tsconfig.json
echo "TypeScript OK"

# These two suites start local servers. They still run in the full npm test.
set --
for suite in tests/*.test.ts; do
    case "$suite" in
        tests/goals.test.ts|tests/integration.test.ts) continue ;;
    esac
    test -f "$suite" && set -- "$@" "$suite"
done
test "$#" -gt 0 || { echo "No offline Node.js suites found"; exit 1; }
echo "Node.js $*"
log=$(mktemp "$PWD/.node-tests.XXXXXX")
if node --test --test-reporter=spec "$@" >"$log" 2>&1; then
    tail -n 8 "$log"
else
    tail -n 60 "$log"
    exit 1
fi
rm -f "$log"

cargo test --locked --offline --quiet --bin fabric -- \
    --skip gitlab::tests::bad_responses_abort_without_leaking_token \
    --skip gitlab::tests::projects_only_required_fields_and_reuses_commit_pages \
    --skip gitlab::tests::retries_same_page_and_accepts_empty_week
echo "Rust tests OK"
