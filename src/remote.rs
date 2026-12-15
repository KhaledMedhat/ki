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
    /// The password of the SSH host KI is logging in to (`Ki::ssh_ask`).
    SshPassword,
    Codespace,
    /// An extension's quick pick and input box (`ExtHostUi::asking` has the rest).
    ExtPick,
    ExtInput,
    /// Reopen editor with: KI's text editor or an extension's.
    OpenWith,
    /// The status bar's language menu: formatter, language server.
    Language,
}

impl Pick {
    pub fn title(self) -> &'static str {
        match self {
            Pick::Wsl => "Pick a WSL distribution",
            Pick::Clone => "Paste a repository URL (https or git@), then pick where to put it",
            Pick::Ssh => "Pick a host from ~/.ssh/config, or type user@host (or user@host:port)",
            Pick::SshPassword => "Type the password, then press Enter",
            Pick::Codespace => "Pick a codespace",
            Pick::ExtPick => "Pick one",
            Pick::ExtInput => "Type a value, then press Enter",
            Pick::OpenWith => "Reopen the file with",
            Pick::Language => "Formatter and language server",
        }
    }

    /// Typed text is a choice too (a URL, a host).
    pub fn free(self) -> bool {
        matches!(self, Pick::Clone | Pick::Ssh | Pick::SshPassword | Pick::ExtInput)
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
    container_of(root)
        .map(|_| format!("Dev container: {}", root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()))
        .or_else(|| wsl_distro(root).map(|d| format!("WSL: {d}")))
        .or_else(|| codespace_of(root).map(|c| format!("Codespace: {c}")))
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

/// Passwords typed this session, by `user@host!port`. Only kept in memory; ssh gets one
/// through `SSH_ASKPASS` (KI itself, see `askpass`).
static PASSWORDS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(vec![]);

pub fn set_password(h: &str, pw: Option<String>) {
    let mut all = PASSWORDS.lock().unwrap();
    all.retain(|(x, _)| x != h);
    all.extend(pw.map(|p| (h.to_string(), p)));
}

fn password(h: &str) -> Option<String> {
    PASSWORDS.lock().unwrap().iter().find(|(x, _)| x == h).map(|(_, p)| p.clone())
}

/// Run as ssh's `SSH_ASKPASS`: answers with the password KI handed over, and never says yes
/// to an unknown host key. Returns false when KI wasn't started for that.
pub fn askpass() -> bool {
    let Ok(pw) = std::env::var("KI_ASKPASS") else { return false };
    let prompt = std::env::args().nth(1).unwrap_or_default();
    println!("{}", if prompt.contains("yes/no") { "no".to_string() } else { pw });
    true
}

/// What the user typed or picked (`user@host`, `user@host:port`, a config name) as
/// `user@hostname`, with `!port` unless 22, the way SSHFS-Win writes it. Asks ssh, so the
/// config's HostName, User and Port count.
pub fn ssh_target(input: &str) -> Result<String, String> {
    let input = input.trim();
    let (name, port) = match input.rsplit_once(':') {
        Some((n, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => (n, Some(p)),
        _ => (input, None),
    };
    let mut c = Command::new("ssh");
    c.arg("-G");
    if let Some(p) = port {
        c.args(["-p", p]);
    }
    let out = hidden(c.arg(name)).output().map_err(|_| "ssh is not installed (Settings > Optional features > OpenSSH Client)".to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().lines().next().unwrap_or("ssh could not read that host").to_string());
    }
    Ok(target_of(&String::from_utf8_lossy(&out.stdout)))
}

/// `user@hostname[!port]` from `ssh -G` output.
fn target_of(g: &str) -> String {
    let get = |k: &str| g.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(' ')).unwrap_or("").trim().to_string();
    let port = get("port");
    let port = if port.is_empty() || port == "22" { String::new() } else { format!("!{port}") };
    format!("{}@{}{port}", get("user"), get("hostname"))
}

/// ssh to `h` (`user@host!port`), quiet and never waiting on a question: with the session's
/// password if one was typed, else only keys and the agent (BatchMode). A new host's key is
/// accepted the first time, as VS Code asks you to.
pub fn ssh(h: &str) -> Command {
    let mut c = Command::new("ssh");
    c.args(["-T", "-o", "StrictHostKeyChecking=accept-new", "-o", "ConnectTimeout=15"]);
    let (host, port) = h.split_once('!').map_or((h, None), |(h, p)| (h, Some(p)));
    if let Some(p) = port {
        c.args(["-p", p]);
    }
    // A codespace goes through its ~/.ssh/config entry, for gh's key and changing host keys.
    let alias = codespace_in(h, &ssh_hosts()).map(|n| format!("codespace@ki-cs-{n}"));
    let host = alias.as_deref().unwrap_or(host);
    match (password(h), std::env::current_exe()) {
        (Some(pw), Ok(me)) => {
            // ponytail: the password sits in ssh's environment while it runs (readable by your
            // own processes); a pipe to KI would avoid that if it matters.
            c.env("SSH_ASKPASS", me).env("SSH_ASKPASS_REQUIRE", "force").env("KI_ASKPASS", pw);
            c.args(["-o", "NumberOfPasswordPrompts=1", "-o", "PreferredAuthentications=publickey,password,keyboard-interactive"]);
        }
        _ => {
            c.args(["-o", "BatchMode=yes"]);
        }
    }
    c.arg(host);
    hidden(&mut c);
    c
}

/// How logging in to a host went.
pub enum Login {
    Ok,
    /// No key got in: it wants a password (or the one typed was wrong).
    Password,
    Failed(String),
}

pub fn ssh_try(h: &str) -> Login {
    let out = match ssh(h).arg("echo ki-ok").stdin(std::process::Stdio::null()).output() {
        Ok(o) => o,
        Err(_) => return Login::Failed("ssh is not installed (Settings > Optional features > OpenSSH Client)".into()),
    };
    let err = String::from_utf8_lossy(&out.stderr);
    if String::from_utf8_lossy(&out.stdout).contains("ki-ok") {
        Login::Ok
    } else if err.contains("Permission denied") || err.contains("Too many authentication failures") {
        Login::Password
    } else {
        Login::Failed(err.trim().lines().last().unwrap_or("could not reach the host").to_string())
    }
}

/// Opens `h`'s files through SSHFS-Win and returns its home folder: `\\sshfs\h` logged in
/// with the session's password, else `\\sshfs.k\h` with the key at ~/.ssh/id_rsa.
pub fn ssh_mount(h: &str) -> Result<PathBuf, String> {
    let pw = password(h);
    let unc = if pw.is_some() { format!(r"\\sshfs\{h}") } else { format!(r"\\sshfs.k\{h}") };
    let user = h.split('@').next().filter(|u| !u.is_empty());
    add_connection(&unc, user, pw.as_deref())?;
    Ok(PathBuf::from(unc))
}

#[cfg(windows)]
fn add_connection(unc: &str, user: Option<&str>, pw: Option<&str>) -> Result<(), String> {
    use std::ptr::{null, null_mut};
    #[repr(C)]
    struct NetResource {
        scope: u32,
        kind: u32,
        display: u32,
        usage: u32,
        local: *mut u16,
        remote: *mut u16,
        comment: *mut u16,
        provider: *mut u16,
    }
    #[link(name = "mpr")]
    unsafe extern "system" {
        fn WNetAddConnection2W(r: *const NetResource, pw: *const u16, user: *const u16, flags: u32) -> u32;
    }
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let mut remote = wide(unc);
    let (pw, user) = (pw.map(wide), user.map(wide));
    let r = NetResource { scope: 0, kind: 1, display: 0, usage: 0, local: null_mut(), remote: remote.as_mut_ptr(), comment: null_mut(), provider: null_mut() };
    // SAFETY: every pointer is to a live, NUL-terminated UTF-16 buffer or null.
    let e = unsafe {
        WNetAddConnection2W(&r, pw.as_ref().map_or(null(), |p| p.as_ptr()), user.as_ref().map_or(null(), |u| u.as_ptr()), 0)
    };
    match e {
        // 85 and 1219: it is open already.
        0 | 85 | 1219 => Ok(()),
        86 | 1326 => Err("SSHFS-Win could not log in with that password".into()),
        67 => Err("SSHFS-Win could not open the host's files (is the host reachable, and the key at ~/.ssh/id_rsa?)".into()),
        e => Err(format!("SSHFS-Win could not open the host's files (error {e})")),
    }
}

#[cfg(not(windows))]
fn add_connection(_: &str, _: Option<&str>, _: Option<&str>) -> Result<(), String> {
    Err("Opening an SSH host's files needs SSHFS-Win, on Windows".into())
}

/// Keeps a typed `user@host` in ~/.ssh/config (`Host`, `HostName`, `User`, `Port`) so it is
/// listed next time, as VS Code does. Nothing if that name is there already.
pub fn ssh_save(h: &str) {
    let Some((user, rest)) = h.split_once('@') else { return };
    let (host, port) = rest.split_once('!').unwrap_or((rest, ""));
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    let dir = Path::new(&home).join(".ssh");
    let path = dir.join("config");
    let cfg = std::fs::read_to_string(&path).unwrap_or_default();
    // A `Host localhost` block would catch every local tunnel too.
    if matches!(host, "localhost" | "127.0.0.1" | "::1") || parse_ssh_hosts(&cfg).iter().any(|x| x == host) {
        return;
    }
    let mut add = format!("{}Host {host}\n  HostName {host}\n  User {user}\n", if cfg.is_empty() || cfg.ends_with('\n') { "" } else { "\n" });
    if !port.is_empty() {
        add += &format!("  Port {port}\n");
    }
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::OpenOptions::new().create(true).append(true).open(&path).and_then(|mut f| std::io::Write::write_all(&mut f, add.as_bytes()));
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

/// A codespace is reached like an SSH host: `gh codespace ssh --server-port` puts its SSH
/// server on a local port (fixed per codespace, so its ~/.ssh/config entry stays put), with
/// gh's own key. That ssh session waits on KI's pipe, so it ends when KI does and never keeps
/// a codespace awake by itself.
static FORWARDS: std::sync::Mutex<Vec<(String, std::process::Child)>> = std::sync::Mutex::new(vec![]);

const CODESPACE_HOST: &str = "codespace@ki-cs-";
/// SSHFS-Win's launcher does not run as you and never sees ~/.ssh/config, so a codespace's
/// files are mounted by address, with your ~/.ssh/id_rsa: `\\sshfs.kr\codespace@127.0.0.1!port`.
const CODESPACE_MOUNT: &str = "codespace@127.0.0.1!";

pub fn codespace_port(name: &str) -> u16 {
    // ponytail: a fixed port per name; if something else holds it, the forward fails.
    let h = name.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    40000 + (h % 10000) as u16
}

/// The codespace of a `\\sshfs.kr\codespace@ki-cs-<name>!port\…` folder.
pub fn codespace_of(root: &Path) -> Option<String> {
    codespace_in(&ssh_host(root)?, &ssh_hosts())
}

/// The codespace whose port `h` (`codespace@127.0.0.1!port`) is, from its `ki-cs-<name>` entry.
fn codespace_in(h: &str, hosts: &[String]) -> Option<String> {
    let port: u16 = h.strip_prefix(CODESPACE_MOUNT)?.parse().ok()?;
    hosts.iter().filter_map(|x| x.strip_prefix("ki-cs-")).find(|n| codespace_port(n) == port).map(str::to_string)
}

/// Makes sure codespace `name` answers on its local port (starting it if it was stopped),
/// and its ~/.ssh/config entry is there. Waits up to two minutes.
pub fn codespace_forward(name: &str) -> Result<u16, String> {
    let port = codespace_port(name);
    let up = || std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), std::time::Duration::from_millis(500)).is_ok();
    let mut all = FORWARDS.lock().unwrap();
    all.retain_mut(|(_, c)| matches!(c.try_wait(), Ok(None)));
    if !all.iter().any(|(n, _)| n == name) {
        let child = hidden(Command::new("gh").args(["codespace", "ssh", "-c", name, "--server-port", &port.to_string()]))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| "GitHub CLI (gh) is not installed: winget install GitHub.cli".to_string())?;
        all.push((name.to_string(), child));
    }
    drop(all);
    let alias = format!("ki-cs-{name}");
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    let config = Path::new(&home).join(".ssh").join("config");
    let cfg = std::fs::read_to_string(&config).unwrap_or_default();
    if !parse_ssh_hosts(&cfg).contains(&alias) {
        let block = format!(
            "{}# Added by KI: codespace {name}, forwarded by gh while KI has it open\nHost {alias}\n  HostName 127.0.0.1\n  User codespace\n  IdentityFile ~/.ssh/codespaces.auto\n  StrictHostKeyChecking no\n  UserKnownHostsFile /dev/null\n",
            if cfg.is_empty() || cfg.ends_with('\n') { "" } else { "\n" }
        );
        let _ = std::fs::create_dir_all(config.parent().unwrap_or(Path::new(".")));
        let _ = std::fs::OpenOptions::new().create(true).append(true).open(&config).and_then(|mut f| std::io::Write::write_all(&mut f, block.as_bytes()));
    }
    // gh opens the port before the codespace can take logins; wait for a real one.
    let h = format!("{CODESPACE_HOST}{name}!{port}");
    for _ in 0..240 {
        if up() && matches!(ssh_try(&h), Login::Ok) {
            return Ok(port);
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Err(format!("codespace {name} did not answer (gh codespace ssh -c {name} to see why)"))
}

/// Opens codespace `name`: its repository folder, `/workspaces/<repo>`, through SSHFS-Win.
pub fn codespace_open(name: &str) -> Result<PathBuf, String> {
    let repo = codespaces()?
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, d)| d.split(" · ").next().unwrap_or("").to_string())
        .unwrap_or_default();
    let port = codespace_forward(name)?;
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    let key = Path::new(&home).join(".ssh").join("id_rsa");
    if !key.exists() {
        let made = hidden(Command::new("ssh-keygen").args(["-q", "-t", "rsa", "-b", "4096", "-N", "", "-C", "ki", "-f"]).arg(&key)).status();
        if !made.is_ok_and(|s| s.success()) {
            return Err("Could not make ~/.ssh/id_rsa, which SSHFS-Win needs (ssh-keygen failed)".into());
        }
    }
    let public = std::fs::read_to_string(key.with_extension("pub")).map_err(|e| format!("Could not read ~/.ssh/id_rsa.pub: {e}"))?;
    let public = public.trim();
    let add = format!("grep -qxF '{public}' ~/.ssh/authorized_keys 2>/dev/null || {{ mkdir -p ~/.ssh && echo '{public}' >> ~/.ssh/authorized_keys; }}");
    let out = ssh(&format!("{CODESPACE_HOST}{name}!{port}")).arg(add).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("Could not add your key to codespace {name}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let unc = format!(r"\\sshfs.kr\{CODESPACE_MOUNT}{port}");
    add_connection(&unc, None, None)?;
    let dir = repo.rsplit('/').next().filter(|r| !r.is_empty()).unwrap_or("");
    let folder = PathBuf::from(format!(r"{unc}\workspaces\{dir}"));
    Ok(if folder.exists() { folder } else { PathBuf::from(format!(r"{unc}\workspaces")) })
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

/// A folder reopened in its dev container: the folder here (bind-mounted, so the files stay
/// these), and the container, its user and where the folder is inside it.
#[derive(Clone, Debug, PartialEq)]
pub struct Container {
    pub root: PathBuf,
    pub id: String,
    pub user: String,
    pub folder: String,
}

static CONTAINER: std::sync::RwLock<Option<Container>> = std::sync::RwLock::new(None);

/// The dev container `root` is open in, if it is.
pub fn container_of(root: &Path) -> Option<Container> {
    CONTAINER.read().unwrap().clone().filter(|c| c.root == root)
}

pub fn set_container(c: Option<Container>) {
    *CONTAINER.write().unwrap() = c;
}

/// The folders last left open in their dev container (one per line in the data folder's
/// `containers.txt`), to reopen them there.
fn containers_file() -> PathBuf {
    crate::settings::data_dir().join("containers.txt")
}

pub fn container_remembered(root: &Path) -> bool {
    let r = root.to_string_lossy();
    std::fs::read_to_string(containers_file()).unwrap_or_default().lines().any(|l| l == r)
}

pub fn remember_container(root: &Path, on: bool) {
    let r = root.to_string_lossy();
    let mut lines: Vec<String> = std::fs::read_to_string(containers_file()).unwrap_or_default().lines().filter(|l| *l != r).map(String::from).collect();
    if on {
        lines.push(r.into_owned());
    }
    let _ = std::fs::create_dir_all(crate::settings::data_dir());
    let _ = std::fs::write(containers_file(), lines.join("\n"));
}

/// Builds (the first time) and starts `root`'s dev container with the Dev Containers CLI.
pub fn container_up(root: &Path) -> Result<Container, String> {
    // devcontainer is an npm .cmd script, which only cmd runs.
    let mut c = Command::new(if cfg!(windows) { "cmd" } else { "devcontainer" });
    if cfg!(windows) {
        c.args(["/c", "devcontainer"]);
    }
    let out = hidden(c.args(["up", "--workspace-folder"]).arg(root)).output().map_err(|e| format!("devcontainer did not start: {e}"))?;
    container_from(root, &String::from_utf8_lossy(&out.stdout))
}

/// The container from `devcontainer up`'s last line, or why it failed.
fn container_from(root: &Path, out: &str) -> Result<Container, String> {
    let v: serde_json::Value = out
        .lines()
        .rev()
        .find_map(|l| serde_json::from_str(l.trim()).ok())
        .ok_or("devcontainer up failed (is Docker running?)")?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    if s("outcome") != "success" {
        let why = [s("message"), s("description")].into_iter().filter(|m| !m.is_empty()).collect::<Vec<_>>().join(": ");
        return Err(if why.is_empty() { "the dev container could not start".into() } else { why });
    }
    Ok(Container { root: root.to_path_buf(), id: s("containerId"), user: s("remoteUser"), folder: s("remoteWorkspaceFolder") })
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
        assert_eq!(target_of("user me\nhostname 10.0.0.2\nport 22\n"), "me@10.0.0.2");
        let port = codespace_port("fun-name-9x");
        assert!((40000..50000).contains(&port));
        let hosts = ["box".to_string(), "ki-cs-other".into(), "ki-cs-fun-name-9x".into()];
        let cs = ssh_host(Path::new(&format!(r"\\sshfs.kr\codespace@127.0.0.1!{port}\workspaces\ki"))).unwrap();
        assert_eq!(codespace_in(&cs, &hosts).as_deref(), Some("fun-name-9x"));
        assert_eq!(codespace_in("codespace@127.0.0.1!1", &hosts), None);
        assert_eq!(codespace_in("me@box!22", &hosts), None);
        let up = "[1 ms] Start: Run\n{\"outcome\":\"success\",\"containerId\":\"abc\",\"remoteUser\":\"node\",\"remoteWorkspaceFolder\":\"/workspaces/p\"}\n";
        let c = container_from(Path::new(r"D:\p"), up).unwrap();
        assert_eq!((c.id.as_str(), c.user.as_str(), c.folder.as_str()), ("abc", "node", "/workspaces/p"));
        let bad = "{\"outcome\":\"error\",\"message\":\"Command failed\",\"description\":\"no image\"}";
        assert_eq!(container_from(Path::new(r"D:\p"), bad).unwrap_err(), "Command failed: no image");
        assert_eq!(target_of("hostname box\nuser root\nport 2222\n"), "root@box!2222");
        assert_eq!(label(Path::new(r"\\sshfs\me@box!2222\x")).as_deref(), Some("SSH: me@box:2222"));
    }
}
