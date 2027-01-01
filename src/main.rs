mod agent;
mod store;
mod util;

use std::env;
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::process::ExitCode;

use store::{Item, Store};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPO: &str = "github.com/1y33/todo";

fn version_line() -> String {
    format!("todo {VERSION} ({REPO})\n")
}

const HELP: &str = "\
todo — fast, nested to-do lists in plain text, shared with your agents

usage: todo [-p <folder>] [command]

  todo (ls)                      this project's list, numbered and nested
  todo all                       every project's list
  todo add <text> [-u <n>]       add an item (with -u, as a sub-item of item n)
  todo add <text> --due <when>   add with a due time
  todo done|undo <n|text>        tick or untick an item
  todo edit <n|text> <new text>  reword an item
  todo move <n> -u <m> | --root  move an item under another (or to the top)
  todo rm <n|text>               delete an item and its sub-items
  todo clear                     delete finished items
  todo log [on|off]              agents log requests in this project (default on)
  todo path                      show the project folder and list file
  todo rule                      print the agents' to-do rule
  todo hook                      print the per-prompt reminder (for agent hooks)
  todo setup [--off | --force]   install/remove the rule, hook and ~/.local/bin/todo

  -p <folder>                    pick a project (default: the git repo you are in)

Items are addressed by their display number (1, 1.2, 1.2.3) or their exact text.
Lists are plain text at ~/.local/share/todo/lists/<slug>.md.
";

fn main() -> ExitCode {
    match run() {
        Ok(out) => match emit(&out) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("todo: {e}");
                ExitCode::from(1)
            }
        },
        Err(msg) => {
            eprintln!("todo: {msg}");
            ExitCode::from(1)
        }
    }
}

/// Write the whole output at once; a closed pipe (e.g. `todo all | head`) is a
/// normal way to stop, not an error.
fn emit(s: &str) -> io::Result<()> {
    if s.is_empty() {
        return Ok(());
    }
    let mut out = io::stdout().lock();
    match out.write_all(s.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

fn run() -> Result<String, String> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    // --help before "--" prints help; after "--" it is literal text.
    let stop = args.iter().position(|a| a == "--").unwrap_or(args.len());
    if args[..stop].iter().any(|a| a == "-h" || a == "--help") {
        return Ok(HELP.to_string());
    }
    if matches!(
        args.first().map(String::as_str),
        Some("-V") | Some("--version")
    ) {
        if args.len() != 1 {
            return Err("usage: todo --version".into());
        }
        return Ok(version_line());
    }
    let mut project: Option<String> = None;
    if matches!(
        args.first().map(String::as_str),
        Some("-p") | Some("--project")
    ) {
        if args.len() < 2 {
            return Err("usage: todo -p <folder> <command>".into());
        }
        project = Some(args[1].clone());
        args.drain(..2);
    }
    let cmd = args.first().cloned().unwrap_or_else(|| "list".into());
    let rest: &[String] = if args.is_empty() { &[] } else { &args[1..] };
    let p = project.as_deref();

    match cmd.as_str() {
        "list" | "ls" => cmd_list(p, rest),
        "all" => cmd_all(rest),
        "add" => cmd_add(p, rest),
        "done" | "check" => cmd_done(p, rest, true),
        "undo" | "uncheck" => cmd_done(p, rest, false),
        "edit" | "reword" => cmd_edit(p, rest),
        "move" | "mv" => cmd_move(p, rest),
        "rm" | "delete" => cmd_rm(p, rest),
        "clear" => cmd_clear(p, rest),
        "log" => cmd_log(p, rest),
        "path" => cmd_path(p, rest),
        "rule" => {
            no_args(rest, "todo rule")?;
            Ok(format!("{}\n", agent::RULE))
        }
        "hook" => {
            no_args(rest, "todo hook")?;
            Ok(agent::hook_reminder()
                .map(|m| format!("{m}\n"))
                .unwrap_or_default())
        }
        "setup" | "install" => cmd_setup(rest),
        "version" => {
            no_args(rest, "todo version")?;
            Ok(version_line())
        }
        other => Err(format!("unknown command \"{other}\"; run `todo --help`")),
    }
}

// --- helpers ---------------------------------------------------------------

fn no_args(rest: &[String], usage: &str) -> Result<(), String> {
    if rest.is_empty() {
        Ok(())
    } else {
        Err(format!("usage: {usage}"))
    }
}

fn open(project: Option<&str>) -> Result<(Store, String), String> {
    Ok((Store::new(), store::resolve_folder(project)?))
}

fn next_value(rest: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    match rest.get(*i) {
        // A value starting with '-' is almost certainly the next flag.
        Some(v) if !v.is_empty() && !v.starts_with('-') => Ok(v.clone()),
        _ => Err(format!("{flag} needs a value")),
    }
}

fn non_empty(v: &str, flag: &str) -> Result<String, String> {
    if v.is_empty() {
        Err(format!("{flag} needs a value"))
    } else {
        Ok(v.to_string())
    }
}

fn set_once(slot: &mut Option<String>, value: String, flag: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("{flag} given twice"));
    }
    *slot = Some(value);
    Ok(())
}

