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

## Why it's fast

- **Zero dependencies** — `std` only. Clean release build is a couple of
  seconds, binary is ~400 KB.
- **No daemon, no index, no DB** — reads/writes one tiny text file per project,
  atomic write (tmp + rename).
- **Release profile**: `opt-level = 3`, fat LTO, one codegen unit, stripped,
  `panic = "abort"`.
- **Easy to change**: ~900 lines across three files, each with unit tests:
  - `src/store.rs` — data model, plain-text parse/render, tree ops, project paths
  - `src/agent.rs` — rule injection, Claude hook, self-install, `now()`
  - `src/main.rs` — argument parsing and commands

## License

MIT
