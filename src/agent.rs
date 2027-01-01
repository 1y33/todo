//! How agents learn about the to-do lists: our own auto-injection.
//!
//! Three pieces, all driven by `todo setup`:
//!   1. the binary installs itself to `~/.local/bin/todo`
//!   2. a rule block (between `<!-- todo:rule -->` markers) is written into
//!      each agent's instruction file that exists (Claude Code, Codex, Pi, Kimi)
//!   3. Claude Code gets a UserPromptSubmit hook running `todo hook`, which
//!      prints a one-line reminder on every message while logging is on.
//! `todo setup --off` removes all three cleanly.

use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::store;

pub const RULE_START: &str = "<!-- todo:rule -->";
pub const RULE_END: &str = "<!-- /todo:rule -->";

pub const RULE: &str = r#"<!-- todo:rule -->
## Project to-do lists (todo)

Each project has a to-do list in plain text, shared with the user. Use the
todo command (it picks the project from the git repo you run it in; -p <folder>
picks another):

    todo                                  list this project's to-dos (numbered, nested)
    todo add <text>                       add an item
    todo add <text> -u <n>                add it as a sub-item of item n
    todo add <text> --due "WHEN"          add it with a due time
    todo done <n|text>                    tick it off
    todo undo <n|text>                    untick it
    todo edit <n|text> <new text>         reword it
    todo move <n> -u <m> | --root         re-parent it (or move it to the top)
    todo rm <n|text>                      delete it (and its sub-items)
    todo clear                            delete finished items
    todo all                              every project's list

While request logging is on for this project (todo log says; on by default),
add each thing the user asks for in a project (a change, a fix, a feature), even
mid-task, as soon as you read it, and tick it once it's done and checked. Leave
it open if it's only partly done, and say so. When the user changes, narrows or
drops a request, correct its item instead of adding another: todo edit rewords
it, todo rm removes it. Break a big item into sub-items with todo add <child>
-u <n> when it has clear parts, and tick each part as it lands. When the user
says to stop or start logging, run todo log off / todo log on. Also add an item
when the user asks you to note something for later, or when you leave follow-up
work undone. Keep items short, one line each.
<!-- /todo:rule -->"#;

pub const HOOK_REMINDER: &str = "Request logging is on for this project: if this message asks for something here (or changes or drops an earlier request), update the to-do list now (todo add / todo edit / todo rm / todo done), as the project to-do rule says.";

