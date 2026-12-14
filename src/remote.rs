//! Remote work without a server of KI's own: WSL folders through `\\wsl.localhost`,
//! SSH hosts through SSHFS-Win (`\\sshfs.r\host`) and a terminal, dev containers
//! through the Dev Containers CLI, codespaces through `gh`, and git clone.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What a remote picker is choosing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pick {
    Wsl,
    Clone,
    Ssh,
    Codespace,
    /// An extension's quick pick and input box (`ExtHostUi::asking` has the rest).
    ExtPick,
    ExtInput,
    /// Reopen editor with: KI's text editor or an extension's.
    OpenWith,
}

impl Pick {
    pub fn title(self) -> &'static str {
        match self {
            Pick::Wsl => "Pick a WSL distribution",
            Pick::Clone => "Paste a repository URL (https or git@), then pick where to put it",
            Pick::Ssh => "Pick a host from ~/.ssh/config, or type user@host",
            Pick::Codespace => "Pick a codespace",
            Pick::ExtPick => "Pick one",
            Pick::ExtInput => "Type a value, then press Enter",
            Pick::OpenWith => "Reopen the file with",
        }
    }

    /// Typed text is a choice too (a URL, a host).
    pub fn free(self) -> bool {
        matches!(self, Pick::Clone | Pick::Ssh | Pick::ExtInput)
    }
}

fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// `wsl -l -q` prints UTF-16: the installed distributions, Docker's own left out.
pub fn parse_distros(raw: &[u8]) -> Vec<String> {
    let wide: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&wide)
        .lines()
        .map(|l| l.trim_matches(|c: char| c.is_whitespace() || c == '\0').to_string())
        .filter(|l| !l.is_empty() && !l.starts_with("docker-desktop"))
        .collect()
}

pub fn distros() -> Vec<String> {
    hidden(Command::new("wsl").args(["-l", "-q"]))
        .output()
        .ok()
        // Without WSL (or a distribution) it prints a sentence and fails: no names in it.
        .filter(|o| o.status.success())
        .map(|o| parse_distros(&o.stdout))
        .unwrap_or_default()
}

