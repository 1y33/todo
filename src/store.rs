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
//! Two spaces per nesting level. Trailing `<!-- key: value -->` metadata comments
//! are optional and stripped from the item text; anything else stays in the text.

use std::env;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::util;

pub const INDENT: &str = "  ";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Item {
    pub text: String,
    pub done: bool,
    pub due: Option<String>,
    pub done_at: Option<String>,
    pub children: Vec<Item>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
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

// --- paths -----------------------------------------------------------------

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

/// Stable 64-bit FNV-1a hash, for slug-collision file names.
pub fn hash_folder(folder: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in folder.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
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

/// Replace the home prefix with ~ for display (path-aware: /home/cata2 is not /home/cata).
pub fn tilde(folder: &str) -> String {
    let h = home();
    match Path::new(folder).strip_prefix(&h) {
        Ok(rest) => {
            let r = rest.to_string_lossy();
            if r.is_empty() {
                "~".to_string()
            } else {
                format!("~/{r}")
            }
        }
        Err(_) => folder.to_string(),
    }
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

/// The git repo's main checkout (worktrees share it), or None outside a repo.
/// One subprocess in the common case.
pub fn git_project() -> Option<String> {
    if let Some(out) = git(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-common-dir",
        "--show-toplevel",
    ]) {
        let mut lines = out.lines();
        let common = lines.next().unwrap_or("").trim();
        let top = lines.next().unwrap_or("").trim();
        if let Some(repo) = common.strip_suffix("/.git")
            && !repo.is_empty()
        {
            return Some(repo.to_string());
        }
        if !top.is_empty() {
            return Some(top.trim_end_matches('/').to_string());
        }
    }
    // Older git without --path-format: resolve the common dir from the top level.
    let top = git(&["rev-parse", "--show-toplevel"])?;
    if let Some(common) = git(&["rev-parse", "--git-common-dir"]) {
        let p = Path::new(&common);
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            Path::new(&top).join(p)
        };
        if let Some(repo) = abs
            .to_string_lossy()
            .trim_end_matches('/')
            .strip_suffix("/.git")
            && !repo.is_empty()
        {
            return Some(repo.to_string());
        }
    }
    Some(top.trim_end_matches('/').to_string())
}

/// The project folder: explicit -p (must exist), else the git repo's main checkout,
/// else the cwd.
pub fn resolve_folder(arg: Option<&str>) -> Result<String, String> {
    if let Some(p) = arg {
        let path = fs::canonicalize(p).map_err(|e| format!("project folder {p}: {e}"))?;
        let s = path.to_string_lossy().trim_end_matches('/').to_string();
        return Ok(if s.is_empty() { "/".into() } else { s });
    }
    if let Some(repo) = git_project() {
        return Ok(repo);
    }
    let cwd = env::current_dir().map_err(|e| format!("cwd: {e}"))?;
    let s = fs::canonicalize(&cwd)
        .unwrap_or(cwd)
        .to_string_lossy()
        .trim_end_matches('/')
        .to_string();
    Ok(if s.is_empty() { "/".into() } else { s })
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

/// The folder header keeps trailing spaces in the path: `<!-- folder: /x  -->`
/// is the folder `/x ` (one space is the separator before `-->`).
fn folder_meta(line: &str) -> Option<String> {
    let inner = line.strip_prefix("<!--")?.strip_suffix("-->")?;
    let inner = inner.strip_prefix(' ').unwrap_or(inner);
    let rest = inner.strip_prefix("folder:")?;
    let rest = rest.strip_prefix(' ').unwrap_or(rest);
    let rest = rest.strip_suffix(' ').unwrap_or(rest);
    Some(rest.to_string())
}

/// Reject item text or due values that could not survive a save/load round-trip.
pub fn validate_text(s: &str, what: &str) -> Result<(), String> {
    if s.contains('\n') || s.contains('\r') {
        return Err(format!("{what} must be a single line"));
    }
    if s.contains("<!--") || s.contains("-->") {
        return Err(format!("{what} must not contain <!-- or -->"));
    }
    Ok(())
}

fn parse_on_off(v: &str) -> Option<bool> {
    match v.trim() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

type ItemFields = (String, Option<String>, Option<String>);

/// Strip supported trailing metadata comments (`<!-- due: ... -->`, `<!-- done: ... -->`).
/// Anything else (including unknown comments) stays part of the text.
fn split_meta(s: &str) -> Result<ItemFields, &'static str> {
    let mut due = None;
    let mut done_at = None;
    let mut end = s.len();
    loop {
        let candidate = s[..end].trim_end();
        if !candidate.ends_with("-->") {
            end = candidate.len();
            break;
        }
        let Some(start) = candidate.rfind("<!--") else {
            end = candidate.len();
            break;
        };
        // Guard against overlapping delimiters (e.g. "<!-->").
        if start + 4 > candidate.len() - 3 {
            end = candidate.len();
            break;
        }
        let inner = candidate[start + 4..candidate.len() - 3].trim();
        if let Some(v) = inner.strip_prefix("due:") {
            if due.replace(v.trim().to_string()).is_some() {
                return Err("duplicate due");
            }
        } else if let Some(v) = inner.strip_prefix("done:") {
            if done_at.replace(v.trim().to_string()).is_some() {
                return Err("duplicate done");
            }
        } else {
            end = candidate.len();
            break;
        }
        end = start;
    }
    Ok((s[..end].trim().to_string(), due, done_at))
}

/// Build a tree from flat (depth, item) pairs using an ancestor stack.
fn build_tree(flat: Vec<(usize, Item)>) -> Vec<Item> {
    let mut roots: Vec<Item> = Vec::new();
    let mut stack: Vec<(usize, Item)> = Vec::new();
    for (depth, item) in flat {
        while stack.last().is_some_and(|(d, _)| *d >= depth) {
            let (_, done) = stack.pop().unwrap();
            match stack.last_mut() {
                Some((_, parent)) => parent.children.push(done),
                None => roots.push(done),
            }
        }
        stack.push((depth, item));
    }
    while let Some((_, done)) = stack.pop() {
        match stack.last_mut() {
            Some((_, parent)) => parent.children.push(done),
            None => roots.push(done),
        }
    }
    roots
}

/// Parse one list file. Empty lines are fine; anything unrecognised is an error so
/// a hand-edited file is never silently rewritten with content lost.
pub fn parse_list(src: &str) -> Result<List, String> {
    let mut list = List::default();
    let mut flat: Vec<(usize, Item)> = Vec::new();
    let mut last_depth: Option<usize> = None;
    let mut seen_folder = false;
    for (n, line) in src.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let t = line.trim_start();
        if let Some(v) = folder_meta(t) {
            if seen_folder {
                return Err(format!("line {}: duplicate folder", n + 1));
            }
            seen_folder = true;
            list.folder = v;
            continue;
        }
        if let Some(v) = meta_line(t, "log") {
            if list.log.is_some() {
                return Err(format!("line {}: duplicate log", n + 1));
            }
            list.log = Some(
                parse_on_off(&v).ok_or_else(|| format!("line {}: log must be on or off", n + 1))?,
            );
            continue;
        }
        if let Some(v) = meta_line(t, "sync") {
            if list.sync.is_some() {
                return Err(format!("line {}: duplicate sync", n + 1));
            }
            list.sync = Some(
                parse_on_off(&v)
                    .ok_or_else(|| format!("line {}: sync must be on or off", n + 1))?,
            );
            continue;
        }
        let spaces = line.len() - t.len();
        if !line[..spaces].bytes().all(|b| b == b' ') || spaces % 2 != 0 {
            return Err(format!("line {}: indent items with pairs of spaces", n + 1));
        }
        let depth = spaces / 2;
        match last_depth {
            None if depth != 0 => {
                return Err(format!("line {}: first item must not be indented", n + 1));
            }
            Some(prev) if depth > prev + 1 => {
                return Err(format!("line {}: skipped nesting level", n + 1));
            }
            _ => {}
        }
        last_depth = Some(depth);
        let (done, rest) = if let Some(r) = t.strip_prefix("- [ ] ") {
            (false, r)
        } else if let Some(r) = t
            .strip_prefix("- [x] ")
            .or_else(|| t.strip_prefix("- [X] "))
        {
            (true, r)
        } else {
            return Err(format!("line {}: unexpected line: {line}", n + 1));
        };
        let (text, due, done_at) = split_meta(rest).map_err(|e| format!("line {}: {e}", n + 1))?;
        if text.is_empty() {
            return Err(format!("line {}: empty item text", n + 1));
        }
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
    list.items = build_tree(flat);
    Ok(list)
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
    render_items(&mut out, &list.items, 0);
    out
}

fn render_items(out: &mut String, items: &[Item], depth: usize) {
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
        render_items(out, &it.children, depth + 1);
    }
}

// --- tree helpers ----------------------------------------------------------

pub fn number(path: &[usize]) -> String {
    path.iter()
        .map(|i| (i + 1).to_string())
        .collect::<Vec<_>>()
        .join(".")
}

/// Find an item by display number ("1", "1.2") or exact text (depth-first).
/// Duplicate texts are rejected with their numbers instead of guessing.
pub fn locate(items: &[Item], key: &str) -> Result<Vec<usize>, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("No item \"\"".into());
    }
    if key.chars().all(|c| c.is_ascii_digit() || c == '.') {
        let mut path = Vec::new();
        let mut level = items;
        for part in key.split('.') {
            let n: usize = part.parse().map_err(|_| format!("No item \"{key}\""))?;
            if n == 0 || n > level.len() {
                return Err(format!("No item \"{key}\""));
            }
            path.push(n - 1);
            level = &level[n - 1].children;
        }
        return Ok(path);
    }
    fn dfs(items: &[Item], key: &str, path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        for (i, it) in items.iter().enumerate() {
            path.push(i);
            if it.text == key {
                out.push(path.clone());
            }
            dfs(&it.children, key, path, out);
            path.pop();
        }
    }
    let mut matches = Vec::new();
    dfs(items, key, &mut Vec::new(), &mut matches);
    match matches.as_slice() {
        [] => Err(format!("No item \"{key}\"")),
        [one] => Ok(one.clone()),
        many => {
            let nums: Vec<String> = many.iter().map(|p| number(p)).collect();
            Err(format!(
                "Ambiguous item \"{key}\": matches {} — use the number",
                nums.join(", ")
            ))
        }
    }
}

