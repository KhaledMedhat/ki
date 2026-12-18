//! Source control through the git command line, run in the project folder.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Runs git with `args` in `root`: its output, or the last line of its complaint.
pub fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    git_in(root, args, None)
}

/// `git`, with `index` as the index file when given.
fn git_in(root: &Path, args: &[&str], index: Option<&Path>) -> Result<String, String> {
    let mut c = Command::new("git");
    c.current_dir(root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    if let Some(i) = index {
        c.env("GIT_INDEX_FILE", i);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    match c.output() {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            Err(err.lines().last().unwrap_or("git failed").to_string())
        }
        Err(_) => Err("git is not installed or not on PATH".into()),
    }
}

/// A scratch index, a copy of the real one so unchanged files are not read again.
fn scratch_index(top: &Path) -> PathBuf {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let idx = std::env::temp_dir().join(format!("ki-index-{}-{n}", std::process::id()));
    if let Ok(i) = git(top, &["rev-parse", "--git-path", "index"]) {
        let _ = std::fs::copy(top.join(i.trim()), &idx);
    }
    idx
}

/// Every file of the repository holding `root` (untracked ones too, ignored ones not)
/// saved as a git tree, leaving the index and HEAD alone: (its top folder, the tree).
pub fn snapshot(root: &Path) -> Option<(PathBuf, String)> {
    let top = PathBuf::from(git(root, &["rev-parse", "--show-toplevel"]).ok()?.trim());
    let idx = scratch_index(&top);
    let r = git_in(&top, &["add", "-A"], Some(&idx)).and_then(|_| git_in(&top, &["write-tree"], Some(&idx)));
    let _ = std::fs::remove_file(&idx);
    Some((top, r.ok()?.trim().to_string()))
}

/// Puts the files back as they were in `tree` (from `snapshot`): changed and deleted
/// files come back, files made since go; ignored files are left alone. How many files
/// it changed.
pub fn restore(root: &Path, tree: &str) -> Result<usize, String> {
    let (top, now) = snapshot(root).ok_or("this folder is not in a git repository")?;
    let list = |filter: &str| -> Result<Vec<String>, String> {
        let out = git(&top, &["diff", "--name-only", "-z", "--no-renames", filter, tree, &now])?;
        Ok(out.split('\0').filter(|f| !f.is_empty()).map(String::from).collect())
    };
    let made = list("--diff-filter=A")?;
    let back = list("--diff-filter=MDT")?;
    for f in &made {
        let _ = std::fs::remove_file(top.join(f));
    }
    if !back.is_empty() {
        let idx = scratch_index(&top);
        let mut r = git_in(&top, &["read-tree", tree], Some(&idx));
        for chunk in back.chunks(100) {
            if r.is_err() {
                break;
            }
            let mut args = vec!["checkout-index", "-f", "--"];
            args.extend(chunk.iter().map(String::as_str));
            r = git_in(&top, &args, Some(&idx));
        }
        let _ = std::fs::remove_file(&idx);
        r?;
    }
    Ok(made.len() + back.len())
}

/// One changed file. Letters are git's: M modified, A added, D deleted, R renamed, U untracked.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub path: String,
    pub staged: Option<char>,
    pub unstaged: Option<char>,
}

