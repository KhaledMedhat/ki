//! GitHub through the user's own GitHub CLI (`gh`): KI keeps no token of its own.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

pub struct Account {
    pub login: String,
    pub name: String,
    pub url: String,
    pub avatar_url: String,
    /// The profile picture, saved in the settings folder.
    pub avatar: Option<PathBuf>,
}

/// A pull request or issue.
pub struct Item {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// "author · branch", "author · labels" or "owner/repo".
    pub detail: String,
    pub draft: bool,
}

/// A repository the account can reach (its own, a collaborator's, an organisation's).
pub struct Repo {
    /// owner/name.
    pub full: String,
    pub about: String,
    pub private: bool,
    pub url: String,
    pub clone: String,
    /// When it was last pushed to, as a day (2026-12-01).
    pub pushed: String,
    /// Where it is cloned on this computer, when KI could find it.
    pub local: Option<PathBuf>,
}

#[derive(Default)]
pub struct Hub {
    pub installed: bool,
    pub account: Option<Account>,
    /// The project's origin is on GitHub (so its lists mean something).
    pub repo: bool,
    pub prs: Vec<Item>,
    pub issues: Vec<Item>,
    /// Open pull requests waiting for the user's review, anywhere.
    pub reviews: Vec<Item>,
    /// The user's own open pull requests, anywhere.
    pub mine: Vec<Item>,
    /// Every repository the account reaches, last pushed first.
    pub repos: Vec<Repo>,
    pub error: Option<String>,
}

fn gh(root: &Path, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new("gh");
    c.args(args).current_dir(root).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let out = c.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn installed() -> bool {
    gh(Path::new("."), &["--version"]).is_ok()
}

/// Everything the panel shows; `dirs` are folders that may hold clones (looked for in
/// them and one level down). Blocking: run it off the UI thread.
pub fn load(root: &Path, dirs: &[PathBuf]) -> Hub {
    let mut hub = Hub { installed: installed(), ..Default::default() };
    if !hub.installed {
        return hub;
    }
    let Ok(user) = gh(root, &["api", "user"]) else {
        return hub; // not signed in
    };
    hub.account = parse_account(&user);
    if let Some(a) = &mut hub.account
        && !a.avatar_url.is_empty()
    {
        // Fetched again each refresh, so a new picture shows up.
        let dir = crate::settings::config_dir().join("github");
        let file = dir.join(format!("{}.png", a.login));
        let sep = if a.avatar_url.contains('?') { '&' } else { '?' };
        let _ = std::fs::create_dir_all(&dir);
        if crate::servers::fetch(&format!("{}{sep}s=96", a.avatar_url), &file).is_ok() || file.is_file() {
            a.avatar = Some(file);
        }
    }
    const PR: &str = "number,title,url,isDraft,author,headRefName";
    match gh(root, &["pr", "list", "--limit", "30", "--json", PR]) {
        Ok(j) => {
            hub.repo = true;
            hub.prs = parse_items(&j);
        }
        Err(e) if !e.contains("not a git repository") && !e.contains("no git remotes") && !e.contains("none of the git remotes") => {
            hub.error = Some(e)
        }
        Err(_) => {}
    }
    if hub.repo {
        hub.issues = gh(root, &["issue", "list", "--limit", "30", "--json", "number,title,url,author,labels"])
            .map(|j| parse_items(&j))
            .unwrap_or_default();
    }
    const SEARCH: &str = "number,title,url,repository,isDraft";
    hub.reviews = gh(root, &["search", "prs", "--review-requested=@me", "--state=open", "--limit", "20", "--json", SEARCH])
        .map(|j| parse_items(&j))
        .unwrap_or_default();
    hub.mine = gh(root, &["search", "prs", "--author=@me", "--state=open", "--limit", "20", "--json", SEARCH])
        .map(|j| parse_items(&j))
        .unwrap_or_default();
    let list = gh(root, &["api", "--paginate", "user/repos?per_page=100&sort=pushed&affiliation=owner,collaborator,organization_member"]).unwrap_or_default();
    hub.repos = parse_repos(&list);
    let clones = local_clones(dirs);
    for r in &mut hub.repos {
        r.local = clones.get(&r.full.to_lowercase()).cloned();
    }
    hub
}

/// `gh api --paginate` prints one JSON array per page, back to back.
fn parse_repos(text: &str) -> Vec<Repo> {
    serde_json::Deserializer::from_str(text)
        .into_iter::<Value>()
        .map_while(Result::ok)
        .flat_map(|page| page.as_array().cloned().unwrap_or_default())
        .filter_map(|r| {
            let s = |k: &str| r[k].as_str().unwrap_or("").to_string();
            Some(Repo {
                full: r["full_name"].as_str()?.to_string(),
                about: s("description"),
                private: r["private"].as_bool().unwrap_or(false),
                url: s("html_url"),
                clone: s("clone_url"),
                pushed: s("pushed_at").chars().take(10).collect(),
                local: None,
            })
        })
        .collect()
}

/// owner/name of a GitHub remote URL (https or ssh), lowercased.
fn repo_of(url: &str) -> Option<String> {
    let rest = url.split_once("github.com")?.1.trim_start_matches([':', '/']);
    let rest = rest.trim_end_matches('/').trim_end_matches(".git");
    let mut p = rest.split('/');
    Some(format!("{}/{}", p.next()?, p.next()?).to_lowercase())
}

/// The GitHub repositories cloned in `dirs` or their subfolders, by owner/name.
pub fn local_clones(dirs: &[PathBuf]) -> HashMap<String, PathBuf> {
    let mut out = HashMap::new();
    let mut look = |d: &Path| {
        let Ok(cfg) = std::fs::read_to_string(d.join(".git").join("config")) else { return };
        for l in cfg.lines() {
            if let Some(url) = l.trim().strip_prefix("url = ")
                && let Some(r) = repo_of(url)
            {
                out.entry(r).or_insert_with(|| d.to_path_buf());
            }
        }
    };
    for d in dirs {
        look(d);
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                look(&e.path());
            }
        }
    }
    out
}

