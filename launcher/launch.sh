#!/bin/sh
# Development launcher: starts the client in offline mode from a release build
# of this repository (development and private tests only, docs/legal.md
# rule 7). Usage: launch.sh [extra client arguments]
set -e
cd "$(dirname "$0")/.."

if [ ! -x target/release/client ]; then
    echo "The game is not built yet. Build it with:"
    echo "    cargo build --release -p client"
    exit 1
fi

exec target/release/client --offline-name Player "$@"