pub fn get_mut<'a>(items: &'a mut [Item], path: &[usize]) -> Option<&'a mut Item> {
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

/// Remove finished items bottom-up; a finished item that still has open
/// descendants stays (after the recursion, a kept child implies open work).
pub fn clear_done(items: &mut Vec<Item>) -> usize {
    let mut removed = 0;
    for it in items.iter_mut() {
        removed += clear_done(&mut it.children);
    }
    let before = items.len();
    items.retain(|it| !it.done || !it.children.is_empty());
    removed += before - items.len();
    removed
}

pub struct Moved {
    pub text: String,
    /// Display number of the new parent; None when moved to the top level.
    pub under: Option<String>,
}

/// Move the item at `from` under `dest` (a path in the pre-move tree), or to the
/// top level when `dest` is None. Handles sibling index shifts and rejects cycles.
pub fn move_item(
    items: &mut Vec<Item>,
    from: &[usize],
    dest: Option<&[usize]>,
) -> Result<Moved, String> {
    if from.is_empty() {
        return Err("No item to move".into());
    }
    if let Some(d) = dest
        && d.starts_with(from)
    {
        return Err("Cannot move an item under itself".into());
    }
    let Some(removed) = remove(items, from) else {
        return Err("No such item".into());
    };
    let text = removed.text.clone();
    match dest {
        None => {
            items.push(removed);
            Ok(Moved { text, under: None })
        }
        Some(target) => {
            let mut tp = target.to_vec();
            // Removing `from` shifts only its later siblings (and their subtrees).
            if let Some((&idx, parent)) = from.split_last()
                && tp.starts_with(parent)
                && let Some(slot) = tp.get_mut(parent.len())
                && *slot > idx
            {
                *slot -= 1;
            }
            let under = number(&tp);
            let parent_item = get_mut(items, &tp).ok_or("Target moved away")?;
            parent_item.children.push(removed);
            Ok(Moved {
                text,
                under: Some(under),
            })
        }
    }
}