fn render_items(items: &[Item], prefix: &str, depth: usize, out: &mut String) {
    for (i, it) in items.iter().enumerate() {
        let num = if prefix.is_empty() {
            format!("{}", i + 1)
        } else {
            format!("{prefix}.{}", i + 1)
        };
        let label = if depth == 0 {
            format!("{num}. ")
        } else {
            format!("{num} ")
        };
        let box_ = if it.done { 'x' } else { ' ' };
        let _ = write!(
            out,
            "{}{label}[{box_}] {}",
            store::INDENT.repeat(depth),
            it.text
        );
        if let Some(d) = &it.due {
            let _ = write!(out, "  (due {d})");
        }
        if let Some(d) = &it.done_at {
            let _ = write!(out, "  (done {d})");
        }
        out.push('\n');
        render_items(&it.children, &num, depth + 1, out);
    }
}

// --- commands --------------------------------------------------------------

fn cmd_list(project: Option<&str>, rest: &[String]) -> Result<String, String> {
    no_args(rest, "todo list")?;
    let (store, folder) = open(project)?;
    let list = store.load(&folder)?;
    let mut out = String::new();
    if list.items.is_empty() {
        let _ = writeln!(out, "No to-dos for {}", store::tilde(&list.folder));
    } else {
        render_items(&list.items, "", 0, &mut out);
    }
    Ok(out)
}

fn cmd_all(rest: &[String]) -> Result<String, String> {
    no_args(rest, "todo all")?;
    let lists = Store::new().all()?;
    let mut out = String::new();
    if lists.is_empty() {
        out.push_str("No to-dos anywhere\n");
    }
    for l in lists {
        let _ = writeln!(out, "{}", store::tilde(&l.folder));
        render_items(&l.items, "", 1, &mut out);
    }
    Ok(out)
}

fn cmd_add(project: Option<&str>, rest: &[String]) -> Result<String, String> {
    const USAGE: &str = "usage: todo add [--due WHEN] [-u N] <text>";
    let mut words: Vec<String> = Vec::new();
    let mut due: Option<String> = None;
    let mut under: Option<String> = None;
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        match a {
            "--due" => {
                let v = next_value(rest, &mut i, "--due")?;
                set_once(&mut due, v, "--due")?;
            }
            "-u" | "--under" => {
                let v = next_value(rest, &mut i, a)?;
                set_once(&mut under, v, a)?;
            }
            "--" => {
                words.extend(rest[i + 1..].iter().cloned());
                break;
            }
            _ if a.starts_with("--due=") => {
                let v = non_empty(&a["--due=".len()..], "--due")?;
                set_once(&mut due, v, "--due")?;
            }
            _ if a.starts_with("--under=") => {
                let v = non_empty(&a["--under=".len()..], "--under")?;
                set_once(&mut under, v, "--under")?;
            }
            _ if a.starts_with('-') && a.len() > 1 => {
                return Err(format!(
                    "unknown flag \"{a}\" (use -- before text that starts with -)"
                ));
            }
            _ => words.push(rest[i].clone()),
        }
        i += 1;
    }
    let text = words.join(" ").trim().to_string();
    if text.is_empty() {
        return Err(USAGE.into());
    }
    store::validate_text(&text, "item text")?;
    if let Some(d) = &due {
        store::validate_text(d, "--due value")?;
    }
    let (store, folder) = open(project)?;
    store.update(&folder, |list| {
        let item = Item {
            text: text.clone(),
            due: due.clone(),
            ..Default::default()
        };
        match &under {
            Some(key) => {
                let path = store::locate(&list.items, key)?;
                let parent_num = store::number(&path);
                let parent = store::get_mut(&mut list.items, &path)
                    .ok_or_else(|| format!("No item \"{key}\""))?;
                let idx = parent.children.len() + 1;
                parent.children.push(item);
                Ok(format!(
                    "Added under {parent_num}: {text} ({parent_num}.{idx})\n"
                ))
            }
            None => {
                list.items.push(item);
                Ok(format!("Added {}: {text}\n", list.items.len()))
            }
        }
    })
}

