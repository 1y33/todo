# todo

Fast, nested, agent-aware to-do lists in plain text — zero dependencies, one
small Rust binary.

```text
1. [ ] rework the todo app
  1.1 [ ] nested sub-todos
    1.1.1 [x] done items keep their time
  1.2 [ ] agent auto-injection
2. [ ] ship it  (due 2026-01-10 15:00)
```

## Showcase

![todo showcase](assets/showcase.png)

A [blood-lang.org](https://blood-lang.org)-style poster for the CLI. The plain
ASCII version is in [`assets/showcase.txt`](assets/showcase.txt); the HTML source
is `assets/showcase.html`.

## Install

```sh
git clone git@github.com:1y33/todo.git
cd todo
./install.sh            # builds release, installs ~/.local/bin/todo, runs setup
```

Or just `cargo build --release && cargo test` for development; the binary is
`target/release/todo`.

`todo setup` does three things, and `todo setup --off` removes all three:

1. copies the binary to `~/.local/bin/todo`
2. writes a rule block (`<!-- todo:rule -->` … `<!-- /todo:rule -->`) into the
   agent instruction files that exist: `~/.claude/CLAUDE.md`,
   `~/.codex/AGENTS.md`, `~/.pi/agent/AGENTS.md`, `~/.kimi-code/AGENTS.md`
3. registers a Claude Code `UserPromptSubmit` hook running `todo hook`
   (needs `jq`; other agents rely on the rule alone)

`todo setup` replaces `~/.local/bin/todo` only if it is already a `todo`
binary; a foreign file is refused unless you pass `todo setup --force`. If
the hook cannot be registered nothing else is changed.

## How agents know to use it

- **The rule** (above) teaches them the `todo` command: what to add, when to
  tick, when to split an item into sub-items, when to reword or remove.
- **The hook** (`todo hook`) runs on every Claude Code message and, while
  logging is on for the project, injects one line reminding the agent to log
  what the message asks for.
- **Logging** is per project (`todo log on|off`, default on) and lives in the
  list file as `<!-- log: on -->`.
- **Sending a to-do to an agent** is just the agent running `todo`.

## Usage

```sh
todo                            # this project's list, numbered and nested
todo all                        # every project's list
todo add "fix the parser"       # add a top-level item
todo add "handle nested lines" -u 1     # add as sub-item of item 1
todo add "write tests" --due "2026-01-10 15:00"
todo done 1.1                   # tick by number...
todo done "write tests"         # ...or by exact text
todo undo 1.1
todo edit 1.1 "handle CRLF too"
todo move 2 -u 1                # re-parent; todo move 2 --root goes top-level
todo rm 1.2
todo clear                      # drop finished items (keeps open descendants)
todo log on|off
todo path                       # show project folder and list file
todo rule                       # print the agents' rule
todo hook                       # print the per-prompt reminder
todo setup [--off]
```

`-p <folder>` picks a project before the command; otherwise the project is the
git repo you're in (worktrees share the main checkout's list), else the cwd.

### Storage

Plain text, one file per project:
`~/.local/share/todo/lists/<slug>.md` (`$XDG_DATA_HOME/todo/lists`).

```text
<!-- folder: /home/me/src/app -->
<!-- log: on -->
- [ ] parent item <!-- due: 2026-01-02 15:00 -->
  - [ ] child item
    - [x] done child <!-- done: 2026-01-01 10:00 -->
```

Two spaces per nesting level; metadata comments are optional; edit by hand and
the CLI keeps working.

## Tests

```sh
cargo test          # 26 unit tests + 19 end-to-end tests = 45, all in ~0.1s
```

- **Unit tests** live beside the code (`src/store.rs`, `src/agent.rs`,
  `src/main.rs`, `src/util.rs`): nested parse/render round-trips, trailing
  metadata, overlapping delimiters (`<!-->`), strict indentation, invalid
  metadata values, folder whitespace round-trip, text validation, deep
  reparenting with index rebasing, cycle rejection, clear semantics, CRLF and
  marker-balance handling, shell quoting, output rendering, path-aware `~`,
  atomic-write permissions and temp cleanup.
- **End-to-end tests** (`tests/e2e.rs`) spawn the real binary with isolated
  `HOME`/`XDG_DATA_HOME` sandboxes and cover: nested add → edit → move → done →
  undo → clear (checking the persisted Markdown), strict argument validation
  leaving files byte-identical, flag values never consuming flags, literal
  `--help` after `--`, corruption and malformed input safety, slug-colliding
  folders, git subdirs + linked worktrees + `-p`, log gating of `todo hook`,
  `setup` / `setup --off` idempotence, foreign binary/hook protection,
  `--force`, missing-jq rollback, file permission preservation, concurrent
  adds from 12 processes (no lost items), and closed pipes exiting quietly.

## Why it's fast

- **Zero dependencies** — `std` only. Clean release build ~4.5s, binary ~480 KB.
- **No daemon, no index, no DB** — one tiny text file per project, atomic write
  (unique tmp + rename), output rendered into one string and written once.
- **One `git` call per run** (`rev-parse --path-format=absolute --git-common-dir
  --show-toplevel`); `~2.7 ms` per invocation including process start.
- **Concurrency-safe** — mutations take a per-project file lock
  (`File::lock`), reload, then save atomically, so parallel agents never lose
  each other's items.
- **Release profile**: `opt-level = 3`, fat LTO, one codegen unit, stripped,
  `panic = "abort"`.
- **Easy to change**: ~1100 lines + tests across four small modules:
  - `src/store.rs` — data model, plain-text parse/render, tree ops, locking store
  - `src/agent.rs` — rule injection, Claude hook, self-install
  - `src/main.rs` — argument parsing, commands, rendering
  - `src/util.rs` — atomic writes, local time
  - `tests/e2e.rs` — process-level tests

## Safety details

- Unknown lines, bad indentation, invalid metadata values or unreadable files
  are reported as errors and never rewritten (a hand-edited list can't be
  clobbered); every save is checked to parse back identically first.
- Item text and due values must be one line and free of `<!--` / `-->`, so
  no input can turn into metadata or a second line later.
- Duplicate item texts are rejected with their numbers instead of guessing;
  use the number.
- Flags are validated strictly (`--due` twice, unknown flags, extra arguments,
  flag-looking values); `--help` only counts before `--`, and `version`
  rejects extras.
- Writes are atomic (`create_new` temp, original permissions preserved, rename)
  and mutations are serialised with a per-project file lock.
- `setup` owns only its own things: rule markers are checked for balance before
  touching a file, only our exact hook command is added/removed, uninstall
  never creates files, a foreign `~/.local/bin/todo` is refused (or kept on
  uninstall), and failures roll back/keep the binary.

## License

MIT
