//! Source control through the git command line, run in the project folder.

use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new("git");
    c.current_dir(root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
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

/// One changed file. Letters are git's: M modified, A added, D deleted, R renamed, U untracked.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub path: String,
    pub staged: Option<char>,
    pub unstaged: Option<char>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub repo: bool,
    pub changes: Vec<Change>,
    /// Commits not pushed yet, when the branch has an upstream.
    pub ahead: Option<u32>,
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

fn config(root: &Path, key: &str) -> Option<String> {
    git(root, &["config", key])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Who commits are made as, and where the project lives online.
#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub name: Option<String>,
    pub email: Option<String>,
    pub web: Option<String>,
}

pub fn profile(root: &Path) -> Profile {
    Profile {
        name: config(root, "user.name"),
        email: config(root, "user.email"),
        web: config(root, "remote.origin.url").map(|u| web_url(&u)),
    }
}

/// git@github.com:me/ki.git or https://github.com/me/ki.git -> https://github.com/me/ki
fn web_url(remote: &str) -> String {
    let r = remote.trim_end_matches(".git");
    match r.strip_prefix("git@") {
        Some(rest) => format!("https://{}", rest.replacen(':', "/", 1)),
        None => r.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn remote_to_web() {
        assert_eq!(
            web_url("git@github.com:me/ki.git"),
            "https://github.com/me/ki"
        );
        assert_eq!(
            web_url("https://github.com/me/ki.git"),
            "https://github.com/me/ki"
        );
    }
}