fn cmd_done(project: Option<&str>, rest: &[String], on: bool) -> Result<String, String> {
    let verb = if on { "done" } else { "undo" };
    let [key] = rest else {
        return Err(format!("usage: todo {verb} <n|text>"));
    };
    let (store, folder) = open(project)?;
    store.update(&folder, |list| {
        let path = store::locate(&list.items, key)?;
        let num = store::number(&path);
        let it =
            store::get_mut(&mut list.items, &path).ok_or_else(|| format!("No item \"{key}\""))?;
        let text = it.text.clone();
        if on {
            if !it.done {
                it.done = true;
                it.done_at = Some(util::now());
            }
        } else {
            it.done = false;
            it.done_at = None;
        }
        Ok(format!(
            "{} {num}: {text}\n",
            if on { "Done" } else { "Reopened" }
        ))
    })
}

fn cmd_edit(project: Option<&str>, rest: &[String]) -> Result<String, String> {
    let (key, words) = rest
        .split_first()
        .ok_or("usage: todo edit <n|text> <new text>")?;
    let new_text = words.join(" ").trim().to_string();
    if new_text.is_empty() {
        return Err("usage: todo edit <n|text> <new text>".into());
    }
    store::validate_text(&new_text, "item text")?;
    let (store, folder) = open(project)?;
    store.update(&folder, |list| {
        let path = store::locate(&list.items, key)?;
        let num = store::number(&path);
        store::get_mut(&mut list.items, &path)
            .ok_or_else(|| format!("No item \"{key}\""))?
            .text = new_text.clone();
        Ok(format!("Now {num}: {new_text}\n"))
    })
}

fn cmd_move(project: Option<&str>, rest: &[String]) -> Result<String, String> {
    const USAGE: &str = "usage: todo move <n> (--under <m> | --root)";
    let mut key: Option<String> = None;
    let mut under: Option<String> = None;
    let mut root = false;
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        match a {
            "-u" | "--under" => {
                if root {
                    return Err(USAGE.into());
                }
                let v = next_value(rest, &mut i, a)?;
                set_once(&mut under, v, a)?;
            }
            "--root" => {
                if root || under.is_some() {
                    return Err(USAGE.into());
                }
                root = true;
            }
            _ if a.starts_with("--under=") => {
                if root {
                    return Err(USAGE.into());
                }
                let v = non_empty(&a["--under=".len()..], "--under")?;
                set_once(&mut under, v, "--under")?;
            }
            _ if a.starts_with('-') && a.len() > 1 => {
                return Err(format!("unknown flag \"{a}\""));
            }
            other => {
                if key.is_some() {
                    return Err(USAGE.into());
                }
                key = Some(other.to_string());
            }
        }
        i += 1;
    }
    let key = key.ok_or(USAGE)?;
    if !root && under.is_none() {
        return Err(USAGE.into());
    }
    let (store, folder) = open(project)?;
    store.update(&folder, |list| {
        let from = store::locate(&list.items, &key)?;
        let dest = match &under {
            Some(target) => Some(store::locate(&list.items, target)?),
            None => None,
        };
        let moved = store::move_item(&mut list.items, &from, dest.as_deref())?;
        Ok(match moved.under {
            Some(num) => format!("Moved under {num}: {}\n", moved.text),
            None => format!("Moved to top level: {}\n", moved.text),
        })
    })
}

fn cmd_rm(project: Option<&str>, rest: &[String]) -> Result<String, String> {
    let [key] = rest else {
        return Err("usage: todo rm <n|text>".into());
    };
    let (store, folder) = open(project)?;
    store.update(&folder, |list| {
        let path = store::locate(&list.items, key)?;
        let num = store::number(&path);
        let removed =
            store::remove(&mut list.items, &path).ok_or_else(|| format!("No item \"{key}\""))?;
        Ok(format!("Removed {num}: {}\n", removed.text))
    })
}