// --- store -----------------------------------------------------------------

pub struct Store {
    pub dir: PathBuf,
}

impl Store {
    pub fn new() -> Self {
        Store { dir: lists_dir() }
    }

    /// The file for a project. Legacy slug paths stay for existing lists; two
    /// folders that slug the same get a hash-suffixed file for the second one.
    pub fn file_for(&self, folder: &str) -> PathBuf {
        let s = slug(folder);
        let stem = if s.is_empty() { "p" } else { s.as_str() };
        let hashed = self
            .dir
            .join(format!("{stem}-{:016x}.md", hash_folder(folder)));
        if s.is_empty() {
            return hashed;
        }
        let legacy = self.dir.join(format!("{s}.md"));
        if legacy.exists() {
            if self.folder_at(&legacy).is_none_or(|f| f == folder) {
                return legacy;
            }
        } else if !hashed.exists() {
            return legacy;
        }
        hashed
    }

    fn folder_at(&self, path: &Path) -> Option<String> {
        let src = fs::read_to_string(path).ok()?;
        for line in src.lines() {
            let t = line.trim_start();
            if let Some(v) = folder_meta(t) {
                return Some(v);
            }
            if !t.is_empty() && !t.starts_with("<!--") {
                break;
            }
        }
        None
    }

    fn lock_for(&self, folder: &str) -> PathBuf {
        self.dir.join(format!(".{}.lock", slug(folder)))
    }

