//! End-to-end tests: run the real `todo` binary against throwaway HOME/XDG dirs.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_todo")
}

struct Sandbox {
    root: PathBuf,
    home: PathBuf,
    data: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let n = N.fetch_add(1, Ordering::SeqCst);
        let root = env::temp_dir().join(format!("todo-e2e-{}-{}-{}", std::process::id(), tag, n));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        let data = root.join("data");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&data).unwrap();
        for d in [".claude", ".codex", ".pi/agent", ".kimi-code"] {
            fs::create_dir_all(home.join(d)).unwrap();
        }
        Sandbox { root, home, data }
    }

    fn project(&self, name: &str) -> PathBuf {
        let dir = self.root.join(name);
        fs::create_dir_all(&dir).unwrap();
        run_git(&dir, &["init", "-q"]);
        fs::canonicalize(&dir).unwrap()
    }

    fn plain_dir(&self, name: &str) -> PathBuf {
        let dir = self.root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(&dir).unwrap()
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        run_in(&self.home, &self.data, cwd, args)
    }

    fn ok(&self, cwd: &Path, args: &[&str]) -> String {
        let out = self.run(cwd, args);
        assert!(
            out.status.success(),
            "todo {:?} failed ({:?})\nstdout: {}\nstderr: {}",
            args,
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn fail(&self, cwd: &Path, args: &[&str]) -> String {
        let out = self.run(cwd, args);
        assert!(!out.status.success(), "todo {:?} should have failed", args);
        String::from_utf8(out.stderr).unwrap()
    }

    fn list_file(&self, folder: &Path) -> PathBuf {
        self.data
            .join("todo/lists")
            .join(format!("{}.md", slug(&folder.to_string_lossy())))
    }

    fn list_text(&self, folder: &Path) -> String {
        fs::read_to_string(self.list_file(folder)).unwrap_or_default()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn run_in(home: &Path, data: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env("XDG_DATA_HOME", data)
        .env_remove("KIMI_CODE_HOME")
        .output()
        .expect("spawn todo")
}

fn run_git(cwd: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .expect("spawn git")
}

fn slug(folder: &str) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for c in folder.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    slug.trim_matches('-').to_string()
}

fn jq_available() -> bool {
    Command::new("jq")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn nested_add_list_and_file_format() {
    let sb = Sandbox::new("nested");
    let p = sb.project("app");
    assert!(sb.ok(&p, &[]).contains("No to-dos"));
    assert!(
        sb.ok(&p, &["add", "rework the todo app"])
            .contains("Added 1:")
    );
    assert!(
        sb.ok(&p, &["add", "nested sub-todos", "-u", "1"])
            .contains("Added under 1:")
    );
    assert!(
        sb.ok(&p, &["add", "done items keep their time", "-u", "1.1"])
            .contains("(1.1.1)")
    );
    sb.ok(&p, &["add", "agent auto-injection", "--under=1"]);
    sb.ok(&p, &["add", "ship it", "--due", "2026-01-10 15:00"]);

    let list = sb.ok(&p, &["list"]);
    let expected = "\
1. [ ] rework the todo app
  1.1 [ ] nested sub-todos
    1.1.1 [ ] done items keep their time
  1.2 [ ] agent auto-injection
2. [ ] ship it  (due 2026-01-10 15:00)
";
    assert_eq!(list, expected);

    let file = sb.list_text(&p);
    assert!(file.contains("<!-- folder: "));
    assert!(file.contains("  - [ ] nested sub-todos"));
    assert!(file.contains("    - [ ] done items keep their time"));
    assert!(file.contains("- [ ] ship it <!-- due: 2026-01-10 15:00 -->"));

    // bare `todo` is `todo list`
    assert_eq!(sb.ok(&p, &[]), list);

    // flags: --due=, text after --, unknown flag rejected
    sb.ok(
        &p,
        &["add", "--due=2026-03-04", "double", "--", "-dash", "text"],
    );
    assert!(
        sb.ok(&p, &["list"])
            .contains("3. [ ] double -dash text  (due 2026-03-04)")
    );
    assert!(sb.fail(&p, &["add", "-x", "nope"]).contains("unknown flag"));
}

#[test]
fn done_undo_edit_and_text_matching() {
    let sb = Sandbox::new("done");
    let p = sb.project("app");
    sb.ok(&p, &["add", "parent"]);
    sb.ok(&p, &["add", "child", "--due", "2026-02-01", "-u", "1"]);

    assert!(sb.ok(&p, &["done", "1.1"]).contains("Done 1.1: child"));
    let list = sb.ok(&p, &["list"]);
    assert!(list.contains("1.1 [x] child  (due 2026-02-01)  (done "));
    assert!(sb.list_text(&p).contains("<!-- done: "));

    // undo clears the done timestamp but keeps the due
    assert!(
        sb.ok(&p, &["undo", "child"])
            .contains("Reopened 1.1: child")
    );
    let list = sb.ok(&p, &["list"]);
    assert!(list.contains("1.1 [ ] child  (due 2026-02-01)"));
    assert!(!sb.list_text(&p).contains("<!-- done:"));

    // edit keeps children, due and done state
    sb.ok(&p, &["done", "1.1"]);
    assert!(
        sb.ok(&p, &["edit", "1.1", "child", "renamed"])
            .contains("Now 1.1: child renamed")
    );
    let list = sb.ok(&p, &["list"]);
    assert!(list.contains("1.1 [x] child renamed  (due 2026-02-01)  (done "));

    // done by exact text
    sb.ok(&p, &["done", "parent"]);
    assert!(sb.ok(&p, &["list"]).contains("1. [x] parent"));

    // duplicate texts are ambiguous, numbered selectors still work
    sb.ok(&p, &["add", "dup"]);
    sb.ok(&p, &["add", "dup"]);
    let err = sb.fail(&p, &["done", "dup"]);
    assert!(
        err.contains("Ambiguous") && err.contains("2") && err.contains("3"),
        "stderr: {err}"
    );
    sb.ok(&p, &["done", "2"]);
    assert_eq!(sb.ok(&p, &["list"]).matches("[ ] dup").count(), 1);

    // unknown items fail cleanly
    assert!(sb.fail(&p, &["done", "nope"]).contains("No item \"nope\""));
    assert!(sb.fail(&p, &["edit", "1"]).contains("usage:"));
    assert!(sb.fail(&p, &["add"]).contains("usage:"));
}

#[test]
fn move_reparent_rm_and_clear() {
    let sb = Sandbox::new("move");
    let p = sb.project("app");
    sb.ok(&p, &["add", "a"]);
    sb.ok(&p, &["add", "a1", "-u", "1"]);
    sb.ok(&p, &["add", "b"]);
    sb.ok(&p, &["add", "b1", "-u", "2"]);
    sb.ok(&p, &["add", "c"]);

    // move top-level item 2 under 1
    assert!(
        sb.ok(&p, &["move", "2", "-u", "1"])
            .contains("Moved under 1: b")
    );
    let list = sb.ok(&p, &["list"]);
    assert!(
        list.contains("  1.2 [ ] b\n    1.2.1 [ ] b1"),
        "list:\n{list}"
    );

    // move it back to the top
    assert!(
        sb.ok(&p, &["move", "1.2", "--root"])
            .contains("Moved to top level: b")
    );
    let list = sb.ok(&p, &["list"]);
    assert_eq!(
        list,
        "1. [ ] a\n  1.1 [ ] a1\n2. [ ] c\n3. [ ] b\n  3.1 [ ] b1\n"
    );

    // moving an item under itself (or a descendant) is rejected
    assert!(
        sb.fail(&p, &["move", "1", "-u", "1.1"])
            .contains("under itself")
    );
    assert!(
        sb.fail(&p, &["move", "1", "-u", "1"])
            .contains("under itself")
    );

    // moving 1.1 under a later root item rebases the target correctly
    assert!(
        sb.ok(&p, &["move", "1.1", "-u", "2"])
            .contains("Moved under 2: a1")
    );
    let list = sb.ok(&p, &["list"]);
    assert!(list.contains("2. [ ] c\n  2.1 [ ] a1"), "list:\n{list}");
    assert!(!list.contains("1.1 [ ] a1"));

    // rm removes the whole subtree
    assert!(sb.ok(&p, &["rm", "3"]).contains("Removed 3: b"));
    let list = sb.ok(&p, &["list"]);
    assert!(!list.contains("b1"));
    assert!(list.contains("2. [ ] c"));

    // clear keeps a done parent that still has open descendants
    sb.ok(&p, &["add", "p1", "-u", "2"]);
    sb.ok(&p, &["done", "2"]);
    assert_eq!(sb.ok(&p, &["clear"]), "Nothing finished\n");
    let list = sb.ok(&p, &["list"]);
    assert!(list.contains("2. [x] c"));
    assert!(list.contains("  2.1 [ ] a1"));
    assert!(list.contains("  2.2 [ ] p1"));

    // a finished leaf is removed
    sb.ok(&p, &["add", "leaf"]);
    sb.ok(&p, &["done", "leaf"]);
    assert!(sb.ok(&p, &["clear"]).contains("Cleared 1 finished item"));
    assert!(!sb.ok(&p, &["list"]).contains("leaf"));
}

#[test]
fn invalid_arguments_fail_without_touching_the_file() {
    let sb = Sandbox::new("strict");
    let p = sb.project("app");
    sb.ok(&p, &["add", "one"]);
    sb.ok(&p, &["add", "two", "-u", "1"]);
    let before = sb.list_text(&p);

    let bad: &[&[&str]] = &[
        &["rm", "1", "extra"],
        &["rm", "1", "-p", "/elsewhere"],
        &["done", "1", "extra"],
        &["clear", "extra"],
        &["move", "1", "--root", "-u", "2"],
        &["move", "1"],
        &["add", "--due"],
        &["add", "--due", "x", "--due", "y", "text"],
        &["add", "-u", "1", "-u", "2", "text"],
        &["log", "maybe"],
        &["setup", "--of"],
        &["list", "extra"],
        &["path", "extra"],
        &["rule", "extra"],
        &["hook", "extra"],
        &["all", "extra"],
    ];
    for args in bad {
        let err = sb.fail(&p, args);
        assert!(
            err.contains("usage:")
                || err.contains("unknown flag")
                || err.contains("given twice")
                || err.contains("needs a value"),
            "todo {:?} stderr: {err}",
            args
        );
        assert_eq!(
            sb.list_text(&p),
            before,
            "todo {:?} modified the list file",
            args
        );
    }

    // --help anywhere prints help instead of mutating
    let out = sb.ok(&p, &["clear", "--help"]);
    assert!(out.contains("usage: todo [-p <folder>] [command]"));
    assert_eq!(sb.list_text(&p), before);
}

#[test]
fn git_resolution_subdirs_worktrees_and_p_flag() {
    let sb = Sandbox::new("git");
    let p = sb.project("repo");
    let sub = p.join("src/deep");
    fs::create_dir_all(&sub).unwrap();
    sb.ok(&p, &["add", "from root"]);
    // same list from a subdirectory
    let list = sb.ok(&sub, &["list"]);
    assert!(
        list.contains("1. [ ] from root"),
        "list from subdir: {list}"
    );

    // -p picks another project
    let other = sb.plain_dir("other");
    sb.ok(&p, &["-p", &other.to_string_lossy(), "add", "elsewhere"]);
    assert!(sb.ok(&other, &["list"]).contains("elsewhere"));
    assert!(!sb.ok(&p, &["list"]).contains("elsewhere"));

    // outside a git repo the cwd itself is the project
    sb.ok(&other, &["add", "cwd item"]);
    assert!(sb.ok(&other, &["list"]).contains("cwd item"));

    // -p with a nonexistent folder fails
    assert!(
        sb.fail(&p, &["-p", "/no/such/folder", "list"])
            .contains("project folder")
    );

    // all shows every non-empty project
    let all = sb.ok(&p, &["all"]);
    assert!(all.contains("from root"));
    assert!(all.contains("elsewhere"));

    let out = sb.ok(&p, &["path"]);
    assert!(
        out.contains(&format!("file:   {}", sb.list_file(&p).display())),
        "path: {out}"
    );

    // a linked worktree shares the main checkout's list
    fs::write(p.join("README"), "x\n").unwrap();
    let add = run_git(&p, &["add", "."]);
    assert!(
        add.status.success(),
        "git add: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    assert!(
        run_git(&p, &["commit", "-q", "-m", "init"])
            .status
            .success()
    );
    let wt = sb.root.join("wt");
    let out = run_git(&p, &["worktree", "add", "-q", &wt.to_string_lossy()]);
    assert!(
        out.status.success(),
        "worktree add: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    sb.ok(&p, &["add", "more work"]);
    let wt_list = sb.ok(&wt, &["list"]);
    assert!(wt_list.contains("more work"), "worktree list: {wt_list}");
}

#[test]
fn log_flag_gates_hook_inside_git_repos() {
    let sb = Sandbox::new("hook");
    let p = sb.project("repo");
    // default: logging on -> hook prints a reminder
    assert!(sb.ok(&p, &["log"]).contains("Request logging: on"));
    assert!(sb.ok(&p, &["hook"]).starts_with("Request logging is on"));
    // log off -> silent
    assert!(sb.ok(&p, &["log", "off"]).contains("Request logging: off"));
    assert_eq!(sb.ok(&p, &["hook"]), "");
    // flag persists in the list file
    assert!(sb.list_text(&p).contains("<!-- log: off -->"));
    // log on again -> reminder back
    sb.ok(&p, &["log", "on"]);
    assert!(sb.ok(&p, &["hook"]).starts_with("Request logging is on"));
    // outside a git repo: hook is always silent
    let plain = sb.plain_dir("plain");
    assert_eq!(sb.ok(&plain, &["hook"]), "");
}

#[test]
fn setup_writes_rules_hook_and_binary_then_off_removes_them() {
    let sb = Sandbox::new("setup");
    let p = sb.project("repo");
    let claude = sb.home.join(".claude/CLAUDE.md");
    fs::write(&claude, "# my notes\n\nkeep me\n").unwrap();
    let files = [
        claude.clone(),
        sb.home.join(".codex/AGENTS.md"),
        sb.home.join(".pi/agent/AGENTS.md"),
        sb.home.join(".kimi-code/AGENTS.md"),
    ];

    let out = sb.ok(&p, &["setup"]);
    assert!(out.contains("binary:"), "setup out: {out}");
    let installed = sb.home.join(".local/bin/todo");
    assert!(
        installed.is_file(),
        "binary copied to {}",
        installed.display()
    );

    for f in &files {
        let text = fs::read_to_string(f).unwrap();
        assert_eq!(
            text.matches("<!-- todo:rule -->").count(),
            1,
            "{}",
            f.display()
        );
        assert_eq!(
            text.matches("<!-- /todo:rule -->").count(),
            1,
            "{}",
            f.display()
        );
        assert!(text.contains("todo add <text> -u <n>"), "{}", f.display());
    }
    // existing content preserved, rule appended after it
    let text = fs::read_to_string(&claude).unwrap();
    assert!(text.starts_with("# my notes\n\nkeep me\n\n<!-- todo:rule -->"));

    // setup is idempotent
    sb.ok(&p, &["setup"]);
    assert_eq!(fs::read_to_string(&claude).unwrap(), text);

    // Claude hook registered
    let settings = sb.home.join(".claude/settings.json");
    if jq_available() {
        let json = fs::read_to_string(&settings).unwrap();
        assert!(json.contains("todo hook"), "settings: {json}");
        assert!(json.contains("UserPromptSubmit"));
        assert!(
            Command::new("jq")
                .arg(".")
                .arg(&settings)
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    // the installed copy runs and sees the same data
    let installed_list = Command::new(&installed)
        .args(["list"])
        .current_dir(&p)
        .env("HOME", &sb.home)
        .env("XDG_DATA_HOME", &sb.data)
        .output()
        .unwrap();
    assert!(installed_list.status.success());

    // todo rule prints the rule; hook works in the repo
    assert!(sb.ok(&p, &["rule"]).contains("<!-- todo:rule -->"));
    assert!(sb.ok(&p, &["hook"]).starts_with("Request logging is on"));

    // setup --off removes rules, restores file content, removes binary + hook
    let out = sb.ok(&p, &["setup", "--off"]);
    assert!(out.contains("rule: removed"), "off out: {out}");
    assert_eq!(
        fs::read_to_string(&claude).unwrap(),
        "# my notes\n\nkeep me\n"
    );
    for f in &files[1..] {
        assert_eq!(fs::read_to_string(f).unwrap(), "", "{}", f.display());
    }
    assert!(!installed.exists());
    if jq_available() {
        let json = fs::read_to_string(&settings).unwrap();
        assert!(!json.contains("todo hook"), "settings after off: {json}");
        assert!(
            Command::new("jq")
                .arg(".")
                .arg(&settings)
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    // setup --off twice is harmless, and setup works again
    sb.ok(&p, &["setup", "--off"]);
    sb.ok(&p, &["setup"]);
    assert!(installed.is_file());
    assert!(
        fs::read_to_string(&claude)
            .unwrap()
            .contains("<!-- todo:rule -->")
    );
}

#[test]
fn corrupt_file_fails_without_being_overwritten() {
    let sb = Sandbox::new("corrupt");
    let p = sb.project("app");
    sb.ok(&p, &["add", "one"]);
    let file = sb.list_file(&p);
    let corrupt = "<!-- folder: <p> -->\n- [ ] one\nthis line is garbage\n- [ ] two\n"
        .replace("<p>", &p.to_string_lossy());
    fs::write(&file, &corrupt).unwrap();

    let err = sb.fail(&p, &["add", "three"]);
    assert!(err.contains("line 3"), "stderr: {err}");
    assert_eq!(fs::read_to_string(&file).unwrap(), corrupt);
    assert!(sb.fail(&p, &["list"]).contains("line 3"));
    assert!(sb.fail(&p, &["all"]).contains("line 3"));
    // the file can still be fixed by hand and used again
    fs::write(&file, corrupt.replace("this line is garbage\n", "")).unwrap();
    sb.ok(&p, &["add", "three"]);
    assert!(sb.ok(&p, &["list"]).contains("three"));
}

#[test]
fn concurrent_adds_keep_every_item() {
    let sb = Sandbox::new("concurrent");
    let p = sb.project("app");
    let mut children = Vec::new();
    for i in 0..12 {
        let (home, data, cwd) = (sb.home.clone(), sb.data.clone(), p.clone());
        children.push(std::thread::spawn(move || {
            let out = run_in(&home, &data, &cwd, &["add", &format!("item-{i}")]);
            assert!(
                out.status.success(),
                "add {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }));
    }
    for c in children {
        c.join().unwrap();
    }
    let list = sb.ok(&p, &["list"]);
    for i in 0..12 {
        assert!(
            list.contains(&format!("item-{i}")),
            "missing item-{i} in:\n{list}"
        );
    }
    assert_eq!(list.lines().count(), 12);
}

#[test]
fn closed_pipe_is_not_an_error() {
    let sb = Sandbox::new("pipe");
    let p = sb.project("app");
    // Big enough output to overflow the pipe buffer.
    let mut body = format!("<!-- folder: {} -->\n", p.display());
    for i in 0..5000 {
        body.push_str(&format!("- [ ] item number {i} with some padding text\n"));
    }
    let file = sb.list_file(&p);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, body).unwrap();

    let mut child = Command::new(bin())
        .args(["list"])
        .current_dir(&p)
        .env("HOME", &sb.home)
        .env("XDG_DATA_HOME", &sb.data)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take()); // close the read end: the child gets EPIPE
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "status: {:?}", out.status);
    assert!(
        out.stderr.is_empty(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn help_version_and_bad_commands() {
    let sb = Sandbox::new("cli");
    let p = sb.plain_dir("plain");
    let help = sb.ok(&p, &["--help"]);
    assert!(help.contains("usage: todo [-p <folder>] [command]"));
    assert!(help.contains("todo add <text> [-u <n>]"));
    assert!(sb.ok(&p, &["--version"]).starts_with("todo "));
    assert!(sb.ok(&p, &["-h"]).contains("usage:"));
    let err = sb.fail(&p, &["bogus"]);
    assert!(err.contains("unknown command"), "stderr: {err}");
    // -p without a value fails cleanly
    let err = sb.fail(&p, &["-p"]);
    assert!(err.contains("usage:"), "stderr: {err}");
}