/// Signed in at all (cheap, for polling while the user finishes signing in).
pub fn signed_in() -> bool {
    gh(Path::new("."), &["auth", "status", "--hostname", "github.com"]).is_ok()
}

pub fn logout(login: &str) -> Result<(), String> {
    gh(Path::new("."), &["auth", "logout", "--hostname", "github.com", "--user", login]).map(|_| ())
}

/// The unified diff of a pull request (its number or URL).
pub fn pr_diff(root: &Path, pr: &str) -> Result<String, String> {
    gh(root, &["pr", "diff", pr])
}

/// Opens the browser to make a pull request or issue for the project.
pub fn create_web(root: &Path, what: &str) -> Result<(), String> {
    gh(root, &[what, "create", "--web"]).map(|_| ())
}

fn parse_account(json: &str) -> Option<Account> {
    let v: Value = serde_json::from_str(json).ok()?;
    let login = v["login"].as_str()?.to_string();
    Some(Account {
        name: v["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(&login).to_string(),
        url: v["html_url"].as_str().unwrap_or("https://github.com").to_string(),
        avatar_url: v["avatar_url"].as_str().unwrap_or("").to_string(),
        avatar: None,
        login,
    })
}

fn parse_items(json: &str) -> Vec<Item> {
    let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let s = |k: &str| i[k].as_str().unwrap_or("").to_string();
            let author = i["author"]["login"].as_str().unwrap_or("");
            let labels: Vec<&str> = i["labels"].as_array().into_iter().flatten().filter_map(|l| l["name"].as_str()).collect();
            let detail = if let Some(r) = i["repository"]["nameWithOwner"].as_str() {
                r.to_string()
            } else if !s("headRefName").is_empty() {
                format!("{author} · {}", s("headRefName"))
            } else if !labels.is_empty() {
                format!("{author} · {}", labels.join(", "))
            } else {
                author.to_string()
            };
            Some(Item {
                number: i["number"].as_u64()?,
                title: s("title"),
                url: s("url"),
                detail,
                draft: i["isDraft"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gh_json() {
        let a = parse_account(r#"{"login":"octo","name":"","html_url":"https://github.com/octo"}"#).unwrap();
        assert_eq!((a.login.as_str(), a.name.as_str()), ("octo", "octo"));
        let prs = parse_items(r#"[{"number":7,"title":"Fix","url":"u","isDraft":true,"author":{"login":"me"},"headRefName":"fix-x"}]"#);
        assert_eq!((prs[0].number, prs[0].detail.as_str(), prs[0].draft), (7, "me · fix-x", true));
        let found = parse_items(r#"[{"number":2,"title":"T","url":"u","repository":{"nameWithOwner":"a/b"}}]"#);
        assert_eq!(found[0].detail, "a/b");
        let issues = parse_items(r#"[{"number":3,"title":"Bug","url":"u","author":{"login":"x"},"labels":[{"name":"bug"}]}]"#);
        assert_eq!(issues[0].detail, "x · bug");
        assert!(parse_items("not json").is_empty());
        let repos = parse_repos(r#"[{"full_name":"a/b","private":true,"pushed_at":"2026-12-01T10:00:00Z"}][{"full_name":"c/d"}]"#);
        assert_eq!((repos.len(), repos[0].pushed.as_str(), repos[0].private), (2, "2026-12-01", true));
        assert_eq!(repo_of("git@github.com:Octo/Ki.git").as_deref(), Some("octo/ki"));
        assert_eq!(repo_of("https://github.com/octo/ki").as_deref(), Some("octo/ki"));
    }
}
