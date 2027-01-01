//! How agents learn about the to-do lists: our own auto-injection.
//!
//! Three pieces, all driven by `todo setup`:
//!   1. the binary installs itself to `~/.local/bin/todo`
//!   2. a rule block (between `<!-- todo:rule -->` markers) is written into
//!      each agent's instruction file that exists (Claude Code, Codex, Pi, Kimi)
//!   3. Claude Code gets a UserPromptSubmit hook running `todo hook`, which
//!      prints a one-line reminder on every message while logging is on.
//!
//! `todo setup --off` removes all three cleanly.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::store;
use crate::util;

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
work undone. Keep items short, one line each. Use display numbers (1, 1.2) in
todo commands: numbers shift after add/move, so run todo to see them again.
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

fn newline_of(src: &str) -> &'static str {
    if src.contains("\r\n") { "\r\n" } else { "\n" }
}

/// Remove our rule block(s) from text. Text is returned unchanged when a start
/// marker has no matching end marker (never truncates a malformed file).
fn strip_rule(src: &str) -> String {
    let nl = newline_of(src);
    let lines: Vec<&str> = src
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut out: Vec<&str> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == RULE_START {
            match lines[i + 1..].iter().position(|l| l.trim() == RULE_END) {
                Some(rel) => {
                    i += rel + 2;
                    continue;
                }
                None => {
                    out.extend_from_slice(&lines[i..]);
                    break;
                }
            }
        }
        out.push(lines[i]);
        i += 1;
    }
    let mut text = out.join(nl);
    let endings: &[char] = if nl == "\r\n" { &['\r', '\n'] } else { &['\n'] };
    while text.ends_with(endings) {
        let n = text.len() - if nl == "\r\n" { 2 } else { 1 };
        text.truncate(n);
    }
    text.to_string()
}

fn with_rule(existing: &str, on: bool) -> String {
    let nl = newline_of(existing);
    let base = strip_rule(existing);
    if !on {
        return if base.is_empty() {
            String::new()
        } else {
            format!("{base}{nl}")
        };
    }
    let rule = RULE.replace('\n', nl);
    if base.is_empty() {
        format!("{rule}{nl}")
    } else {
        format!("{base}{nl}{nl}{rule}{nl}")
    }
}

/// Write (or remove) the rule in every existing agent instruction file.
/// On `on`, a file in an existing agent directory is created when missing;
/// on `off`, missing files are never created.
pub fn write_rule(on: bool) -> Result<Vec<PathBuf>, String> {
    let mut touched = Vec::new();
    for f in agent_files() {
        let Some(dir) = f.parent() else { continue };
        if !dir.is_dir() {
            continue;
        }
        if !on && !f.is_file() {
            continue;
        }
        let existing = match fs::read_to_string(&f) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("{}: {e}", f.display())),
        };
        let next = with_rule(&existing, on);
        if next != existing {
            util::write_atomic(&f, next.as_bytes()).map_err(|e| format!("{}: {e}", f.display()))?;
        }
        touched.push(f);
    }
    Ok(touched)
}

// --- Claude Code hook (UserPromptSubmit) via jq ----------------------------

fn claude_settings() -> PathBuf {
    store::home().join(".claude/settings.json")
}

/// Quote a path for sh when it contains anything besides safe path characters.
pub fn shell_quote(s: &str) -> String {
    let safe = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._+-:@%,=".contains(c));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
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
    let src = match fs::read_to_string(&settings) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => "{}".to_string(),
        Err(e) => return Err(format!("{}: {e}", settings.display())),
    };
    // Only touches Coral's... our own hooks: commands whose basename is todo running "hook".
    let filter = r#"
        .hooks.UserPromptSubmit = (
          (.hooks.UserPromptSubmit // [])
          | map(.hooks |= map(select(((.command // "") | test("(^|/)todo['\"]? +hook$")) | not)))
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
    util::write_atomic(&settings, text.as_bytes())
        .map_err(|e| format!("{}: {e}", settings.display()))?;
    Ok(true)
}

// --- install / uninstall ---------------------------------------------------

pub fn installed_binary() -> PathBuf {
    store::home().join(".local/bin/todo")
}

/// Copy the running executable to ~/.local/bin/todo atomically (unless already there).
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
    let tmp = dest.with_file_name(format!(".todo.install.{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    fs::copy(&exe, &tmp).map_err(|e| format!("{}: {e}", dest.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
    }
    if let Err(e) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("{}: {e}", dest.display()));
    }
    Ok(dest)
}

// --- per-prompt reminder ---------------------------------------------------

/// The line `todo hook` prints (or nothing): only inside a git repo, only while
/// logging is on for this project.
pub fn hook_reminder() -> Option<&'static str> {
    let folder = store::git_project()?;
    let list = store::Store::new().load(&folder).ok()?;
    list.logging().then_some(HOOK_REMINDER)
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

    #[test]
    fn crlf_is_preserved() {
        let base = "# notes\r\n\r\nkeep\r\n";
        let with = with_rule(base, true);
        assert!(with.starts_with(base));
        assert!(with.contains("<!-- todo:rule -->\r\n"));
        assert_eq!(with_rule(&with, false), base);
    }

    #[test]
    fn unbalanced_marker_does_not_truncate() {
        let broken = "before\n<!-- todo:rule -->\nafter without end\n";
        assert_eq!(strip_rule(broken), broken.trim_end_matches('\n'));
        let end_only = "x\n<!-- /todo:rule -->\ny\n";
        assert_eq!(strip_rule(end_only), "x\n<!-- /todo:rule -->\ny");
    }

    #[test]
    fn multiple_blocks_are_all_removed() {
        let src = "a\n<!-- todo:rule -->\nb\n<!-- /todo:rule -->\nc\n<!-- todo:rule -->\nd\n<!-- /todo:rule -->\n";
        assert_eq!(strip_rule(src), "a\nc");
    }

    #[test]
    fn shell_quote_safe_and_unsafe_paths() {
        assert_eq!(
            shell_quote("/home/cata/.local/bin/todo"),
            "/home/cata/.local/bin/todo"
        );
        assert_eq!(shell_quote("/tmp/my home/todo"), "'/tmp/my home/todo'");
        assert_eq!(shell_quote("/tmp/it's/todo"), "'/tmp/it'\\''s/todo'");
    }
}