fn agent_files() -> Vec<PathBuf> {
    let home = store::home();
    let kimi = env::var_os("KIMI_CODE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".kimi-code"));
    vec![
        home.join(".claude/CLAUDE.md"),
        home.join(".codex/AGENTS.md"),
        home.join(".pi/agent/AGENTS.md"),
        kimi.join("AGENTS.md"),
    ]
}

/// Remove our rule block (from start marker through end marker) from a file's text.
fn strip_rule(src: &str) -> String {
    let mut out = String::new();
    let mut in_block = false;
    for line in src.lines() {
        if line.trim() == RULE_START {
            in_block = true;
            continue;
        }
        if in_block {
            if line.trim() == RULE_END {
                in_block = false;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().to_string()
}

fn with_rule(existing: &str, on: bool) -> String {
    let base = strip_rule(existing);
    if !on {
        return if base.is_empty() {
            String::new()
        } else {
            format!("{base}\n")
        };
    }
    if base.is_empty() {
        format!("{RULE}\n")
    } else {
        format!("{base}\n\n{RULE}\n")
    }
}

/// Write (or remove) the rule in every existing agent instruction file.
pub fn write_rule(on: bool) -> Result<Vec<PathBuf>, String> {
    let mut touched = Vec::new();
    for f in agent_files() {
        let Some(dir) = f.parent() else { continue };
        if !dir.is_dir() {
            continue;
        }
        let existing = fs::read_to_string(&f).unwrap_or_default();
        let next = with_rule(&existing, on);
        fs::write(&f, next).map_err(|e| format!("{}: {e}", f.display()))?;
        touched.push(f);
    }
    Ok(touched)
}

// --- Claude Code hook (UserPromptSubmit) via jq ----------------------------

fn claude_settings() -> PathBuf {
    store::home().join(".claude/settings.json")
}

/// Add or remove our UserPromptSubmit hook. Ok(false) = no ~/.claude, skipped.
pub fn claude_hook(on: bool, command: &str) -> Result<bool, String> {
    if !store::home().join(".claude").is_dir() {
        return Ok(false);
    }
    if Command::new("jq")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_err()
    {
        return Err(format!(
            "jq not found; add this hook to ~/.claude/settings.json yourself: {command}"
        ));
    }
    let settings = claude_settings();
    let src = fs::read_to_string(&settings).unwrap_or_else(|_| "{}".to_string());
    let filter = r#"
        .hooks.UserPromptSubmit = (
          (.hooks.UserPromptSubmit // [])
          | map(.hooks |= map(select(((.command // "") | test("todo\"? +hook")) | not)))
          | map(select((.hooks | length) > 0))
        )
        | if $on == "on" and $c != "" then
            .hooks.UserPromptSubmit += [{hooks: [{type: "command", command: $c}]}]
          else . end
        | if ((.hooks.UserPromptSubmit // []) | length) == 0 then del(.hooks.UserPromptSubmit) else . end
        | if ((.hooks // {}) | length) == 0 then del(.hooks) else . end
    "#;
    let mut child = Command::new("jq")
        .args([
            "--arg",
            "on",
            if on { "on" } else { "off" },
            "--arg",
            "c",
            command,
            filter,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("jq: {e}"))?;
    child
        .stdin
        .as_mut()
        .ok_or("jq stdin")?
        .write_all(src.as_bytes())
        .map_err(|e| format!("jq: {e}"))?;
    let out = child.wait_with_output().map_err(|e| format!("jq: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "jq failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    if text.trim().is_empty() {
        return Err("jq produced no output".into());
    }
    fs::write(&settings, text.as_bytes()).map_err(|e| format!("{}: {e}", settings.display()))?;
    Ok(true)
}

// --- install / uninstall ---------------------------------------------------

pub fn installed_binary() -> PathBuf {
    store::home().join(".local/bin/todo")
}

/// Copy the running executable to ~/.local/bin/todo (unless it's already there).
pub fn install_self() -> Result<PathBuf, String> {
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    let dest = installed_binary();
    if fs::canonicalize(&dest).ok().is_some_and(|d| d == exe) {
        return Ok(dest);
    }
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    if dest.exists() || dest.symlink_metadata().is_ok() {
        fs::remove_file(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    fs::copy(&exe, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o755));
    }
    Ok(dest)
}

// --- per-prompt reminder ---------------------------------------------------

/// The line `todo hook` prints (or nothing): only inside a git repo, only while
/// logging is on for this project.
pub fn hook_reminder() -> Option<String> {
    if !store::in_git_repo() {
        return None;
    }
    let folder = store::resolve_folder(None);
    let list = store::Store::new().load(&folder);
    if !list.logging() {
        return None;
    }
    Some(HOOK_REMINDER.to_string())
}

/// Current local time as "YYYY-MM-DD HH:MM" (via `date`, no deps).
pub fn now() -> String {
    Command::new("date")
        .arg("+%Y-%m-%d %H:%M")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_roundtrip_keeps_other_content() {
        let base = "# My notes\n\nsome text\n";
        let with = with_rule(base, true);
        assert!(with.starts_with(base));
        assert!(with.contains(RULE_START));
        // idempotent
        assert_eq!(with_rule(&with, true), with);
        // removal gives back the original content
        assert_eq!(with_rule(&with, false), base);
    }

    #[test]
    fn rule_removal_on_only_rule_leaves_empty() {
        let only = with_rule("", true);
        assert_eq!(with_rule(&only, false), "");
    }
}