impl Change {
    /// Both sides changed it in a merge (UU, AA, DD, AU, UD...).
    pub fn conflict(&self) -> bool {
        matches!((self.staged, self.unstaged), (Some(x), Some(y)) if x == 'U' || y == 'U' || (x == y && matches!(x, 'A' | 'D')))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub repo: bool,
    pub changes: Vec<Change>,
    /// Commits not pushed yet, when the branch has an upstream.
    pub ahead: Option<u32>,
    /// Commits on the upstream not pulled yet (as of the last fetch).
    pub behind: u32,
}

pub fn status(root: &Path) -> Status {
    git(root, &["status", "--porcelain=v1", "-z", "-b", "-uall"])
        .map(|out| parse(&out))
        .unwrap_or_default()
}

fn parse(out: &str) -> Status {
    let mut s = Status {
        repo: true,
        ..Default::default()
    };
    let mut it = out.split('\0');
    while let Some(e) = it.next() {
        if let Some(b) = e.strip_prefix("## ") {
            // "main...origin/main [ahead 2, behind 1]"
            if b.contains("...") {
                s.ahead = Some(
                    b.split("ahead ")
                        .nth(1)
                        .and_then(|r| r.split([',', ']']).next())
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(0),
                );
                s.behind = b
                    .split("behind ")
                    .nth(1)
                    .and_then(|r| r.split([',', ']']).next())
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
            }
            continue;
        }
        if e.len() < 4 {
            continue;
        }
        let (x, y) = (e.as_bytes()[0] as char, e.as_bytes()[1] as char);
        if matches!(x, 'R' | 'C') {
            it.next(); // with -z the old name of a rename follows
        }
        s.changes.push(Change {
            path: e[3..].to_string(),
            staged: (x != ' ' && x != '?').then_some(x),
            unstaged: match y {
                ' ' => None,
                '?' => Some('U'),
                y => Some(y),
            },
        });
    }
    s
}

pub fn init(root: &Path) -> Result<(), String> {
    git(root, &["init"]).map(drop)
}
pub fn stage(root: &Path, path: &str) -> Result<(), String> {
    git(root, &["add", "--", path]).map(drop)
}
pub fn stage_all(root: &Path) -> Result<(), String> {
    git(root, &["add", "-A"]).map(drop)
}
pub fn unstage(root: &Path, path: &str) -> Result<(), String> {
    // ponytail: needs a first commit; before it, `git rm --cached` would be the way.
    git(root, &["restore", "--staged", "--", path]).map(drop)
}
/// Commits what is staged; returns git's one-line summary.
pub fn commit(root: &Path, message: &str) -> Result<String, String> {
    git(root, &["commit", "-m", message]).map(|o| o.lines().next().unwrap_or("").to_string())
}
pub fn push(root: &Path) -> Result<(), String> {
    git(root, &["push"]).map(drop)
}
/// Throws away the file's changes that are not staged; a new file goes to the bin.
pub fn discard(root: &Path, c: &Change) -> Result<(), String> {
    if c.unstaged == Some('U') {
        return crate::files::delete(&root.join(&c.path));
    }
    git(root, &["restore", "--", &c.path]).map(drop)
}
/// Adds `path` to the project's .gitignore.
pub fn ignore(root: &Path, path: &str) -> Result<(), String> {
    let f = root.join(".gitignore");
    let mut t = std::fs::read_to_string(&f).unwrap_or_default();
    if !t.is_empty() && !t.ends_with('\n') {
        t.push('\n');
    }
    t += &format!("/{path}\n");
    std::fs::write(&f, t).map_err(|e| e.to_string())
}

fn config(root: &Path, key: &str) -> Option<String> {
    git(root, &["config", key])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Who commits are made as.
#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub name: Option<String>,
}

pub fn profile(root: &Path) -> Profile {
    Profile {
        name: config(root, "user.name"),
    }
}

/// The file `rel` (relative to the project) as of the last commit.
pub fn head_text(root: &Path, rel: &Path) -> Option<String> {
    let spec = format!("HEAD:{}", rel.to_string_lossy().replace('\\', "/"));
    git(root, &["show", &spec]).ok()
}

/// The file `rel` (relative to the project) as of the last commit, as lines.
pub fn head_lines(root: &Path, rel: &Path) -> Option<Vec<String>> {
    let text = head_text(root, rel)?;
    // The editor keeps the final newline aside, not as an empty last line.
    let text = text.strip_suffix('\n').unwrap_or(&text);
    Some(
        text.split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
            .collect(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Added,
    Modified,
    /// Lines were removed just below this one.
    Deleted,
}

/// A changed region: lines `base` of the old text became lines `now` (either may be empty).
#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    pub base: Range<usize>,
    pub now: Range<usize>,
}

/// The changed regions between `base` and `now`, in order.
pub fn hunks<A: AsRef<str>, B: AsRef<str>>(base: &[A], now: &[B]) -> Vec<Hunk> {
    let eq = |i: usize, j: usize| base[i].as_ref() == now[j].as_ref();
    // Same start and end are common; only the middle needs a real diff.
    let pre = (0..base.len().min(now.len())).take_while(|&i| eq(i, i)).count();
    let max_suf = base.len().min(now.len()) - pre;
    let suf = (0..max_suf)
        .take_while(|&k| eq(base.len() - 1 - k, now.len() - 1 - k))
        .count();
    let (bl, nl) = (base.len() - suf - pre, now.len() - suf - pre);
    let eqm = |i: usize, j: usize| eq(pre + i, pre + j);
    // Matched (base, now) index pairs in the middle, by longest common subsequence.
    // ponytail: O(n·m) table, capped; past the cap the whole middle counts as changed.
    let mut pairs = vec![];
    if bl * nl <= 4_000_000 {
        let w = nl + 1;
        let mut t = vec![0u32; (bl + 1) * w];
        for i in (0..bl).rev() {
            for j in (0..nl).rev() {
                t[i * w + j] = if eqm(i, j) {
                    t[(i + 1) * w + j + 1] + 1
                } else {
                    t[(i + 1) * w + j].max(t[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < bl && j < nl {
            if eqm(i, j) {
                pairs.push((i, j));
                (i, j) = (i + 1, j + 1);
            } else if t[(i + 1) * w + j] >= t[i * w + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    pairs.push((bl, nl));
    let mut out = vec![];
    let (mut bi, mut ni) = (0, 0);
    for (pb, pn) in pairs {
        if pb > bi || pn > ni {
            out.push(Hunk {
                base: pre + bi..pre + pb,
                now: pre + ni..pre + pn,
            });
        }
        (bi, ni) = (pb + 1, pn + 1);
    }
    out
}

/// Gutter marks for `now` against `base`: (row in `now`, mark).
pub fn line_marks(base: &[String], now: &[&str]) -> Vec<(usize, Mark)> {
    let mut out = vec![];
    for h in hunks(base, now) {
        if h.now.is_empty() {
            out.push((h.now.start.saturating_sub(1), Mark::Deleted));
        } else {
            let kind = if h.base.is_empty() { Mark::Added } else { Mark::Modified };
            out.extend(h.now.map(|r| (r, kind)));
        }
    }
    out
}

/// The hunk a gutter mark on `row` stands for.
pub fn hunk_at(hunks: &[Hunk], row: usize) -> Option<&Hunk> {
    hunks.iter().find(|h| {
        h.now.contains(&row) || (h.now.is_empty() && h.now.start.saturating_sub(1) == row)
    })
}

/// Rows of a side-by-side diff: (old line, new line); None leaves that side blank.
pub fn side_by_side(base_len: usize, now_len: usize, hunks: &[Hunk]) -> Vec<(Option<usize>, Option<usize>)> {
    let mut rows = vec![];
    let (mut b, mut n) = (0, 0);
    for h in hunks.iter().chain([&Hunk { base: base_len..base_len, now: now_len..now_len }]) {
        while b < h.base.start && n < h.now.start {
            rows.push((Some(b), Some(n)));
            (b, n) = (b + 1, n + 1);
        }
        let (gone, new) = (h.base.len(), h.now.len());
        for k in 0..gone.max(new) {
            rows.push(((k < gone).then(|| h.base.start + k), (k < new).then(|| h.now.start + k)));
        }
        (b, n) = (h.base.end, h.now.end);
    }
    rows
}

/// Stages just the change at `h` (a hunk of HEAD against `now`, as the gutter shows it):
/// the matching hunks of the index against `now` go in as a zero-context patch.
pub fn stage_hunk(root: &Path, rel: &str, now: &[&str], h: &Hunk) -> Result<(), String> {
    let Ok(text) = git(root, &["show", &format!(":{rel}")]) else {
        return stage(root, rel); // not in the index yet: the whole file
    };
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let idx: Vec<&str> = text
        .strip_suffix('\n')
        .unwrap_or(&text)
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let touches = |a: &Range<usize>, b: &Range<usize>| {
        (a.start < b.end && b.start < a.end)
            || ((a.is_empty() || b.is_empty()) && a.start <= b.end && b.start <= a.end)
    };
    let mine: Vec<Hunk> = hunks(&idx, now).into_iter().filter(|x| touches(&x.now, &h.now)).collect();
    if mine.is_empty() {
        return Err("That change is already staged".into());
    }
    let start = |r: &Range<usize>| if r.is_empty() { r.start } else { r.start + 1 };
    let mut p = format!("diff --git a/{rel} b/{rel}\n--- a/{rel}\n+++ b/{rel}\n");
    // Bottom first, so each hunk's place in the index is still where git expects it.
    for x in mine.iter().rev() {
        p.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            start(&x.base),
            x.base.len(),
            if x.now.is_empty() { x.base.start } else { x.base.start + 1 },
            x.now.len()
        ));
        for l in &idx[x.base.clone()] {
            p.push_str(&format!("-{l}{nl}"));
        }
        for l in &now[x.now.clone()] {
            p.push_str(&format!("+{l}{nl}"));
        }
    }
    let file = std::env::temp_dir().join(format!("ki-hunk-{}.patch", std::process::id()));
    std::fs::write(&file, p).map_err(|e| e.to_string())?;
    let f = file.to_string_lossy().into_owned();
    let r = git(root, &["apply", "--cached", "--unidiff-zero", "--whitespace=nowarn", &f]).map(drop);
    let _ = std::fs::remove_file(file);
    r
}

/// Local branches, the current one first.
pub fn branches(root: &Path) -> Vec<String> {
    let out = git(root, &["branch", "--format=%(HEAD)%(refname:short)"]).unwrap_or_default();
    let mut v: Vec<(bool, String)> = out
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| (l.starts_with('*'), l[1..].trim().to_string()))
        .collect();
    v.sort_by_key(|b| !b.0);
    v.into_iter().map(|b| b.1).collect()
}

/// Switches to branch `name`, making it first when `create`.
pub fn switch(root: &Path, name: &str, create: bool) -> Result<(), String> {
    if create {
        git(root, &["switch", "-c", name]).map(drop)
    } else {
        git(root, &["switch", name]).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoints_restore_files() {
        let d = std::env::temp_dir().join(format!("ki-checkpoint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        git(&d, &["init", "-q"]).unwrap();
        std::fs::write(d.join("a.txt"), "one").unwrap();
        std::fs::write(d.join("sub/gone.txt"), "keep me").unwrap();
        let (_, t) = snapshot(&d).unwrap();
        std::fs::write(d.join("a.txt"), "two").unwrap();
        std::fs::remove_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("new.txt"), "x").unwrap();
        assert_eq!(restore(&d, &t), Ok(3));
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(d.join("sub/gone.txt")).unwrap(), "keep me");
        assert!(!d.join("new.txt").exists());
        assert_eq!(restore(&d, &t), Ok(0));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn conflicts_and_ages() {
        let c = |s, u| Change { path: String::new(), staged: s, unstaged: u };
        assert!(c(Some('U'), Some('U')).conflict() && c(Some('A'), Some('A')).conflict());
        assert!(!c(None, Some('U')).conflict() && !c(Some('M'), Some('M')).conflict());
        assert_eq!((ago(5), ago(60), ago(7200)), ("just now".into(), "1 minute ago".into(), "2 hours ago".into()));
    }

    #[test]
    fn behind_and_ahead_are_read() {
        let s = parse("## main...origin/main [ahead 2, behind 3]\0");
        assert_eq!((s.ahead, s.behind), (Some(2), 3));
        let s = parse("## main...origin/main [behind 1]\0");
        assert_eq!((s.ahead, s.behind), (Some(0), 1));
    }

    #[test]
    fn parses_branch_changes_and_renames() {
        let out = "## main...origin/main [ahead 2]\0 M src/a.rs\0A  b.rs\0R  new.rs\0old.rs\0?? c.txt\0MM d.rs\0";
        let s = parse(out);
        assert_eq!(s.ahead, Some(2));
        let short: Vec<_> = s
            .changes
            .iter()
            .map(|c| (c.path.as_str(), c.staged, c.unstaged))
            .collect();
        assert_eq!(
            short,
            [
                ("src/a.rs", None, Some('M')),
                ("b.rs", Some('A'), None),
                ("new.rs", Some('R'), None),
                ("c.txt", None, Some('U')),
                ("d.rs", Some('M'), Some('M')),
            ]
        );
        assert_eq!(parse("## main\0").ahead, None);
        assert_eq!(parse("## main...origin/main\0").ahead, Some(0));
    }

    #[test]
    fn hunks_and_side_by_side_rows() {
        let base = ["a", "b", "c", "d"];
        let now = ["a", "B", "c", "x", "d", "e"];
        let h = hunks(&base, &now);
        assert_eq!(
            h,
            vec![
                Hunk { base: 1..2, now: 1..2 },
                Hunk { base: 3..3, now: 3..4 },
                Hunk { base: 4..4, now: 5..6 },
            ]
        );
        assert_eq!(hunk_at(&h, 3), Some(&h[1]));
        assert_eq!(hunk_at(&h, 2), None);
        let rows = side_by_side(4, 6, &h);
        assert_eq!(
            rows,
            vec![
                (Some(0), Some(0)),
                (Some(1), Some(1)),
                (Some(2), Some(2)),
                (None, Some(3)),
                (Some(3), Some(4)),
                (None, Some(5)),
            ]
        );
        assert_eq!(side_by_side(2, 0, &hunks(&["a", "b"], &[] as &[&str])), vec![(Some(0), None), (Some(1), None)]);
    }

    #[test]
    fn stages_one_hunk_only() {
        let root = std::env::temp_dir().join(format!("ki-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let run = |a: &[&str]| git(&root, a).unwrap();
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@t"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(root.join("f.txt"), "a\nb\nc\nd\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-qm", "one"]);
        let base = head_lines(&root, Path::new("f.txt")).unwrap();
        let now = ["a", "B", "c", "x", "d", "y"];
        let h = hunks(&base, &now);
        stage_hunk(&root, "f.txt", &now, &h[2]).unwrap(); // the line added at the end
        assert_eq!(run(&["show", ":f.txt"]), "a\nb\nc\nd\ny\n");
        stage_hunk(&root, "f.txt", &now, &h[0]).unwrap(); // the index has moved on: still fits
        assert_eq!(run(&["show", ":f.txt"]), "a\nB\nc\nd\ny\n");
        assert!(stage_hunk(&root, "f.txt", &now, &h[0]).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn marks_added_modified_deleted() {
        let base: Vec<String> = ["a", "b", "c", "d", "e"].map(String::from).to_vec();
        assert_eq!(line_marks(&base, &["a", "b", "c", "d", "e"]), vec![]);
        assert_eq!(
            line_marks(&base, &["a", "x", "b", "c", "d", "e"]),
            vec![(1, Mark::Added)]
        );
        assert_eq!(
            line_marks(&base, &["a", "B", "c", "d", "e"]),
            vec![(1, Mark::Modified)]
        );
        assert_eq!(
            line_marks(&base, &["a", "b", "e"]),
            vec![(1, Mark::Deleted)]
        );
        assert_eq!(
            line_marks(&base, &["b", "c", "d", "e"]),
            vec![(0, Mark::Deleted)]
        );
    }
}

/// One commit, as History lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub subject: String,
    pub author: String,
    pub when: String,
}

/// The last `n` commits of the branch, newest first.
/// The last `n` commits; with `file`, only those that changed it (following renames).
pub fn log(root: &Path, n: usize, file: Option<&str>) -> Vec<Commit> {
    let count = format!("-n{n}");
    let mut args = vec!["log", &count, "--format=%h%x1f%s%x1f%an%x1f%ar"];
    if let Some(f) = file {
        args.extend(["--follow", "--", f]);
    }
    let out = git(root, &args).unwrap_or_default();
    parse_log(&out)
}

fn parse_log(out: &str) -> Vec<Commit> {
    out.lines()
        .filter_map(|l| {
            let mut p = l.split('\x1f');
            Some(Commit {
                hash: p.next()?.into(),
                subject: p.next()?.into(),
                author: p.next()?.into(),
                when: p.next()?.into(),
            })
        })
        .collect()
}

/// "author, 3 days ago · subject" for row `r` (from 0) of `rel` as last saved.
pub fn blame_line(root: &Path, rel: &str, r: usize) -> Option<String> {
    let out = git(root, &["blame", "--porcelain", "-L", &format!("{0},{0}", r + 1), "--", rel]).ok()?;
    let f = |k: &str| out.lines().find_map(|l| l.strip_prefix(k)).unwrap_or("").to_string();
    let author = f("author ");
    if author == "Not Committed Yet" {
        return Some("You, not committed yet".into());
    }
    let t: u64 = f("author-time ").parse().ok()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some(format!("{author}, {} · {}", ago(now.saturating_sub(t)), f("summary ")))
}

/// Seconds as "5 minutes ago".
pub fn ago(s: u64) -> String {
    let (n, unit) = match s {
        0..60 => return "just now".into(),
        60..3600 => (s / 60, "minute"),
        3600..86400 => (s / 3600, "hour"),
        86400..2_592_000 => (s / 86400, "day"),
        2_592_000..31_536_000 => (s / 2_592_000, "month"),
        _ => (s / 31_536_000, "year"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// The files a commit changed: (git's letter, path).
pub fn commit_files(root: &Path, hash: &str) -> Vec<(char, String)> {
    let out = git(root, &["show", "--name-status", "--format=", hash]).unwrap_or_default();
    out.lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            let s = p.next()?.chars().next()?;
            Some((s, p.last()?.to_string()))
        })
        .collect()
}

/// The file `rel` as of `rev` (empty when it did not exist then).
pub fn text_at(root: &Path, rev: &str, rel: &str) -> String {
    git(root, &["show", &format!("{rev}:{rel}")]).unwrap_or_default()
}

#[test]
fn reads_log() {
    let c = parse_log("abc1234\x1fFix it\x1fAda\x1f2 days ago\n");
    assert_eq!(c[0].hash, "abc1234");
    assert_eq!(c[0].when, "2 days ago");
}
