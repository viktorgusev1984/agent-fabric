#!/bin/sh
set -eu
cd "$(dirname "$0")"
umask 077
if [ ! -x node_modules/.bin/tsc ] || [ package-lock.json -nt node_modules/.package-lock.json ]; then
  npm ci
fi
npm run build
cargo build --locked
exec ./target/debug/fabric serve --demo
