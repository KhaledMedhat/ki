//! GitHub through the user's own GitHub CLI (`gh`): KI keeps no token of its own.

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

pub struct Account {
    pub login: String,
    pub name: String,
    pub url: String,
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

/// Everything the panel shows. Blocking: run it off the UI thread.
pub fn load(root: &Path) -> Hub {
    let mut hub = Hub { installed: installed(), ..Default::default() };
    if !hub.installed {
        return hub;
    }
    let Ok(user) = gh(root, &["api", "user"]) else {
        return hub; // not signed in
    };
    hub.account = parse_account(&user);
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
    hub
}

/// Signed in at all (cheap, for polling while the user finishes signing in).
pub fn signed_in() -> bool {
    gh(Path::new("."), &["auth", "status", "--hostname", "github.com"]).is_ok()
}

pub fn logout(login: &str) -> Result<(), String> {
    gh(Path::new("."), &["auth", "logout", "--hostname", "github.com", "--user", login]).map(|_| ())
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
    }
}
