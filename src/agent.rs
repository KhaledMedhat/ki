//! The agent panel's engine. KI hosts no AI: it runs the coding agent the user already
//! has (Claude Code, Codex, Gemini CLI, Cursor, Qwen Code, Amp, OpenCode) in its headless
//! JSON mode, signed in with their own account, and turns the event stream into chat messages.

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Provider {
    Claude,
    Codex,
    Gemini,
    Cursor,
    Qwen,
    Amp,
    OpenCode,
}

pub const PROVIDERS: [Provider; 7] =
    [Provider::Claude, Provider::Codex, Provider::Gemini, Provider::Cursor, Provider::Qwen, Provider::Amp, Provider::OpenCode];

/// How much the agent may do without asking (headless runs cannot ask).
pub const MODES: [&str; 3] = ["Plan", "Edit files", "Full access"];

/// A model name is passed on the command line, so only plain names are let through.
fn plain(model: &str) -> bool {
    !model.is_empty() && model.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default()
}

/// Where agents land that KI's own PATH (from when it started) may not list yet: the
/// native installers' ~/.local/bin, npm's global folder and Node itself.
fn extra_dirs() -> Vec<PathBuf> {
    let mut d = vec![home().join(".local").join("bin")];
    if cfg!(windows) {
        d.extend(std::env::var_os("APPDATA").map(|a| Path::new(&a).join("npm")));
        d.extend(std::env::var_os("ProgramFiles").map(|a| Path::new(&a).join("nodejs")));
    }
    d
}

fn on_path(name: &str) -> bool {
    let exts: &[&str] = if cfg!(windows) { &["exe", "cmd"] } else { &[""] };
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain(extra_dirs())
        .any(|d| exts.iter().any(|e| d.join(name).with_extension(e).is_file()))
}

/// KI's PATH plus `extra_dirs`, for agents (and the `node` an npm shim runs) installed
/// after KI started.
pub fn path_env() -> std::ffi::OsString {
    let mut all: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    all.extend(extra_dirs());
    std::env::join_paths(all).unwrap_or_default()
}

fn has_env(k: &str) -> bool {
    std::env::var_os(k).is_some_and(|v| !v.is_empty())
}

