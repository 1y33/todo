mod agent;
mod store;

use std::env;
use std::process::ExitCode;

use store::{Item, List, Store};

const VERSION: &str = env!("CARGO_PKG_VERSION");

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
  todo setup [--off]             install/remove the rule, hook and ~/.local/bin/todo

  -p <folder>                    pick a project (default: the git repo you are in)

Items are addressed by their display number (1, 1.2, 1.2.3) or their exact text.
Lists are plain text at ~/.local/share/todo/lists/<slug>.md.
";

fn main() -> ExitCode {
    // Die quietly on a closed pipe (e.g. `todo all | head`) instead of panicking.
    #[cfg(unix)]
    unsafe {
        unsafe extern "C" {
            fn signal(sig: i32, handler: usize) -> usize;
        }
        signal(13 /* SIGPIPE */, 0 /* SIG_DFL */);
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("todo: {msg}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let mut args: Vec<String> = env::args().skip(1).collect();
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

    match cmd.as_str() {
        "list" | "ls" => cmd_list(&project),
        "all" => cmd_all(),
        "add" => cmd_add(&project, rest),
        "done" | "check" => cmd_done(&project, rest, true),
        "undo" | "uncheck" => cmd_done(&project, rest, false),
        "edit" | "reword" => cmd_edit(&project, rest),
        "move" | "mv" => cmd_move(&project, rest),
        "rm" | "delete" => cmd_rm(&project, rest),
        "clear" => cmd_clear(&project),
        "log" => cmd_log(&project, rest),
        "path" => cmd_path(&project),
        "rule" => {
            println!("{}", agent::RULE);
            Ok(())
        }
        "hook" => {
            if let Some(msg) = agent::hook_reminder() {
                println!("{msg}");
            }
            Ok(())
        }
        "setup" | "install" => cmd_setup(rest),
        "help" | "-h" | "--help" => {
            print!("{HELP}");
            Ok(())
        }
        "version" | "-V" | "--version" => {
            println!("todo {VERSION}");
            Ok(())
        }
        other => Err(format!("unknown command \"{other}\"; run `todo --help`")),
    }
}

// --- helpers ---------------------------------------------------------------

fn with_list(project: &Option<String>) -> Result<(Store, List), String> {
    let folder = store::resolve_folder(project.as_deref());
    let store = Store::new();
    let list = store.load(&folder);
    Ok((store, list))
}

fn save(store: &Store, list: &List) -> Result<(), String> {
    store
        .save(list)
        .map_err(|e| format!("could not save list: {e}"))
}

fn find(list: &List, key: &str) -> Result<Vec<usize>, String> {
    store::resolve(&list.items, key).ok_or_else(|| format!("No item \"{key}\""))
}

fn print_items(items: &[Item], prefix: &str, depth: usize) {
    for (i, it) in items.iter().enumerate() {
        let num = if prefix.is_empty() {
            format!("{}", i + 1)
        } else {
            format!("{prefix}.{}", i + 1)
        };
        let box_ = if it.done { 'x' } else { ' ' };
        let mut meta = String::new();
        if let Some(d) = &it.due {
            meta.push_str(&format!("  (due {d})"));
        }
        if let Some(d) = &it.done_at {
            meta.push_str(&format!("  (done {d})"));
        }
        let label = if depth == 0 {
            format!("{num}. ")
        } else {
            format!("{num} ")
        };
        println!(
            "{}{label}[{box_}] {}{meta}",
            store::INDENT.repeat(depth),
            it.text
        );
        print_items(&it.children, &num, depth + 1);
    }
}

// --- commands --------------------------------------------------------------

fn cmd_list(project: &Option<String>) -> Result<(), String> {
    let (_, list) = with_list(project)?;
    if list.items.is_empty() {
        println!("No to-dos for {}", store::tilde(&list.folder));
    } else {
        print_items(&list.items, "", 0);
    }
    Ok(())
}

fn cmd_all() -> Result<(), String> {
    let store = Store::new();
    let lists = store.all();
    if lists.is_empty() {
        println!("No to-dos anywhere");
    }
    for l in lists {
        println!("{}", store::tilde(&l.folder));
        print_items(&l.items, "", 1);
    }
    Ok(())
}

fn cmd_add(project: &Option<String>, rest: &[String]) -> Result<(), String> {
    let mut text_parts: Vec<String> = Vec::new();
    let mut due: Option<String> = None;
    let mut under: Option<String> = None;
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        match a {
            "--due" => {
                i += 1;
                due = Some(rest.get(i).ok_or("--due needs a value")?.clone());
            }
            "-u" | "--under" => {
                i += 1;
                under = Some(rest.get(i).ok_or("-u needs an item number")?.clone());
            }
            "--" => {
                text_parts.extend(rest[i + 1..].iter().cloned());
                break;
            }
            _ if a.starts_with("--due=") => due = Some(a["--due=".len()..].to_string()),
            _ if a.starts_with("--under=") => under = Some(a["--under=".len()..].to_string()),
            _ => text_parts.push(rest[i].clone()),
        }
        i += 1;
    }
    let text = text_parts.join(" ").trim().to_string();
    if text.is_empty() {
        return Err("usage: todo add [--due WHEN] [-u N] <text>".into());
    }
    let (store, mut list) = with_list(project)?;
    let item = Item {
        text: text.clone(),
        due,
        ..Default::default()
    };
    let msg = match under {
        Some(key) => {
            let path = find(&list, &key)?;
            let parent_num = store::number(&path);
            store::get_mut(&mut list.items, &path)
                .ok_or_else(|| format!("No item \"{key}\""))?
                .children
                .push(item);
            format!("Added under {parent_num}: {text}")
        }
        None => {
            list.items.push(item);
            format!("Added: {text}")
        }
    };
    save(&store, &list)?;
    println!("{msg}");
    Ok(())
}

fn cmd_done(project: &Option<String>, rest: &[String], on: bool) -> Result<(), String> {
    let key = rest
        .first()
        .ok_or_else(|| format!("usage: todo {} <n|text>", if on { "done" } else { "undo" }))?;
    let (store, mut list) = with_list(project)?;
    let path = find(&list, key)?;
    let num = store::number(&path);
    let it = store::get_mut(&mut list.items, &path).ok_or_else(|| format!("No item \"{key}\""))?;
    let text = it.text.clone();
    if on {
        if !it.done {
            it.done = true;
            it.done_at = Some(agent::now());
        }
    } else {
        it.done = false;
        it.done_at = None;
    }
    save(&store, &list)?;
    println!("{} {num}: {text}", if on { "Done" } else { "Reopened" });
    Ok(())
}

fn cmd_edit(project: &Option<String>, rest: &[String]) -> Result<(), String> {
    let key = rest.first().ok_or("usage: todo edit <n|text> <new text>")?;
    let new_text = rest[1..].join(" ").trim().to_string();
    if new_text.is_empty() {
        return Err("usage: todo edit <n|text> <new text>".into());
    }
    let (store, mut list) = with_list(project)?;
    let path = find(&list, key)?;
    let num = store::number(&path);
    store::get_mut(&mut list.items, &path)
        .ok_or_else(|| format!("No item \"{key}\""))?
        .text = new_text.clone();
    save(&store, &list)?;
    println!("Now {num}: {new_text}");
    Ok(())
}

fn cmd_move(project: &Option<String>, rest: &[String]) -> Result<(), String> {
    let mut key: Option<String> = None;
    let mut under: Option<String> = None;
    let mut root = false;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "-u" | "--under" => {
                i += 1;
                under = Some(rest.get(i).ok_or("-u needs an item number")?.clone());
            }
            "--root" => root = true,
            _ if rest[i].starts_with("--under=") => {
                under = Some(rest[i]["--under=".len()..].to_string())
            }
            other => {
                if key.is_none() {
                    key = Some(other.to_string());
                } else {
                    return Err("usage: todo move <n> (--under <m> | --root)".into());
                }
            }
        }
        i += 1;
    }
    let key = key.ok_or("usage: todo move <n> (--under <m> | --root)")?;
    if !root && under.is_none() {
        return Err("usage: todo move <n> (--under <m> | --root)".into());
    }
    let (store, mut list) = with_list(project)?;
    let path = find(&list, &key)?;
    let mut tpath = None;
    if let Some(target) = &under {
        let tp = find(&list, target)?;
        if tp.len() >= path.len() && tp[..path.len()] == path[..] {
            return Err("Cannot move an item under itself".into());
        }
        tpath = Some(tp);
    }
    let removed =
        store::remove(&mut list.items, &path).ok_or_else(|| format!("No item \"{key}\""))?;
    let text = removed.text.clone();
    if root {
        list.items.push(removed);
        save(&store, &list)?;
        println!("Moved to top level: {text}");
        return Ok(());
    }
    let mut tp = tpath.unwrap();
    let common = tp.iter().zip(&path).take_while(|(a, b)| a == b).count();
    if common < path.len() && tp[..common] == path[..common] && tp[common] > path[common] {
        tp[common] -= 1;
    }
    let parent_num = store::number(&tp);
    store::get_mut(&mut list.items, &tp)
        .ok_or("Target moved away")?
        .children
        .push(removed);
    save(&store, &list)?;
    println!("Moved under {parent_num}: {text}");
    Ok(())
}

