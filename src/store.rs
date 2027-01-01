//! Plain-text storage for nested to-do lists (one file per project).
//!
//! Lists live at `~/.local/share/todo/lists/<slug>.md` (`$XDG_DATA_HOME/todo/lists`).
//!
//! ```text
//! <!-- folder: /home/me/src/app -->
//! <!-- log: on -->
//! - [ ] fix the parser <!-- due: 2026-01-02 15:00 -->
//!   - [ ] handle nested items
//!     - [x] write tests <!-- done: 2026-01-01 10:00 -->
//! - [x] ship it <!-- done: 2026-01-01 10:00 -->
//! ```
//!
//! Two spaces per nesting level. Metadata comments are optional and are stripped
//! from the item text when reading.

use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;

pub const INDENT: &str = "  ";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub text: String,
    pub done: bool,
    pub due: Option<String>,
    pub done_at: Option<String>,
    pub children: Vec<Item>,
}

#[derive(Clone, Debug, Default)]
pub struct List {
    pub folder: String,
    pub log: Option<bool>,
    pub sync: Option<bool>,
    pub items: Vec<Item>,
}

impl List {
    pub fn new(folder: &str) -> Self {
        List {
            folder: folder.to_string(),
            ..Default::default()
        }
    }

    /// Whether agents log requests for this project (per-project flag, else config, else on).
    pub fn logging(&self) -> bool {
        self.log.unwrap_or_else(default_log)
    }
}

pub fn home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn data_root() -> PathBuf {
    match env::var_os("XDG_DATA_HOME") {
        Some(x) if !x.is_empty() => PathBuf::from(x).join("todo"),
        _ => home().join(".local/share/todo"),
    }
}

pub fn lists_dir() -> PathBuf {
    data_root().join("lists")
}

fn config_file() -> PathBuf {
    data_root().join("config")
}

fn default_log() -> bool {
    if let Ok(src) = fs::read_to_string(config_file()) {
        for line in src.lines() {
            if let Some(v) = line.trim().strip_prefix("log ") {
                return v.trim() != "off";
            }
        }
    }
    true
}

/// Folder path -> file name, same encoding the old coral lists used.
pub fn slug(folder: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in folder.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Replace the home prefix with ~ for display.
pub fn tilde(folder: &str) -> String {
    let h = home();
    let hs = h.to_string_lossy();
    match folder.strip_prefix(hs.as_ref()) {
        Some(rest) => format!("~{rest}"),
        None => folder.to_string(),
    }
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

/// The project folder: explicit -p, else the git repo's main checkout, else the cwd.
pub fn resolve_folder(arg: Option<&str>) -> String {
    if let Some(p) = arg {
        let path = fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
        let s = path.to_string_lossy().trim_end_matches('/').to_string();
        return if s.is_empty() { "/".into() } else { s };
    }
    if let Some(common) = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]) {
        if let Some(repo) = common.strip_suffix("/.git") {
            return repo.to_string();
        }
    }
    if let Some(top) = git(&["rev-parse", "--show-toplevel"]) {
        return top.trim_end_matches('/').to_string();
    }
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let s = fs::canonicalize(&cwd)
        .unwrap_or(cwd)
        .to_string_lossy()
        .trim_end_matches('/')
        .to_string();
    if s.is_empty() { "/".into() } else { s }
}

pub fn in_git_repo() -> bool {
    git(&["rev-parse", "--is-inside-work-tree"]).as_deref() == Some("true")
}

// --- parsing / rendering ---------------------------------------------------

fn meta_line(line: &str, key: &str) -> Option<String> {
    let inner = line.strip_prefix("<!--")?.strip_suffix("-->")?.trim();
    let v = inner
        .strip_prefix(key)?
        .trim_start()
        .strip_prefix(':')?
        .trim();
    Some(v.to_string())
}