impl Provider {
    /// Its key in settings.json.
    pub fn id(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Gemini => "gemini",
            Provider::Cursor => "cursor",
            Provider::Qwen => "qwen",
            Provider::Amp => "amp",
            Provider::OpenCode => "opencode",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::Claude => "Claude Code",
            Provider::Codex => "Codex",
            Provider::Gemini => "Gemini CLI",
            Provider::Cursor => "Cursor Agent",
            Provider::Qwen => "Qwen Code",
            Provider::Amp => "Amp",
            Provider::OpenCode => "OpenCode",
        }
    }

    /// Who makes it, for Settings.
    pub fn maker(self) -> &'static str {
        match self {
            Provider::Claude => "Anthropic",
            Provider::Codex => "OpenAI",
            Provider::Gemini => "Google",
            Provider::Cursor => "Cursor",
            Provider::Qwen => "Alibaba Qwen",
            Provider::Amp => "Sourcegraph",
            Provider::OpenCode => "SST, any model provider",
        }
    }

    fn exe(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Gemini => "gemini",
            Provider::Cursor => "cursor-agent",
            Provider::Qwen => "qwen",
            Provider::Amp => "amp",
            Provider::OpenCode => "opencode",
        }
    }

    /// How to get it: a command run in a terminal window. npm packages need Node.js; a
    /// machine without it gets Node first (winget on Windows), else is told where to find it.
    pub fn install(self) -> String {
        let npm = |pkg: &str| {
            if on_path("npm") {
                format!("npm install -g {pkg}")
            } else if cfg!(windows) {
                // A fresh PATH after winget, so this same window finds npm.
                format!(
                    "winget install -e --id OpenJS.NodeJS.LTS --accept-source-agreements --accept-package-agreements; \
                     $env:Path = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User'); \
                     npm install -g {pkg}"
                )
            } else {
                format!("echo 'Install Node.js first (https://nodejs.org), then: npm install -g {pkg}'")
            }
        };
        match self {
            // Anthropic's own installer: no Node needed.
            Provider::Claude if cfg!(windows) => "irm https://claude.ai/install.ps1 | iex".into(),
            Provider::Claude => "curl -fsSL https://claude.ai/install.sh | bash".into(),
            Provider::Codex => npm("@openai/codex"),
            Provider::Gemini => npm("@google/gemini-cli"),
            Provider::Cursor if cfg!(windows) => "irm 'https://cursor.com/install?win32=true' | iex".into(),
            Provider::Cursor => "curl https://cursor.com/install -fsS | bash".into(),
            Provider::Qwen => npm("@qwen-code/qwen-code"),
            Provider::Amp => npm("@sourcegraph/amp"),
            Provider::OpenCode => npm("opencode-ai"),
        }
    }

    /// What signs the user in, run in a terminal window (the agent's own sign-in page).
    pub fn login(self) -> &'static str {
        match self {
            Provider::Claude => "claude /login",
            Provider::Codex => "codex login",
            Provider::Gemini => "gemini",
            Provider::Cursor => "cursor-agent login",
            Provider::Qwen => "qwen",
            Provider::Amp => "amp login",
            Provider::OpenCode => "opencode auth login",
        }
    }

    /// Signs out, where the agent has a command for it.
    pub fn logout(self) -> Option<&'static str> {
        match self {
            Provider::Claude => Some("claude /logout"),
            Provider::Codex => Some("codex logout"),
            Provider::Cursor => Some("cursor-agent logout"),
            Provider::Amp => Some("amp logout"),
            Provider::OpenCode => Some("opencode auth logout"),
            Provider::Gemini | Provider::Qwen => None,
        }
    }

    /// Whether it has an account to use: the file its sign-in leaves, or its API key.
    // ponytail: checks the files each agent writes today; `agents.<id>.ok` (a turn that
    // worked) covers agents that keep their sign-in somewhere else.
    pub fn signed_in(self) -> bool {
        let h = home();
        let file = |p: &[&str]| p.iter().fold(h.clone(), |a, b| a.join(b)).is_file();
        let data = |p: &str| {
            std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| h.join(".local").join("share")).join(p).is_file()
        };
        match self {
            Provider::Claude => file(&[".claude", ".credentials.json"]) || has_env("ANTHROPIC_API_KEY"),
            Provider::Codex => file(&[".codex", "auth.json"]) || has_env("OPENAI_API_KEY"),
            Provider::Gemini => file(&[".gemini", "oauth_creds.json"]) || has_env("GEMINI_API_KEY") || has_env("GOOGLE_API_KEY"),
            Provider::Cursor => std::fs::read_to_string(h.join(".cursor").join("cli-config.json")).is_ok_and(|t| t.contains("authInfo")) || has_env("CURSOR_API_KEY"),
            Provider::Qwen => file(&[".qwen", "oauth_creds.json"]) || has_env("DASHSCOPE_API_KEY"),
            Provider::Amp => data("amp/secrets.json") || has_env("AMP_API_KEY"),
            Provider::OpenCode => data("opencode/auth.json"),
        }
    }

    /// The models to offer: (label, name passed with --model; empty for the agent's own default).
    pub fn models(self) -> Vec<(String, String)> {
        let mut v = vec![("Default".to_string(), String::new())];
        let named = |v: &mut Vec<(String, String)>, list: &[(&str, &str)]| {
            v.extend(list.iter().map(|(l, n)| (l.to_string(), n.to_string())));
        };
        match self {
            Provider::Claude => named(&mut v, &[("Fable", "fable"), ("Opus", "opus"), ("Sonnet", "sonnet"), ("Haiku", "haiku")]),
            // Codex keeps the list its account may use in ~/.codex/models_cache.json.
            Provider::Codex => {
                let json: Value = std::fs::read_to_string(home().join(".codex").join("models_cache.json"))
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
                    .unwrap_or(Value::Null);
                for m in json["models"].as_array().into_iter().flatten() {
                    let (Some(slug), "list") = (m["slug"].as_str(), m["visibility"].as_str().unwrap_or("")) else {
                        continue;
                    };
                    if plain(slug) {
                        let label = m["display_name"].as_str().unwrap_or(slug).to_string();
                        v.push((label, slug.into()));
                    }
                }
            }
            Provider::Gemini => named(&mut v, &[("Gemini 2.5 Pro", "gemini-2.5-pro"), ("Gemini 2.5 Flash", "gemini-2.5-flash")]),
            Provider::Cursor => named(&mut v, &[("GPT-5", "gpt-5"), ("Sonnet 4.5", "sonnet-4.5"), ("Opus 4.1", "opus-4.1")]),
            Provider::Qwen | Provider::Amp | Provider::OpenCode => {}
        }
        v
    }

    /// The installed program: a real .exe is run directly, an npm shim through cmd.
    pub fn find(self) -> Option<PathBuf> {
        let name = self.exe();
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        dirs.extend(extra_dirs());
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = Path::new(&local);
            // The Codex desktop app keeps its own codex.exe, one folder per version.
            let bin = local.join("OpenAI").join("Codex").join("bin");
            dirs.extend(std::fs::read_dir(bin).into_iter().flatten().flatten().map(|e| e.path()));
            dirs.push(local.join("cursor-agent"));
        }
        let exts: &[&str] = if cfg!(windows) { &["exe", "cmd"] } else { &[""] };
        dirs.iter().find_map(|d| {
            exts.iter()
                .map(|e| d.join(name).with_extension(e))
                .find(|p| p.is_file())
        })
    }

    /// Arguments for one turn. The prompt goes in on stdin, so it is never parsed by a shell.
    /// `images` are files the user attached, for agents that take them as arguments.
    fn args(self, mode: usize, session: Option<&str>, model: &str, images: &[PathBuf]) -> Vec<String> {
        let mut a: Vec<String> = vec![];
        let model = plain(model).then_some(model);
        let mut add = |xs: &[&str]| a.extend(xs.iter().map(|x| x.to_string()));
        match self {
            Provider::Claude => {
                add(&["-p", "--output-format", "stream-json", "--verbose", "--permission-mode"]);
                add(&[["plan", "acceptEdits", "bypassPermissions"][mode]]);
                if let Some(m) = model {
                    add(&["--model", m]);
                }
                if let Some(s) = session {
                    add(&["--resume", s]);
                }
            }
            Provider::Codex => {
                add(&["exec", "--json", "--skip-git-repo-check", "--sandbox"]);
                add(&[["read-only", "workspace-write", "danger-full-access"][mode]]);
                if let Some(m) = model {
                    add(&["-m", m]);
                }
                for i in images {
                    a.push("-i".into());
                    a.push(i.to_string_lossy().into_owned());
                }
                if let Some(s) = session {
                    a.extend(["resume".into(), s.into()]);
                }
                a.push("-".into()); // read the prompt from stdin
            }
            // Gemini CLI and its fork Qwen Code read a piped prompt and stream JSON.
            Provider::Gemini | Provider::Qwen => {
                add(&["--output-format", "stream-json", "--approval-mode", ["default", "auto_edit", "yolo"][mode]]);
                if let Some(m) = model {
                    add(&["-m", m]);
                }
                if let Some(s) = session {
                    add(&["--resume", s]);
                }
            }
            Provider::Cursor => {
                add(&["-p", "--output-format", "stream-json"]);
                if mode > 0 {
                    add(&["--force"]);
                }
                if let Some(m) = model {
                    add(&["--model", m]);
                }
                if let Some(s) = session {
                    add(&["--resume", s]);
                }
            }
            Provider::Amp => {
                add(&["-x", "--stream-json"]);
                if mode == 2 {
                    add(&["--dangerously-allow-all"]);
                }
                if let Some(s) = session {
                    // amp continues a thread with `threads continue <id>`
                    a.splice(0..0, ["threads".to_string(), "continue".into(), s.into()]);
                }
            }
            Provider::OpenCode => {
                add(&["run", "--format", "json"]);
                if let Some(m) = model {
                    add(&["-m", m]);
                }
                if let Some(s) = session {
                    add(&["--session", s]);
                }
            }
        }
        a
    }

    /// How attached images reach the agent: Codex takes them as arguments; Gemini and Qwen
    /// read `@path`; the rest are told where the files are and open them with their own tools.
    fn image_note(self, images: &[PathBuf]) -> String {
        if images.is_empty() || self == Provider::Codex {
            return String::new();
        }
        let list: Vec<String> = images.iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
        match self {
            Provider::Gemini | Provider::Qwen => format!("\n\n{}", list.iter().map(|p| format!("@{p}")).collect::<Vec<_>>().join(" ")),
            _ => format!("\n\nI attached these images; look at them: {}", list.join(", ")),
        }
    }
}