fn cmd_clear(project: Option<&str>, rest: &[String]) -> Result<String, String> {
    no_args(rest, "todo clear")?;
    let (store, folder) = open(project)?;
    let n = store.update(&folder, |list| Ok(store::clear_done(&mut list.items)))?;
    Ok(if n == 0 {
        "Nothing finished\n".to_string()
    } else {
        format!(
            "Cleared {n} finished item{}\n",
            if n == 1 { "" } else { "s" }
        )
    })
}

fn cmd_log(project: Option<&str>, rest: &[String]) -> Result<String, String> {
    let (store, folder) = open(project)?;
    match rest {
        [] => {
            let list = store.load(&folder)?;
            Ok(format!(
                "Request logging: {} ({})\n",
                if list.logging() { "on" } else { "off" },
                store::tilde(&list.folder)
            ))
        }
        [v] if v == "on" || v == "off" => {
            let on = v == "on";
            store.update(&folder, |list| {
                list.log = Some(on);
                Ok(())
            })?;
            Ok(format!(
                "Request logging: {v} ({})\n",
                store::tilde(&folder)
            ))
        }
        _ => Err("usage: todo log [on|off]".into()),
    }
}

fn cmd_path(project: Option<&str>, rest: &[String]) -> Result<String, String> {
    no_args(rest, "todo path")?;
    let folder = store::resolve_folder(project)?;
    let store = Store::new();
    Ok(format!(
        "folder: {}\nfile:   {}\n",
        store::tilde(&folder),
        store.file_for(&folder).display()
    ))
}

fn cmd_setup(rest: &[String]) -> Result<String, String> {
    let (off, force) = match rest {
        [] => (false, false),
        [a] if a == "--off" => (true, false),
        [a] if a == "--force" => (false, true),
        _ => return Err("usage: todo setup [--off | --force]".into()),
    };
    let dest = agent::installed_binary();
    let hook_cmd = agent::hook_command(&dest);
    let mut out = String::new();
    if off {
        let files = agent::write_rule(false)?;
        let _ = writeln!(out, "  rule: removed from {} file(s)", files.len());
        if agent::claude_hook(false, &hook_cmd)? {
            out.push_str("  Claude Code hook: removed\n");
        }
        if dest.symlink_metadata().is_ok() {
            if agent::is_our_binary(&dest) {
                std::fs::remove_file(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
                let _ = writeln!(out, "  binary: removed {}", dest.display());
            } else {
                eprintln!(
                    "  binary: left {} alone (it is not a todo binary)",
                    dest.display()
                );
            }
        }
        return Ok(out);
    }
    // Hook first: if jq is missing or settings are broken, nothing else changes.
    let hook_added = agent::claude_hook(true, &hook_cmd)?;
    let dest = match agent::install_self(force) {
        Ok(d) => d,
        Err(e) => {
            if hook_added {
                let _ = agent::claude_hook(false, &hook_cmd);
            }
            return Err(e);
        }
    };
    let files = match agent::write_rule(true) {
        Ok(f) => f,
        Err(e) => {
            if hook_added {
                let _ = agent::claude_hook(false, &hook_cmd);
            }
            let _ = std::fs::remove_file(&dest);
            return Err(e);
        }
    };
    let _ = writeln!(out, "  binary: {}", dest.display());
    for f in &files {
        let _ = writeln!(out, "  rule: {}", f.display());
    }
    if hook_added {
        out.push_str("  Claude Code hook: registered (UserPromptSubmit)\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_nested_numbers_and_metadata() {
        let items = vec![
            Item {
                text: "parent".into(),
                due: Some("2026-01-02".into()),
                children: vec![Item {
                    text: "child".into(),
                    done: true,
                    done_at: Some("2026-01-01 10:00".into()),
                    ..Default::default()
                }],
                ..Default::default()
            },
            Item {
                text: "next".into(),
                ..Default::default()
            },
        ];
        let mut out = String::new();
        render_items(&items, "", 0, &mut out);
        assert_eq!(
            out,
            "1. [ ] parent  (due 2026-01-02)\n  1.1 [x] child  (done 2026-01-01 10:00)\n2. [ ] next\n"
        );
    }
}