/// A distribution's home folder as a Windows path.
pub fn wsl_home(distro: &str) -> Option<PathBuf> {
    let out = hidden(Command::new("wsl").args(["-d", distro, "-e", "sh", "-c", "echo $HOME"])).output().ok()?;
    let home = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !home.starts_with('/') {
        return None;
    }
    let base = if Path::new(r"\\wsl.localhost").join(distro).exists() { r"\\wsl.localhost" } else { r"\\wsl$" };
    Some(PathBuf::from(format!(r"{base}\{distro}{}", home.replace('/', r"\"))))
}

/// The distribution of a `\\wsl.localhost\Distro\...` or `\\wsl$\Distro\...` path.
pub fn wsl_distro(p: &Path) -> Option<String> {
    let s = p.to_string_lossy();
    let rest = s
        .strip_prefix(r"\\wsl.localhost\")
        .or_else(|| s.strip_prefix(r"\\wsl$\"))?;
    Some(rest.split('\\').next()?.to_string()).filter(|d| !d.is_empty())
}

/// The host of a `\\sshfs\user@host\...` (or `sshfs.r`, `sshfs.k`) path.
pub fn ssh_host(p: &Path) -> Option<String> {
    let s = p.to_string_lossy();
    let rest = s.strip_prefix(r"\\sshfs")?;
    let rest = rest.split_once('\\')?.1;
    Some(rest.split('\\').next()?.to_string()).filter(|h| !h.is_empty())
}

/// What the status bar's remote button says for a project folder.
pub fn label(root: &Path) -> Option<String> {
    wsl_distro(root)
        .map(|d| format!("WSL: {d}"))
        .or_else(|| ssh_host(root).map(|h| format!("SSH: {}", h.replace('!', ":"))))
}

/// `Host` names in an ssh config, wildcards left out.
pub fn parse_ssh_hosts(config: &str) -> Vec<String> {
    config
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            let (k, v) = l.split_once(char::is_whitespace)?;
            k.eq_ignore_ascii_case("host").then_some(v)
        })
        .flat_map(|v| v.split_whitespace())
        .filter(|h| !h.contains(['*', '?', '!']))
        .map(String::from)
        .collect()
}

pub fn ssh_hosts() -> Vec<String> {
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    parse_ssh_hosts(&std::fs::read_to_string(Path::new(&home).join(".ssh").join("config")).unwrap_or_default())
}

/// SSHFS-Win puts remote folders at `\\sshfs.r\host\...`; without it SSH is terminal only.
pub fn sshfs_installed() -> bool {
    ["ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .any(|d| Path::new(&d).join("SSHFS-Win").exists())
}

/// (name, "repository · state") of the user's codespaces, from `gh`.
pub fn codespaces() -> Result<Vec<(String, String)>, String> {
    let out = hidden(Command::new("gh").args(["codespace", "list", "--json", "name,repository,state"]))
        .output()
        .map_err(|_| "GitHub CLI (gh) is not installed: winget install GitHub.cli".to_string())?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if e.is_empty() {
            "gh could not list codespaces (gh auth login?)".into()
        } else if e.contains("\"codespace\" scope") {
            "gh needs access to codespaces: run gh auth refresh -h github.com -s codespace".into()
        } else {
            e.lines().next().unwrap_or_default().to_string()
        });
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    Ok(v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = c["name"].as_str()?.to_string();
            let detail = format!("{} · {}", c["repository"].as_str().unwrap_or(""), c["state"].as_str().unwrap_or(""));
            Some((name, detail))
        })
        .collect())
}

/// The folder name `git clone` makes for a URL.
pub fn repo_dir(url: &str) -> Option<String> {
    let last = url.trim().trim_end_matches('/').rsplit(['/', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty()).then(|| name.to_string())
}

pub fn clone(url: &str, dest: &Path) -> Result<(), String> {
    let out = hidden(Command::new("git").arg("clone").arg(url.trim()).arg(dest))
        .output()
        .map_err(|e| format!("git did not start: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("git clone failed").to_string())
    }
}

/// A command-line tool is on PATH (as .exe, .cmd or anything `where` finds).
pub fn has_cli(name: &str) -> bool {
    hidden(Command::new(if cfg!(windows) { "where" } else { "which" }).arg(name))
        .output()
        .is_ok_and(|o| o.status.success())
}

/// The project's dev container definition, if it has one.
pub fn devcontainer(root: &Path) -> Option<PathBuf> {
    [root.join(".devcontainer").join("devcontainer.json"), root.join(".devcontainer.json")]
        .into_iter()
        .find(|p| p.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_remote_names() {
        let raw: Vec<u8> = "Ubuntu\r\ndocker-desktop\r\nDebian\r\n\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(parse_distros(&raw), ["Ubuntu", "Debian"]);
        assert_eq!(wsl_distro(Path::new(r"\\wsl.localhost\Ubuntu\home\me")).as_deref(), Some("Ubuntu"));
        assert_eq!(wsl_distro(Path::new(r"C:\code")), None);
        assert_eq!(ssh_host(Path::new(r"\\sshfs.r\me@box\srv")).as_deref(), Some("me@box"));
        assert_eq!(label(Path::new(r"\\wsl$\Debian\x")).as_deref(), Some("WSL: Debian"));
        let cfg = "Host box web\n  HostName 10.0.0.2\nHost *\n  User me\nhost pi";
        assert_eq!(parse_ssh_hosts(cfg), ["box", "web", "pi"]);
        assert_eq!(repo_dir("https://github.com/a/b.git").as_deref(), Some("b"));
        assert_eq!(repo_dir("git@github.com:a/ki").as_deref(), Some("ki"));
    }
}