fn cmd_rm(project: &Option<String>, rest: &[String]) -> Result<(), String> {
    let key = rest.first().ok_or("usage: todo rm <n|text>")?;
    let (store, mut list) = with_list(project)?;
    let path = find(&list, key)?;
    let num = store::number(&path);
    let removed =
        store::remove(&mut list.items, &path).ok_or_else(|| format!("No item \"{key}\""))?;
    save(&store, &list)?;
    println!("Removed {num}: {}", removed.text);
    Ok(())
}

fn cmd_clear(project: &Option<String>) -> Result<(), String> {
    let (store, mut list) = with_list(project)?;
    let n = store::clear_done(&mut list.items);
    if n == 0 {
        println!("Nothing finished");
    } else {
        save(&store, &list)?;
        println!("Cleared {n} finished item{}", if n == 1 { "" } else { "s" });
    }
    Ok(())
}

fn cmd_log(project: &Option<String>, rest: &[String]) -> Result<(), String> {
    let (store, mut list) = with_list(project)?;
    match rest.first().map(String::as_str) {
        None => {
            println!(
                "Request logging: {} ({})",
                if list.logging() { "on" } else { "off" },
                store::tilde(&list.folder)
            );
        }
        Some(v @ ("on" | "off")) => {
            list.log = Some(v == "on");
            save(&store, &list)?;
            println!("Request logging: {v} ({})", store::tilde(&list.folder));
        }
        Some(_) => return Err("usage: todo log [on|off]".into()),
    }
    Ok(())
}