fn parse_on_off(v: &str) -> Option<bool> {
    match v.trim() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// Split trailing/inline `<!-- key: value -->` metadata off an item's text.
fn split_meta(s: &str) -> (String, Option<String>, Option<String>) {
    let mut text = String::new();
    let mut due = None;
    let mut done_at = None;
    let mut rest = s;
    while let Some(start) = rest.find("<!--") {
        text.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        match after.find("-->") {
            Some(end) => {
                let inner = after[..end].trim();
                if let Some(v) = inner.strip_prefix("due:") {
                    due = Some(v.trim().to_string());
                } else if let Some(v) = inner.strip_prefix("done:") {
                    done_at = Some(v.trim().to_string());
                }
                rest = &after[end + 3..];
            }
            None => {
                text.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
    }
    text.push_str(rest);
    (text.trim().to_string(), due, done_at)
}

/// Build a tree from flat (depth, item) pairs using an ancestor stack.
fn build_tree(flat: &[(usize, Item)]) -> Vec<Item> {
    let mut roots: Vec<Item> = Vec::new();
    let mut stack: Vec<(usize, Item)> = Vec::new();
    for (depth, item) in flat {
        while stack.last().is_some_and(|(d, _)| d >= depth) {
            let (_, done) = stack.pop().unwrap();
            match stack.last_mut() {
                Some((_, parent)) => parent.children.push(done),
                None => roots.push(done),
            }
        }
        stack.push((*depth, item.clone()));
    }
    while let Some((_, done)) = stack.pop() {
        match stack.last_mut() {
            Some((_, parent)) => parent.children.push(done),
            None => roots.push(done),
        }
    }
    roots
}

pub fn parse_list(src: &str) -> List {
    let mut list = List::default();
    let mut flat: Vec<(usize, Item)> = Vec::new();
    for line in src.lines() {
        let t = line.trim_start();
        if let Some(v) = meta_line(t, "folder") {
            list.folder = v;
            continue;
        }
        if let Some(v) = meta_line(t, "log") {
            list.log = parse_on_off(&v);
            continue;
        }
        if let Some(v) = meta_line(t, "sync") {
            list.sync = parse_on_off(&v);
            continue;
        }
        let spaces = line.len() - t.len();
        let depth = spaces / 2;
        let (done, rest) = if let Some(r) = t.strip_prefix("- [ ] ") {
            (false, r)
        } else if let Some(r) = t
            .strip_prefix("- [x] ")
            .or_else(|| t.strip_prefix("- [X] "))
        {
            (true, r)
        } else {
            continue;
        };
        let (text, due, done_at) = split_meta(rest);
        flat.push((
            depth,
            Item {
                text,
                done,
                due,
                done_at,
                children: Vec::new(),
            },
        ));
    }
    list.items = build_tree(&flat);
    list
}

pub fn render_list(list: &List) -> String {
    let mut out = String::new();
    out.push_str(&format!("<!-- folder: {} -->\n", list.folder));
    if let Some(b) = list.log {
        out.push_str(&format!("<!-- log: {} -->\n", if b { "on" } else { "off" }));
    }
    if let Some(b) = list.sync {
        out.push_str(&format!(
            "<!-- sync: {} -->\n",
            if b { "on" } else { "off" }
        ));
    }
    write_items(&mut out, &list.items, 0);
    out
}

fn write_items(out: &mut String, items: &[Item], depth: usize) {
    for it in items {
        for _ in 0..depth {
            out.push_str(INDENT);
        }
        out.push_str(if it.done { "- [x] " } else { "- [ ] " });
        out.push_str(&it.text);
        if let Some(d) = &it.due {
            out.push_str(&format!(" <!-- due: {d} -->"));
        }
        if let Some(d) = &it.done_at {
            out.push_str(&format!(" <!-- done: {d} -->"));
        }
        out.push('\n');
        write_items(out, &it.children, depth + 1);
    }
}

// --- tree helpers ----------------------------------------------------------

pub fn number(path: &[usize]) -> String {
    path.iter()
        .map(|i| (i + 1).to_string())
        .collect::<Vec<_>>()
        .join(".")
}

/// Find an item by display number ("1", "1.2") or by exact text (depth-first).
pub fn resolve(items: &[Item], key: &str) -> Option<Vec<usize>> {
    let key = key.trim();
    if !key.is_empty() && key.chars().all(|c| c.is_ascii_digit() || c == '.') {
        let mut path = Vec::new();
        let mut level = items;
        for part in key.split('.') {
            let n: usize = part.parse().ok()?;
            if n == 0 || n > level.len() {
                return None;
            }
            path.push(n - 1);
            level = &level[n - 1].children;
        }
        return Some(path);
    }
    fn dfs(items: &[Item], key: &str, path: &mut Vec<usize>) -> Option<Vec<usize>> {
        for (i, it) in items.iter().enumerate() {
            path.push(i);
            if it.text == key {
                return Some(path.clone());
            }
            if let Some(found) = dfs(&it.children, key, path) {
                return Some(found);
            }
            path.pop();
        }
        None
    }
    dfs(items, key, &mut Vec::new())
}

pub fn get_mut<'a>(items: &'a mut Vec<Item>, path: &[usize]) -> Option<&'a mut Item> {
    let (first, rest) = path.split_first()?;
    let it = items.get_mut(*first)?;
    if rest.is_empty() {
        Some(it)
    } else {
        get_mut(&mut it.children, rest)
    }
}

pub fn remove(items: &mut Vec<Item>, path: &[usize]) -> Option<Item> {
    let (first, rest) = path.split_first()?;
    if rest.is_empty() {
        if *first < items.len() {
            Some(items.remove(*first))
        } else {
            None
        }
    } else {
        remove(&mut items.get_mut(*first)?.children, rest)
    }
}

fn has_open(it: &Item) -> bool {
    it.children.iter().any(|c| !c.done || has_open(c))
}

/// Remove finished items bottom-up; an item that still has open descendants stays.
pub fn clear_done(items: &mut Vec<Item>) -> usize {
    let mut removed = 0;
    for it in items.iter_mut() {
        removed += clear_done(&mut it.children);
    }
    let before = items.len();
    items.retain(|it| !(it.done && !has_open(it)));
    removed += before - items.len();
    removed
}

// --- store -----------------------------------------------------------------

pub struct Store {
    pub dir: PathBuf,
}

impl Store {
    pub fn new() -> Self {
        Store { dir: lists_dir() }
    }

    pub fn file_for(&self, folder: &str) -> PathBuf {
        self.dir.join(format!("{}.md", slug(folder)))
    }

    pub fn load(&self, folder: &str) -> List {
        match fs::read_to_string(self.file_for(folder)) {
            Ok(src) => {
                let mut l = parse_list(&src);
                if l.folder.is_empty() {
                    l.folder = folder.to_string();
                }
                l
            }
            Err(_) => List::new(folder),
        }
    }

    pub fn save(&self, list: &List) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let path = self.file_for(&list.folder);
        let tmp = path.with_extension("md.tmp");
        fs::write(&tmp, render_list(list))?;
        fs::rename(&tmp, &path)
    }

    /// Every non-empty list, sorted by folder.
    pub fn all(&self) -> Vec<List> {
        let mut out = Vec::new();
        let Ok(rd) = fs::read_dir(&self.dir) else {
            return out;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let Ok(src) = fs::read_to_string(&p) else {
                continue;
            };
            let l = parse_list(&src);
            if l.folder.is_empty() || l.items.is_empty() {
                continue;
            }
            out.push(l);
        }
        out.sort_by(|a, b| a.folder.cmp(&b.folder));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_matches_old_encoding() {
        assert_eq!(
            slug("/home/cata/workspace/coral"),
            "home-cata-workspace-coral"
        );
        assert_eq!(
            slug("/home/cata/Documents/facultate/SM-EP-labs"),
            "home-cata-Documents-facultate-SM-EP-labs"
        );
        assert_eq!(slug("/"), "");
    }

    #[test]
    fn parses_and_roundtrips_nested() {
        let src = "<!-- folder: /tmp/p -->\n<!-- log: off -->\n- [ ] a <!-- due: 2026-01-02 -->\n  - [ ] b\n    - [x] c <!-- done: 2026-01-01 10:00 -->\n- [x] d\n";
        let l = parse_list(src);
        assert_eq!(l.folder, "/tmp/p");
        assert_eq!(l.log, Some(false));
        assert_eq!(l.items.len(), 2);
        assert_eq!(l.items[0].children.len(), 1);
        assert_eq!(l.items[0].children[0].children[0].text, "c");
        assert_eq!(l.items[0].due.as_deref(), Some("2026-01-02"));
        assert_eq!(render_list(&l), src);
    }

    #[test]
    fn resolves_numbers_and_text() {
        let mut items = vec![
            Item {
                text: "a".into(),
                ..Default::default()
            },
            Item {
                text: "b".into(),
                children: vec![
                    Item {
                        text: "c".into(),
                        ..Default::default()
                    },
                    Item {
                        text: "d".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        ];
        assert_eq!(resolve(&items, "1"), Some(vec![0]));
        assert_eq!(resolve(&items, "2.2"), Some(vec![1, 1]));
        assert_eq!(resolve(&items, "d"), Some(vec![1, 1]));
        assert_eq!(resolve(&items, "2.3"), None);
        assert_eq!(number(&[1, 0]), "2.1");
        let removed = remove(&mut items, &[1, 0]).unwrap();
        assert_eq!(removed.text, "c");
        assert_eq!(get_mut(&mut items, &[1]).unwrap().children.len(), 1);
    }

    #[test]
    fn clear_keeps_open_descendants() {
        let mut items = vec![Item {
            text: "parent".into(),
            done: true,
            ..Default::default()
        }];
        items[0].children.push(Item {
            text: "open".into(),
            ..Default::default()
        });
        items.push(Item {
            text: "done".into(),
            done: true,
            ..Default::default()
        });
        let n = clear_done(&mut items);
        assert_eq!(n, 1);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "parent");
        assert_eq!(items[0].children.len(), 1);
    }
}