    pub fn load(&self, folder: &str) -> Result<List, String> {
        let path = self.file_for(folder);
        let src = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(List::new(folder)),
            Err(e) => return Err(format!("{}: {e}", tilde(&path.to_string_lossy()))),
        };
        let mut list =
            parse_list(&src).map_err(|e| format!("{}: {e}", tilde(&path.to_string_lossy())))?;
        if list.folder.is_empty() {
            list.folder = folder.to_string();
        } else if list.folder != folder {
            return Err(format!(
                "{} belongs to {}, not {} (slug collision?); refusing to touch it",
                tilde(&path.to_string_lossy()),
                list.folder,
                folder
            ));
        }
        Ok(list)
    }

    fn save(&self, list: &List) -> Result<(), String> {
        fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let rendered = render_list(list);
        match parse_list(&rendered) {
            Ok(back) if back == *list => {}
            _ => return Err("refusing to save: the list would not round-trip".to_string()),
        }
        let path = self.file_for(&list.folder);
        util::write_atomic(&path, rendered.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Load, mutate and atomically save under a per-project file lock, so
    /// concurrent agents and humans never clobber each other's changes.
    pub fn update<T>(
        &self,
        folder: &str,
        f: impl FnOnce(&mut List) -> Result<T, String>,
    ) -> Result<T, String> {
        fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let lock_path = self.lock_for(folder);
        let lock = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("{}: {e}", lock_path.display()))?;
        lock.lock()
            .map_err(|e| format!("lock {}: {e}", lock_path.display()))?;
        let mut list = self.load(folder)?;
        let out = f(&mut list)?;
        self.save(&list)?;
        Ok(out) // the file lock is released when `lock` drops
    }

    /// Every non-empty list, sorted by folder.
    pub fn all(&self) -> Result<Vec<List>, String> {
        let mut out = Vec::new();
        let rd = match fs::read_dir(&self.dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(format!("{}: {e}", self.dir.display())),
        };
        for e in rd {
            let e = e.map_err(|e| format!("{}: {e}", self.dir.display()))?;
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let src = fs::read_to_string(&p)
                .map_err(|e| format!("{}: {e}", tilde(&p.to_string_lossy())))?;
            let l =
                parse_list(&src).map_err(|e| format!("{}: {e}", tilde(&p.to_string_lossy())))?;
            if l.folder.is_empty() || l.items.is_empty() {
                continue;
            }
            out.push(l);
        }
        out.sort_by(|a, b| a.folder.cmp(&b.folder));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(text: &str) -> Item {
        Item {
            text: text.into(),
            ..Default::default()
        }
    }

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
        let l = parse_list(src).unwrap();
        assert_eq!(l.folder, "/tmp/p");
        assert_eq!(l.log, Some(false));
        assert_eq!(l.items.len(), 2);
        assert_eq!(l.items[0].children.len(), 1);
        assert_eq!(l.items[0].children[0].children[0].text, "c");
        assert_eq!(l.items[0].due.as_deref(), Some("2026-01-02"));
        assert_eq!(render_list(&l), src);
    }

    #[test]
    fn metadata_only_at_the_end_and_unknown_comments_stay() {
        let (text, due, done) = split_meta("ship it <!-- due: 2026-01-02 -->").unwrap();
        assert_eq!(
            (text.as_str(), due.as_deref(), done),
            ("ship it", Some("2026-01-02"), None)
        );
        let (text, due, done) = split_meta("a <!-- keep me -->").unwrap();
        assert_eq!(text, "a <!-- keep me -->");
        assert!(due.is_none() && done.is_none());
        let (text, due, done) = split_meta("weird <!-- b --> text").unwrap();
        assert_eq!(text, "weird <!-- b --> text");
        assert!(due.is_none() && done.is_none());
        let (text, due, done) = split_meta("x <!-- due: D --> <!-- done: T -->").unwrap();
        assert_eq!(
            (text.as_str(), due.as_deref(), done.as_deref()),
            ("x", Some("D"), Some("T"))
        );
    }

    #[test]
    fn rejects_unknown_lines_and_empty_text() {
        assert!(parse_list("<!-- folder: /x -->\nstray line\n").is_err());
        assert!(parse_list("- [ ]   \n").is_err());
        assert!(parse_list("\n\n- [ ] ok\n").is_ok());
    }

    #[test]
    fn locate_by_number_and_text_with_ambiguity() {
        let items = vec![
            item("a"),
            Item {
                text: "b".into(),
                children: vec![item("c"), item("d"), item("dup")],
                ..Default::default()
            },
            item("dup"),
        ];
        assert_eq!(locate(&items, "1").unwrap(), vec![0]);
        assert_eq!(locate(&items, "2.2").unwrap(), vec![1, 1]);
        assert_eq!(locate(&items, "d").unwrap(), vec![1, 1]);
        assert!(locate(&items, "2.4").unwrap_err().contains("No item"));
        assert!(locate(&items, "0").is_err());
        assert!(locate(&items, "1.2.1").is_err());
        let err = locate(&items, "dup").unwrap_err();
        assert!(
            err.contains("Ambiguous") && err.contains("2.3") && err.contains("3"),
            "{err}"
        );
        assert_eq!(number(&[1, 0]), "2.1");
    }

    #[test]
    fn move_item_reparents_and_rebases() {
        // items: 1 a, 2 b, 3 c
        let mut items = vec![item("a"), item("b"), item("c")];
        let moved = move_item(&mut items, &[2], Some(&[0])).unwrap();
        assert_eq!(moved.text, "c");
        assert_eq!(moved.under.as_deref(), Some("1"));
        assert_eq!(items[0].children[0].text, "c");

        // move 1.1 (c) to top level
        let moved = move_item(&mut items, &[0, 0], None).unwrap();
        assert!(moved.under.is_none());
        assert_eq!(items.last().unwrap().text, "c");

        // sibling shift: move 1 (a) under 3 (c at root index 2) -> after removal c is index 1
        let items2 = vec![item("a"), item("b"), item("c")];
        let mut items = items2;
        let moved = move_item(&mut items, &[0], Some(&[2])).unwrap();
        assert_eq!(moved.under.as_deref(), Some("2")); // c became root item 2
        assert_eq!(items[1].text, "c");
        assert_eq!(items[1].children[0].text, "a");
    }

    #[test]
    fn move_item_fixes_nested_target_index_and_rejects_cycles() {
        // 1 a, 2 b; 2.1 b1, 2.2 b2
        let build = || {
            vec![
                item("a"),
                Item {
                    text: "b".into(),
                    children: vec![item("b1"), item("b2")],
                    ..Default::default()
                },
            ]
        };
        // move 2.1 under 2 (its own parent): stays under 2, no panic
        let mut items = build();
        let moved = move_item(&mut items, &[1, 0], Some(&[1])).unwrap();
        assert_eq!(moved.under.as_deref(), Some("2"));
        assert!(move_item(&mut items, &[1], Some(&[1])).is_err());
        assert!(move_item(&mut items, &[1], Some(&[1, 0])).is_err());

        // move 2.1 under 1 (root before parent): index must not shift
        let mut items = build();
        let moved = move_item(&mut items, &[1, 0], Some(&[0])).unwrap();
        assert_eq!(moved.under.as_deref(), Some("1"));
        assert_eq!(items[0].children[0].text, "b1");

        // move 1 under 2.2 (root after parent): root index shifts 1 -> 0
        let mut items = build();
        let moved = move_item(&mut items, &[0], Some(&[1, 1])).unwrap();
        assert_eq!(moved.under.as_deref(), Some("1.2"));
        assert_eq!(items[0].text, "b");
        assert_eq!(items[0].children[1].children[0].text, "a");
    }

    #[test]
    fn clear_keeps_open_descendants() {
        let mut items = vec![Item {
            text: "parent".into(),
            done: true,
            ..Default::default()
        }];
        items[0].children.push(item("open"));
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

        // deep: done leaf under open parent is removed, parent remains
        let mut deep = vec![Item {
            text: "p".into(),
            children: vec![Item {
                text: "leaf".into(),
                done: true,
                ..Default::default()
            }],
            ..Default::default()
        }];
        assert_eq!(clear_done(&mut deep), 1);
        assert_eq!(deep[0].children.len(), 0);
    }

    #[test]
    fn tilde_is_path_aware() {
        let h = home().to_string_lossy().to_string();
        assert_eq!(tilde(&format!("{h}/work")), "~/work");
        assert_eq!(tilde(&h), "~");
        assert_eq!(tilde(&format!("{h}2/work")), format!("{h}2/work"));
    }

    #[test]
    fn overlapping_delimiters_do_not_panic_and_roundtrip() {
        let (text, due, done) = split_meta("text <!-->").unwrap();
        assert_eq!(text, "text <!-->");
        assert!(due.is_none() && done.is_none());
        let (text, _, _) = split_meta("<!-->").unwrap();
        assert_eq!(text, "<!-->");
        let src = "<!-- folder: /p -->\n- [ ] weird <!-->\n";
        let l = parse_list(src).unwrap();
        assert_eq!(l.items[0].text, "weird <!-->");
        assert_eq!(render_list(&l), src);
    }

    #[test]
    fn reject_bad_indentation() {
        assert!(parse_list("- [ ] a\n - [ ] one space\n").is_err());
        assert!(parse_list("  - [ ] indented first\n").is_err());
        assert!(parse_list("- [ ] a\n    - [ ] skipped level\n").is_err());
        assert!(parse_list("- [ ] a\n\t- [ ] tab\n").is_err());
        assert!(parse_list("- [ ] a\n  - [ ] fine\n").is_ok());
    }

    #[test]
    fn reject_invalid_metadata_values() {
        assert!(parse_list("<!-- log: maybe -->\n").is_err());
        assert!(parse_list("<!-- sync: yes -->\n").is_err());
        let l = parse_list("<!-- log: on -->\n- [ ] a\n").unwrap();
        assert_eq!(l.log, Some(true));
    }

    #[test]
    fn folder_with_trailing_space_roundtrips() {
        let l = List {
            folder: "/tmp/space ".into(),
            items: vec![item("a")],
            ..Default::default()
        };
        let out = render_list(&l);
        assert_eq!(parse_list(&out).unwrap().folder, "/tmp/space ");
        assert_eq!(out, "<!-- folder: /tmp/space  -->\n- [ ] a\n");
    }

    #[test]
    fn validate_text_guards() {
        assert!(validate_text("normal item", "x").is_ok());
        assert!(validate_text("two\nlines", "x").is_err());
        assert!(validate_text("cr\rhere", "x").is_err());
        assert!(validate_text("a <!-- due: x -->", "x").is_err());
        assert!(validate_text("ends -->", "x").is_err());
    }

    #[test]
    fn deep_move_under_later_subtree() {
        // 1 a(1.1 x), 2 b, 3 c(3.1 c1, 3.2 c2)
        let mut items = vec![
            Item {
                text: "a".into(),
                children: vec![item("x")],
                ..Default::default()
            },
            item("b"),
            Item {
                text: "c".into(),
                children: vec![item("c1"), item("c2")],
                ..Default::default()
            },
        ];
        let moved = move_item(&mut items, &[0, 0], Some(&[2, 1])).unwrap();
        assert_eq!(moved.under.as_deref(), Some("3.2"));
        assert_eq!(items[2].children[1].children[0].text, "x");
        assert!(items[0].children.is_empty());
    }

    #[test]
    fn hash_is_deterministic() {
        assert_eq!(hash_folder("/a/b"), hash_folder("/a/b"));
        assert_ne!(hash_folder("/a/b"), hash_folder("/a/c"));
    }
}
