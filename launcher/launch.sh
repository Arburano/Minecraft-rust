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

# The client takes the offline name once: the default is added only when the
# caller does not pass one of its own.
name="--offline-name Player"
for arg in "$@"; do
    case "$arg" in
        --offline-name) name=""; break ;;
        --offline-name=*) name=""; break ;;
    esac
done

# shellcheck disable=SC2086
exec target/release/client $name "$@"
