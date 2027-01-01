#!/bin/sh
# Build and install todo: cargo build release, then `todo setup` copies the
# binary to ~/.local/bin/todo and wires up the agent rule + hook.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "$here"
cargo build --release
exec ./target/release/todo setup "$@"