fn cmd_path(project: &Option<String>) -> Result<(), String> {
    let folder = store::resolve_folder(project.as_deref());
    let store = Store::new();
    println!("folder: {}", store::tilde(&folder));
    println!("file:   {}", store.file_for(&folder).display());
    Ok(())
}

fn cmd_setup(rest: &[String]) -> Result<(), String> {
    let off = rest.iter().any(|a| a == "--off" || a == "off");
    if off {
        let files = agent::write_rule(false)?;
        println!("  rule: removed from {} file(s)", files.len());
        let dest = agent::installed_binary();
        if dest.exists() {
            std::fs::remove_file(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
            println!("  binary: removed {}", dest.display());
        }
        match agent::claude_hook(false, "") {
            Ok(true) => println!("  Claude Code hook: removed"),
            Ok(false) => {}
            Err(e) => eprintln!("  Claude Code hook: {e}"),
        }
        return Ok(());
    }
    let dest = agent::install_self()?;
    println!("  binary: {}", dest.display());
    let files = agent::write_rule(true)?;
    for f in &files {
        println!("  rule: {}", f.display());
    }
    let hook_cmd = format!("\"{}\" hook", dest.display());
    match agent::claude_hook(true, &hook_cmd) {
        Ok(true) => println!("  Claude Code hook: registered (UserPromptSubmit)"),
        Ok(false) => {}
        Err(e) => eprintln!("  Claude Code hook: {e}"),
    }
    Ok(())
}
