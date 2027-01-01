#!/bin/sh
# Build and install todo: release binary -> ~/.local/bin/todo, then `todo setup`.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "$here"
cargo build --release
install -d "$HOME/.local/bin"
cp target/release/todo "$HOME/.local/bin/todo"
chmod +x "$HOME/.local/bin/todo"
exec "$HOME/.local/bin/todo" setup "$@"