/// What happened during a turn.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The conversation id, to continue it next turn.
    Session(String),
    Text(String),
    /// More of the text being written (agents that stream it in pieces).
    Delta(String),
    /// A tool call: its name and the gist (a file, a command).
    Tool(String, String),
    /// A file the agent wrote.
    File(String),
    /// The turn ended; with an error message if it failed.
    Done(Option<String>),
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

/// The gist of a tool call's input: the file, command, pattern or address it works on.
fn gist(i: &Value) -> String {
    ["file_path", "path", "absolute_path", "filePath", "command", "pattern", "url", "query", "description"]
        .iter()
        .map(|k| s(&i[*k]))
        .find(|x| !x.is_empty())
        .unwrap_or_default()
}

fn writes(tool: &str) -> bool {
    matches!(tool, "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "write_file" | "replace" | "edit" | "write" | "edit_file" | "editToolCall" | "writeToolCall")
}

/// Events in one line of the stream-json the Claude family speaks (Claude Code, Cursor
/// Agent, Amp) and of Gemini CLI / Qwen Code's, and of OpenCode's `--format json`.
pub fn parse_claude(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let mut out = vec![];
    let tool = |out: &mut Vec<Event>, name: String, input: &Value| {
        let g = gist(input);
        if writes(&name) {
            out.push(Event::File(g.clone()));
        }
        out.push(Event::Tool(name, g));
    };
    match v["type"].as_str() {
        Some("system") if v["subtype"] == "init" => out.push(Event::Session(s(&v["session_id"]))),
        Some("init") => out.push(Event::Session(s(&v["session_id"]))),
        Some("assistant") => {
            for c in v["message"]["content"].as_array().into_iter().flatten() {
                match c["type"].as_str() {
                    Some("text") => out.push(Event::Text(s(&c["text"]))),
                    Some("tool_use") => tool(&mut out, s(&c["name"]), &c["input"]),
                    _ => {}
                }
            }
        }
        // Gemini: {"type":"message","role":"assistant","content":"…","delta":true}
        Some("message") if v["role"] == "assistant" => {
            let t = s(&v["content"]);
            out.push(if v["delta"].as_bool().unwrap_or(false) { Event::Delta(t) } else { Event::Text(t) });
        }
        // Gemini: {"type":"tool_use","tool_name":"…","parameters":{…}}
        Some("tool_use") if v["tool_name"].is_string() => tool(&mut out, s(&v["tool_name"]), &v["parameters"]),
        // Cursor: {"type":"tool_call","subtype":"started","tool_call":{"readToolCall":{"args":{…}}}}
        Some("tool_call") if v["subtype"] == "started" => {
            if let Some((name, call)) = v["tool_call"].as_object().and_then(|o| o.iter().next()) {
                tool(&mut out, name.clone(), &call["args"]);
            }
        }
        // OpenCode: {"type":"text","sessionID":"…","part":{"text":"…"}}
        Some("text") if v["part"].is_object() => {
            out.push(Event::Session(s(&v["sessionID"])));
            out.push(Event::Text(s(&v["part"]["text"])));
        }
        Some("tool_use") if v["part"].is_object() => {
            out.push(Event::Session(s(&v["sessionID"])));
            tool(&mut out, s(&v["part"]["tool"]), &v["part"]["state"]["input"]);
        }
        Some("result") => {
            let failed = v["is_error"].as_bool().unwrap_or(false) || v["status"] == "error";
            let msg = [s(&v["result"]), s(&v["error"]["message"]), s(&v["error"])].into_iter().find(|m| !m.is_empty());
            out.push(Event::Done(failed.then(|| msg.unwrap_or_else(|| "The agent stopped".into()))));
        }
        Some("error") => {
            let msg = [s(&v["message"]), s(&v["error"]["message"]), s(&v["error"]["data"]["message"])].into_iter().find(|m| !m.is_empty());
            out.push(Event::Done(Some(msg.unwrap_or_else(|| "The agent stopped".into()))));
        }
        _ => {}
    }
    out.retain(|e| !matches!(e, Event::Session(x) if x.is_empty()));
    out
}

/// Events in one line of `codex exec --json`.
// ponytail: written from Codex's documented event shapes; Codex was not installed to check.
pub fn parse_codex(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let mut out = vec![];
    let item = &v["item"];
    match v["type"].as_str() {
        Some("thread.started") => out.push(Event::Session(s(&v["thread_id"]))),
        Some("item.started") if item["type"] == "command_execution" => {
            out.push(Event::Tool("Run".into(), s(&item["command"])))
        }
        Some("item.completed") => match item["type"].as_str() {
            Some("agent_message") => out.push(Event::Text(s(&item["text"]))),
            Some("file_change") => {
                for c in item["changes"].as_array().into_iter().flatten() {
                    out.push(Event::File(s(&c["path"])));
                    out.push(Event::Tool("Edit".into(), s(&c["path"])));
                }
            }
            _ => {}
        },
        Some("turn.completed") => out.push(Event::Done(None)),
        Some("turn.failed") => out.push(Event::Done(Some(s(&v["error"]["message"])))),
        Some("error") => out.push(Event::Done(Some(s(&v["message"])))),
        _ => {}
    }
    out
}

/// A turn in progress: the agent's process and its events as they come.
pub struct Run {
    child: Child,
    pub events: Receiver<Event>,
}

impl Run {
    pub fn stop(&mut self) {
        let _ = self.child.kill();
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Starts one turn of `p` in `root` with `prompt` (and attached `images`), continuing
/// `session` if given.
pub fn start(p: Provider, exe: &Path, root: &Path, mode: usize, session: Option<&str>, model: &str, prompt: &str, images: &[PathBuf]) -> Result<Run, String> {
    let args = p.args(mode, session, model, images);
    let prompt = format!("{prompt}{}", p.image_note(images));
    let mut c = if exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd")) {
        // npm installs a .cmd shim; cmd finds it by name. Every argument is fixed text.
        let mut c = Command::new("cmd");
        c.args(["/d", "/s", "/c", p.exe()]).args(&args);
        c
    } else {
        let mut c = Command::new(exe);
        c.args(&args);
        c
    };
    c.current_dir(root)
        .env("PATH", path_env())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    let mut child = c.spawn().map_err(|e| format!("Could not start {}: {e}", p.name()))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(prompt.as_bytes());
    } // dropped here: end of input
    let (tx, rx) = channel();
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let parse = match p {
        Provider::Codex => parse_codex,
        _ => parse_claude,
    };
    std::thread::spawn(move || {
        let mut done = false;
        let mut any = false;
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            for e in parse(&line) {
                done |= matches!(e, Event::Done(_));
                any = true;
                if tx.send(e).is_err() {
                    return;
                }
            }
        }
        if !done {
            // It ended without saying how: stderr usually says why (not signed in, etc.).
            let mut msg = String::new();
            for l in BufReader::new(err).lines().map_while(Result::ok) {
                msg.push_str(&l);
                msg.push('\n');
            }
            let msg = msg.trim();
            // Agents that only stop talking at the end (OpenCode) finish quietly.
            if any && msg.is_empty() {
                let _ = tx.send(Event::Done(None));
                return;
            }
            let _ = tx.send(Event::Done(Some(if msg.is_empty() {
                "The agent stopped".into()
            } else {
                msg.chars().take(600).collect()
            })));
        }
    });
    Ok(Run { child, events: rx })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_stream_becomes_events() {
        let lines = [
            r#"{"type":"system","subtype":"init","session_id":"abc","tools":[]}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Looking."},{"type":"tool_use","name":"Edit","input":{"file_path":"src/a.rs","old_string":"x"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Done."}"#,
            "not json",
        ];
        let ev: Vec<Event> = lines.iter().flat_map(|l| parse_claude(l)).collect();
        assert_eq!(
            ev,
            vec![
                Event::Session("abc".into()),
                Event::Text("Looking.".into()),
                Event::File("src/a.rs".into()),
                Event::Tool("Edit".into(), "src/a.rs".into()),
                Event::Tool("Bash".into(), "cargo test".into()),
                Event::Done(None),
            ]
        );
        assert_eq!(
            parse_claude(r#"{"type":"result","is_error":true,"result":"Invalid API key"}"#),
            vec![Event::Done(Some("Invalid API key".into()))]
        );
    }

    #[test]
    fn other_agents_streams_become_events() {
        // Gemini CLI / Qwen Code
        let g = [
            r#"{"type":"init","session_id":"g1","model":"gemini-2.5-pro"}"#,
            r#"{"type":"message","role":"user","content":"hi"}"#,
            r#"{"type":"message","role":"assistant","content":"Hel","delta":true}"#,
            r#"{"type":"tool_use","tool_name":"write_file","tool_id":"t","parameters":{"file_path":"a.ts"}}"#,
            r#"{"type":"result","status":"success","stats":{}}"#,
        ];
        let ev: Vec<Event> = g.iter().flat_map(|l| parse_claude(l)).collect();
        assert_eq!(
            ev,
            vec![
                Event::Session("g1".into()),
                Event::Delta("Hel".into()),
                Event::File("a.ts".into()),
                Event::Tool("write_file".into(), "a.ts".into()),
                Event::Done(None),
            ]
        );
        assert_eq!(
            parse_claude(r#"{"type":"result","status":"error","error":{"message":"quota"}}"#),
            vec![Event::Done(Some("quota".into()))]
        );
        // Cursor Agent
        assert_eq!(
            parse_claude(r#"{"type":"tool_call","subtype":"started","tool_call":{"editToolCall":{"args":{"path":"b.rs"}}}}"#),
            vec![Event::File("b.rs".into()), Event::Tool("editToolCall".into(), "b.rs".into())]
        );
        // OpenCode
        assert_eq!(
            parse_claude(r#"{"type":"text","sessionID":"o1","part":{"text":"Done."}}"#),
            vec![Event::Session("o1".into()), Event::Text("Done.".into())]
        );
    }

    #[test]
    fn codex_stream_becomes_events() {
        let lines = [
            r#"{"type":"thread.started","thread_id":"t1"}"#,
            r#"{"type":"item.started","item":{"id":"1","type":"command_execution","command":"ls","status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"2","type":"file_change","changes":[{"path":"a.py","kind":"update"}]}}"#,
            r#"{"type":"item.completed","item":{"id":"3","type":"agent_message","text":"Fixed."}}"#,
            r#"{"type":"turn.completed","usage":{}}"#,
        ];
        let ev: Vec<Event> = lines.iter().flat_map(|l| parse_codex(l)).collect();
        assert_eq!(
            ev,
            vec![
                Event::Session("t1".into()),
                Event::Tool("Run".into(), "ls".into()),
                Event::File("a.py".into()),
                Event::Tool("Edit".into(), "a.py".into()),
                Event::Text("Fixed.".into()),
                Event::Done(None),
            ]
        );
    }

    #[test]
    fn prompts_never_reach_the_command_line() {
        let a = Provider::Claude.args(1, Some("s1"), "opus", &[]);
        assert!(a.contains(&"acceptEdits".to_string()) && a.ends_with(&["--resume".into(), "s1".into()]));
        assert!(a.windows(2).any(|w| w == ["--model", "opus"]));
        let c = Provider::Codex.args(0, None, "x & del *", &[PathBuf::from("a.png")]);
        assert!(c.windows(2).any(|w| w == ["-i", "a.png"]));
        for p in PROVIDERS {
            assert!(!p.args(2, Some("s"), "m", &[]).is_empty(), "{}", p.name());
        }
        assert_eq!(c.last().unwrap(), "-");
        assert!(c.contains(&"read-only".to_string()));
        assert!(!c.iter().any(|x| x.contains('&')), "odd model names are dropped");
    }

    /// Talks to the real Claude Code once (uses the signed-in account). Run by hand.
    #[test]
    #[ignore]
    fn zz_live_claude() {
        let exe = Provider::Claude.find().expect("claude installed");
        let run = start(Provider::Claude, &exe, &std::env::temp_dir(), 0, None, "", "Reply with just the word pong.", &[]).unwrap();
        let ev: Vec<Event> = run.events.iter().collect();
        eprintln!("{ev:?}");
        assert!(matches!(ev.first(), Some(Event::Session(_))));
        assert!(ev.iter().any(|e| matches!(e, Event::Text(t) if t.to_lowercase().contains("pong"))));
        assert_eq!(ev.last(), Some(&Event::Done(None)));
    }

    #[test]
    #[ignore]
    fn zz_live_codex() {
        let exe = Provider::Codex.find().expect("codex installed");
        let run = start(Provider::Codex, &exe, &std::env::temp_dir(), 0, None, "", "Reply with just the word pong.", &[]).unwrap();
        let ev: Vec<Event> = run.events.iter().collect();
        eprintln!("{ev:?}");
        assert!(ev.iter().any(|e| matches!(e, Event::Session(_))));
        assert!(ev.iter().any(|e| matches!(e, Event::Text(t) if t.to_lowercase().contains("pong"))));
        assert_eq!(ev.last(), Some(&Event::Done(None)));
    }
}
