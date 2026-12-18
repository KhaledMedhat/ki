//! The agent panel's engine. KI hosts no AI: it runs the coding agent the user already
//! has (Claude Code, Codex, Antigravity, Gemini CLI, Cursor, Qwen Code, Amp, OpenCode) in its headless
//! JSON mode, signed in with their own account, and turns the event stream into chat messages.

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Provider {
    Claude,
    Codex,
    Antigravity,
    Gemini,
    Cursor,
    Qwen,
    Amp,
    OpenCode,
}

pub const PROVIDERS: [Provider; 8] =
    [Provider::Claude, Provider::Codex, Provider::Antigravity, Provider::Gemini, Provider::Cursor, Provider::Qwen, Provider::Amp, Provider::OpenCode];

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
        d.extend(std::env::var_os("LOCALAPPDATA").map(|a| Path::new(&a).join("agy").join("bin")));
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
            Provider::Antigravity => "antigravity",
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
            Provider::Antigravity => "Antigravity",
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
            Provider::Antigravity => "Google, works with a free account",
            // Google ended free and personal accounts here in June 2026.
            Provider::Gemini => "Google, needs a Gemini API key",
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
            Provider::Antigravity => "agy",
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
            Provider::Antigravity if cfg!(windows) => "irm https://antigravity.google/cli/install.ps1 | iex".into(),
            Provider::Antigravity => "curl -fsSL https://antigravity.google/cli/install.sh | bash".into(),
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
            Provider::Antigravity => "agy login",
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
            Provider::Antigravity => Some("agy logout"),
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
            Provider::Antigravity => agy_state().0,
            // Its sign-in page leaves the key in the system's keyring and the choice here.
            Provider::Gemini => std::fs::read_to_string(h.join(".gemini").join("settings.json")).is_ok_and(|t| t.contains("selectedType")) || has_env("GEMINI_API_KEY") || has_env("GOOGLE_API_KEY"),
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
            Provider::Antigravity => v.extend(agy_state().1),
            Provider::Gemini => named(&mut v, &[("Gemini 3.1 Pro", "gemini-3.1-pro-preview"), ("Gemini 3 Flash", "gemini-3-flash-preview"), ("Gemini 2.5 Pro", "gemini-2.5-pro"), ("Gemini 2.5 Flash", "gemini-2.5-flash")]),
            Provider::Cursor => named(&mut v, &[("GPT-5", "gpt-5"), ("Sonnet 4.5", "sonnet-4.5"), ("Opus 4.1", "opus-4.1")]),
            Provider::Qwen | Provider::Amp | Provider::OpenCode => {}
        }
        v
    }

    /// A model's name to show. Read for every frame, so nothing here opens a file.
    pub fn label(self, model: &str) -> String {
        let known = if self == Provider::Antigravity { agy_state().1 } else { vec![] };
        match model {
            "" => "Default".into(),
            m if m.chars().all(|c| c.is_ascii_lowercase()) => m[..1].to_ascii_uppercase() + &m[1..],
            m => known.into_iter().find(|k| k.1 == m).map_or(m.into(), |k| k.0),
        }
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
                add(&["-p", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--permission-mode"]);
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
            // No -p: it would take the next argument as the prompt.
            Provider::Antigravity => {
                add(&["--input-format", "stream-json", "--output-format", "stream-json"]);
                add([&["--mode", "plan"][..], &["--mode", "accept-edits"], &["--dangerously-skip-permissions"]][mode]);
                if let Some(m) = model {
                    add(&["--model", m]);
                }
                if let Some(s) = session {
                    add(&["--conversation", s]);
                }
            }
            // Gemini CLI and its fork Qwen Code read a piped prompt and stream JSON.
            Provider::Gemini | Provider::Qwen => {
                add(&["--output-format", "stream-json", "--approval-mode"]);
                add(&[["plan", if self == Provider::Qwen { "auto-edit" } else { "auto_edit" }, "yolo"][mode]]);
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

/// Antigravity's account and models, asked of `agy` itself as it keeps its sign-in in the
/// system's keyring. Answers with what is known and looks again in the background.
fn agy_state() -> (bool, Vec<(String, String)>) {
    type State = (Option<Instant>, bool, Vec<(String, String)>);
    static STATE: Mutex<State> = Mutex::new((None, false, vec![]));
    let mut st = STATE.lock().unwrap();
    let stale = st.0.is_none_or(|t| t.elapsed() > Duration::from_secs(if st.1 { 60 } else { 5 }));
    if stale && let Some(exe) = Provider::Antigravity.find() {
        st.0 = Some(Instant::now());
        std::thread::spawn(move || {
            let ask = |args: &[&str]| {
                let mut c = Command::new(&exe);
                c.args(args).stdin(Stdio::null());
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    c.creation_flags(0x0800_0000);
                }
                c.output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            };
            let signed = ask(&["login", "--status"]).is_some();
            let models = if signed { agy_models(&ask(&["models"]).unwrap_or_default()) } else { vec![] };
            *STATE.lock().unwrap() = (Some(Instant::now()), signed, models);
        });
    }
    (st.1, st.2.clone())
}

/// `agy models`: a name for --model, a tab, then its label, a line each.
fn agy_models(out: &str) -> Vec<(String, String)> {
    out.lines()
        .filter_map(|l| l.trim().split_once('\t'))
        .filter(|(slug, _)| plain(slug))
        .map(|(slug, label)| (label.trim().to_string(), slug.to_string()))
        .collect()
}

/// One tool call: what it worked on and what came of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Step {
    pub id: String,
    pub name: String,
    /// The gist of its input (a file, a command).
    pub gist: String,
    /// Its output, or the lines it changed (each starting with +, - or a space).
    pub body: String,
    pub adds: u32,
    pub dels: u32,
    pub failed: bool,
}

/// How much of one of the plan's limits is used: (name, percent, when it resets in unix seconds).
pub type Limit = (String, u32, u64);

/// What happened during a turn.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The conversation id, to continue it next turn.
    Session(String),
    Text(String),
    /// More of the text being written (agents that stream it in pieces).
    Delta(String),
    /// A tool call starting.
    Tool(Step),
    /// What came of the tool call with this id (name and gist are empty).
    Output(Step),
    /// The model answering.
    Model(String),
    /// Tokens the conversation takes of the model's context, and that context's size;
    /// 0 for the one not reported.
    Context(u64, u64),
    Limits(Vec<Limit>),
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
    ["file_path", "absolute_path", "filePath", "command", "pattern", "url", "query", "path", "description", "CommandLine", "Path", "TargetFile", "AbsolutePath", "Pattern", "Query", "SearchPath", "DirectoryPath", "Url"]
        .iter()
        .map(|k| s(&i[*k]))
        .find(|x| !x.is_empty())
        .unwrap_or_default()
}

fn writes(tool: &str) -> bool {
    matches!(tool, "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "write_file" | "replace" | "edit" | "write" | "edit_file" | "write_to_file" | "replace_file_content" | "multi_replace_file_content" | "editToolCall" | "writeToolCall")
}

/// Keeps a tool's output to a size worth showing.
fn short(t: &str) -> String {
    match t.char_indices().nth(8000) {
        Some((i, _)) => format!("{}\n…", &t[..i]),
        None => t.trim_end().to_string(),
    }
}

/// A tool result's text: a string, or a list of {text} parts.
fn result_text(v: &Value) -> String {
    match v.as_array() {
        Some(parts) => parts.iter().map(|p| s(&p["text"])).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n"),
        None => s(v),
    }
}

/// What an edit changed, from Claude Code's `structuredPatch`; a new file is all added lines.
fn patch(r: &Value) -> Option<(String, u32, u32)> {
    let mut lines: Vec<String> = vec![];
    for (i, h) in r["structuredPatch"].as_array()?.iter().enumerate() {
        if i > 0 {
            lines.push(" …".into());
        }
        lines.extend(h["lines"].as_array().into_iter().flatten().map(s));
    }
    if lines.is_empty() && r["type"] == "create" {
        lines.extend(r["content"].as_str()?.lines().map(|l| format!("+{l}")));
    }
    let n = |c: char| lines.iter().filter(|l| l.starts_with(c)).count() as u32;
    (!lines.is_empty()).then(|| (short(&lines.join("\n")), n('+'), n('-')))
}

/// The tokens one request held: what went in, cached or not, and what came out.
fn tokens(u: &Value) -> u64 {
    ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens", "output_tokens"]
        .iter()
        .filter_map(|k| u[*k].as_u64())
        .sum()
}

/// Events in one line of the stream-json the Claude family speaks (Claude Code, Cursor
/// Agent, Amp) and of Gemini CLI / Qwen Code's, and of OpenCode's `--format json`.
pub fn parse_claude(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let mut out = vec![];
    let tool = |out: &mut Vec<Event>, id: String, name: String, input: &Value| {
        let gist = gist(input);
        if writes(&name) {
            out.push(Event::File(gist.clone()));
        }
        out.push(Event::Tool(Step { id, name, gist, ..Default::default() }));
    };
    // A helper agent's own talk is not the answer; its tool calls still show.
    let helper = v["parent_tool_use_id"].is_string();
    match v["type"].as_str() {
        Some("system") if v["subtype"] != "init" => {}
        Some("system" | "init") => {
            out.push(Event::Session(s(&v["session_id"])));
            out.push(Event::Model(s(&v["model"])));
        }
        Some("stream_event") if !helper => {
            if v["event"]["delta"]["type"] == "text_delta" {
                out.push(Event::Delta(s(&v["event"]["delta"]["text"])));
            }
        }
        Some("rate_limit_event") => {
            let w = &v["rate_limit_info"]["unifiedWindows"];
            let l = [("5-hour limit", "five_hour"), ("Weekly limit", "seven_day")]
                .iter()
                .filter_map(|(name, k)| {
                    let used = w[*k]["utilization"].as_f64()?;
                    Some((name.to_string(), (used * 100.).round() as u32, w[*k]["resetsAt"].as_u64().unwrap_or(0)))
                })
                .collect::<Vec<_>>();
            if !l.is_empty() {
                out.push(Event::Limits(l));
            }
        }
        Some("assistant") => {
            for c in v["message"]["content"].as_array().into_iter().flatten() {
                match c["type"].as_str() {
                    Some("text") if !helper => out.push(Event::Text(s(&c["text"]))),
                    Some("tool_use") => tool(&mut out, s(&c["id"]), s(&c["name"]), &c["input"]),
                    _ => {}
                }
            }
            let used = tokens(&v["message"]["usage"]);
            if used > 0 && !helper {
                out.push(Event::Context(used, 0));
            }
        }
        Some("user") => {
            for c in v["message"]["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "tool_result") {
                let failed = c["is_error"].as_bool().unwrap_or(false);
                let (body, adds, dels) = patch(&v["tool_use_result"]).unwrap_or_else(|| (short(&result_text(&c["content"])), 0, 0));
                out.push(Event::Output(Step { id: s(&c["tool_use_id"]), body, adds, dels, failed, ..Default::default() }));
            }
        }
        // Gemini: {"type":"message","role":"assistant","content":"…","delta":true}
        Some("message") if v["role"] == "assistant" => {
            let t = s(&v["content"]);
            out.push(if v["delta"].as_bool().unwrap_or(false) { Event::Delta(t) } else { Event::Text(t) });
        }
        // Gemini: {"type":"tool_use","tool_name":"…","parameters":{…}}
        Some("tool_use") if v["tool_name"].is_string() => tool(&mut out, s(&v["tool_id"]), s(&v["tool_name"]), &v["parameters"]),
        Some("tool_result") if v["tool_id"].is_string() => {
            let body = [s(&v["output"]), s(&v["error"]["message"])].into_iter().find(|b| !b.is_empty()).unwrap_or_default();
            out.push(Event::Output(Step { id: s(&v["tool_id"]), body: short(&body), failed: v["status"] == "error", ..Default::default() }));
        }
        // Cursor: {"type":"tool_call","subtype":"started","tool_call":{"readToolCall":{"args":{…}}}}
        Some("tool_call") if v["subtype"] == "started" => {
            if let Some((name, call)) = v["tool_call"].as_object().and_then(|o| o.iter().next()) {
                tool(&mut out, s(&v["call_id"]), name.clone(), &call["args"]);
            }
        }
        // OpenCode: {"type":"text","sessionID":"…","part":{"text":"…"}}
        Some("text") if v["part"].is_object() => {
            out.push(Event::Session(s(&v["sessionID"])));
            out.push(Event::Text(s(&v["part"]["text"])));
        }
        Some("tool_use") if v["part"].is_object() => {
            out.push(Event::Session(s(&v["sessionID"])));
            let (id, state) = (s(&v["part"]["callID"]), &v["part"]["state"]);
            tool(&mut out, id.clone(), s(&v["part"]["tool"]), &state["input"]);
            // OpenCode reports a call once it is over, its output included.
            out.push(Event::Output(Step { id, body: short(&s(&state["output"])), failed: state["status"] == "error", ..Default::default() }));
        }
        Some("result") => {
            // The window of the model that did the talking, not of a small helper model.
            let window = v["modelUsage"].as_object().into_iter().flatten().max_by_key(|(_, m)| m["cacheReadInputTokens"].as_u64()).and_then(|(_, m)| m["contextWindow"].as_u64());
            if let Some(w) = window {
                out.push(Event::Context(0, w));
            }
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
    out.retain(|e| !matches!(e, Event::Session(x) | Event::Model(x) if x.is_empty()));
    out
}

/// Events in one line of Antigravity's `--output-format stream-json`.
pub fn parse_agy(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let mut out = vec![];
    match v["event"].as_str() {
        Some("init") => {
            out.push(Event::Session(s(&v["conversation_id"])));
            out.push(Event::Model(s(&v["init"]["model"])));
        }
        Some("step_update") => {
            let u = &v["step_update"];
            if u["step_type"] == "agent_response" {
                out.push(Event::Delta(s(&u["text_delta"])));
                // Its total leaves out what came from the cache.
                let n = |k: &str| u["usage"][k].as_u64().unwrap_or(0);
                out.push(Event::Context(n("total_tokens") + n("cache_read_tokens"), 0));
            } else if u["step_type"] == "tool" {
                let (id, info) = (u["step_index"].to_string(), &u["tool_info"]);
                let name = [s(&u["tool_name"]), s(&info["name"])].into_iter().find(|n| !n.is_empty()).unwrap_or_default();
                let gist = gist(&info["parameters"]);
                if writes(&name) && !gist.is_empty() {
                    out.push(Event::File(gist.clone()));
                }
                // Sent again when it ends; `Chat::take` keeps one step.
                out.push(Event::Tool(Step { id: id.clone(), name, gist, ..Default::default() }));
                if u["state"] != "ACTIVE" {
                    let failed = info["error"].is_object();
                    let body = if failed { s(&info["error"]["message"]) } else { s(&info["output"]) };
                    out.push(Event::Output(Step { id, body: short(&body), failed, ..Default::default() }));
                }
            }
        }
        Some("result") => {
            let r = &v["result"];
            let msg = [s(&r["error"]), s(&r["error"]["message"])].into_iter().find(|m| !m.is_empty());
            out.push(Event::Done((r["status"] != "SUCCESS").then(|| msg.unwrap_or_else(|| "The agent stopped".into()))));
        }
        _ => {}
    }
    out.retain(|e| !matches!(e, Event::Session(x) | Event::Model(x) | Event::Delta(x) if x.is_empty()) && *e != Event::Context(0, 0));
    out
}

/// The command inside `"…\powershell.exe" -Command '…'` or `bash -lc '…'`, as Codex wraps
/// what it runs (quoted the POSIX way, on Windows too).
fn unwrap_shell(c: &str) -> String {
    let Some((head, rest)) = c.split_once(" -Command ").or_else(|| c.split_once(" -lc ")) else {
        return c.into();
    };
    let head = head.to_ascii_lowercase();
    if !head.contains("powershell") && !head.contains("pwsh") && !head.trim_end_matches('"').ends_with("sh") {
        return c.into();
    }
    let (mut out, mut quote, mut it) = (String::new(), None, rest.chars().peekable());
    while let Some(ch) = it.next() {
        match (quote, ch) {
            (Some(q), _) if ch == q => quote = None,
            (None, '\'' | '"') => quote = Some(ch),
            (None, '\\') => out.extend(it.next()),
            (Some('"'), '\\') if it.peek().is_some_and(|n| "\\\"$`".contains(*n)) => out.extend(it.next()),
            _ => out.push(ch),
        }
    }
    out
}

/// What Codex's own record of a session says it does not put in the stream: the model, the
/// context it fills and the plan's limits.
fn codex_record(text: &str) -> Vec<Event> {
    let last = |kind: &str| {
        text.lines().rev().filter(|l| l.contains(kind)).find_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            (v["type"] == kind || v["payload"]["type"] == kind).then(|| v["payload"].clone())
        })
    };
    let mut out = vec![];
    if let Some(m) = last("turn_context").and_then(|p| p["model"].as_str().map(String::from)) {
        out.push(Event::Model(m));
    }
    let Some(p) = last("token_count") else { return out };
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    out.push(Event::Context(n(&p["info"]["last_token_usage"]["total_tokens"]), n(&p["info"]["model_context_window"])));
    let limits: Vec<Limit> = ["primary", "secondary"]
        .iter()
        .filter_map(|k| {
            let l = &p["rate_limits"][*k];
            let name = match n(&l["window_minutes"]) {
                0 => return None,
                10080 => "Weekly limit".into(),
                40000..=45000 => "Monthly limit".into(),
                m if m >= 2880 => format!("{}-day limit", m / 1440),
                m => format!("{}-hour limit", m.div_ceil(60)),
            };
            Some((name, l["used_percent"].as_f64()?.round() as u32, n(&l["resets_at"])))
        })
        .collect();
    if !limits.is_empty() {
        out.push(Event::Limits(limits));
    }
    out
}

/// The file under `dir` whose name ends with `end`, newest folders first.
fn file_ending(dir: &Path, end: &str) -> Option<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    all.sort();
    all.into_iter().rev().find_map(|p| if p.is_dir() { file_ending(&p, end) } else { p.to_string_lossy().ends_with(end).then_some(p) })
}

/// Events in one line of `codex exec --json`.
pub fn parse_codex(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let mut out = vec![];
    let item = &v["item"];
    match v["type"].as_str() {
        Some("thread.started") => out.push(Event::Session(s(&v["thread_id"]))),
        Some("item.started") if item["type"] == "command_execution" => {
            out.push(Event::Tool(Step { id: s(&item["id"]), name: "Run".into(), gist: unwrap_shell(&s(&item["command"])), ..Default::default() }))
        }
        Some("item.completed") => match item["type"].as_str() {
            Some("agent_message") => out.push(Event::Text(s(&item["text"]))),
            Some("command_execution") => out.push(Event::Output(Step {
                id: s(&item["id"]),
                body: short(&s(&item["aggregated_output"])),
                failed: item["exit_code"].as_i64().is_some_and(|c| c != 0),
                ..Default::default()
            })),
            Some("file_change") => {
                for c in item["changes"].as_array().into_iter().flatten() {
                    out.push(Event::File(s(&c["path"])));
                    out.push(Event::Tool(Step { name: if c["kind"] == "add" { "Write" } else { "Edit" }.into(), gist: s(&c["path"]), ..Default::default() }));
                }
            }
            _ => {}
        },
        Some("turn.completed") => out.push(Event::Done(None)),
        Some("turn.failed") => out.push(Event::Done(Some(s(&v["error"]["message"])))),
        // "Reconnecting... 1/5": it carries on by itself.
        Some("error") if !s(&v["message"]).starts_with("Reconnecting") => out.push(Event::Done(Some(s(&v["message"])))),
        _ => {}
    }
    out
}

/// A turn in progress: the agent's process and its events as they come.
pub struct Run {
    child: Child,
    pub events: Receiver<Event>,
}

impl Drop for Run {
    /// Stops the agent: the whole tree, as npm's shim is a cmd with the agent under it.
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return; // already over
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let _ = Command::new("taskkill")
                .args(["/T", "/F", "/PID", &self.child.id().to_string()])
                .creation_flags(0x0800_0000)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts one turn of `p` in `root` with `prompt` (and attached `images`), continuing
/// `session` if given.
pub fn start(p: Provider, exe: &Path, root: &Path, mode: usize, session: Option<&str>, model: &str, prompt: &str, images: &[PathBuf]) -> Result<Run, String> {
    let args = p.args(mode, session, model, images);
    let prompt = format!("{prompt}{}", p.image_note(images));
    let prompt = match p {
        Provider::Antigravity => {
            // It drops the whole turn at the first command it is refused.
            let prompt = if mode < 2 { format!("{prompt}\n\n(Shell commands are off in this mode and end your turn: use your file tools. If only a command will do, say which.)") } else { prompt };
            format!("{}\n", serde_json::json!({ "event": "user", "message": { "content": prompt } }))
        }
        _ => prompt,
    };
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
    if p == Provider::Gemini && mode > 0 {
        // In a folder it was never told to trust it drops "Edit files" back to asking.
        c.env("GEMINI_CLI_TRUST_WORKSPACE", "true");
    }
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
        Provider::Antigravity => parse_agy,
        _ => parse_claude,
    };
    std::thread::spawn(move || {
        let mut done = false;
        let mut any = false;
        let mut session = String::new();
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            for e in parse(&line) {
                if let Event::Session(id) = &e {
                    session = id.clone();
                }
                if p == Provider::Codex && matches!(e, Event::Done(_)) && !session.is_empty() {
                    let dir = std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".codex"));
                    let text = file_ending(&dir.join("sessions"), &format!("-{session}.jsonl")).and_then(|f| std::fs::read_to_string(f).ok());
                    for e in codex_record(&text.unwrap_or_default()) {
                        let _ = tx.send(e);
                    }
                }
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

/// One question, one answer: runs the agent read-only and returns what it wrote.
pub fn ask(p: Provider, exe: &Path, root: &Path, model: &str, prompt: &str) -> Result<String, String> {
    let run = start(p, exe, root, 0, None, model, prompt, &[])?;
    let (mut text, mut delta) = (String::new(), String::new());
    for e in run.events.iter() {
        match e {
            Event::Text(t) => text = t,
            Event::Delta(d) => delta.push_str(&d),
            Event::Done(Some(err)) => return Err(err),
            Event::Done(None) => break,
            _ => {}
        }
    }
    let out = if text.trim().is_empty() { delta } else { text };
    Ok(out)
}

/// Code from an answer: what is inside the first code fence, or the whole answer,
/// without blank lines around it (indentation kept).
pub fn code_reply(s: &str) -> String {
    let body = match s.find("```") {
        Some(i) => {
            let r = s[i + 3..].split_once('\n').map_or("", |x| x.1);
            r.find("```").map_or(r, |j| &r[..j])
        }
        None => s,
    };
    body.trim_start_matches(['\n', '\r']).trim_end().to_string()
}

/// An answer without the code fence or quotes a model may wrap it in.
pub fn unfence(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix("```").map_or(s, |r| r.split_once('\n').map_or(r, |x| x.1));
    let s = s.strip_suffix("```").unwrap_or(s).trim();
    s.trim_matches('"').trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_keeps_its_indent() {
        assert_eq!(code_reply("\n    let a = 1;\n    b();\n"), "    let a = 1;\n    b();");
        assert_eq!(code_reply("Here:\n```rust\n  x\n```\nDone"), "  x");
    }

    #[test]
    fn answers_lose_their_fences() {
        assert_eq!(unfence("```text\nFix the thing\n```"), "Fix the thing");
        assert_eq!(unfence("\"Add tests\"\n"), "Add tests");
    }

    fn step(id: &str, name: &str, gist: &str) -> Event {
        Event::Tool(Step { id: id.into(), name: name.into(), gist: gist.into(), ..Default::default() })
    }

    #[test]
    fn claude_stream_becomes_events() {
        let lines = [
            r#"{"type":"system","subtype":"init","session_id":"abc","tools":[]}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Looking."},{"type":"tool_use","name":"Edit","input":{"file_path":"src/a.rs","old_string":"x"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e","content":"ok"}]},"tool_use_result":{"structuredPatch":[{"lines":[" a","-b","+c","+d"]}]}}"#,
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
                step("", "Edit", "src/a.rs"),
                Event::Output(Step { id: "e".into(), body: " a\n-b\n+c\n+d".into(), adds: 2, dels: 1, ..Default::default() }),
                step("", "Bash", "cargo test"),
                Event::Done(None),
            ]
        );
        assert_eq!(
            parse_claude(r#"{"type":"result","is_error":true,"result":"Invalid API key"}"#),
            vec![Event::Done(Some("Invalid API key".into()))]
        );
    }

    #[test]
    fn claude_reports_context_limits_and_failures() {
        let ev: Vec<Event> = [
            r#"{"type":"system","subtype":"hook_started","session_id":"x"}"#,
            r#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"five_hour":{"utilization":0.39,"resetsAt":9},"seven_day":{"utilization":0.93,"resetsAt":7}}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hi"}}}"#,
            r#"{"type":"assistant","parent_tool_use_id":"t","message":{"content":[{"type":"text","text":"helper"}],"usage":{"input_tokens":9}}}"#,
            r#"{"type":"assistant","message":{"content":[],"usage":{"input_tokens":2,"cache_read_input_tokens":40,"output_tokens":8}}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b","is_error":true,"content":[{"type":"text","text":"no"}]}]}}"#,
            r#"{"type":"result","modelUsage":{"small":{"cacheReadInputTokens":0,"contextWindow":1},"big":{"cacheReadInputTokens":5,"contextWindow":200000}}}"#,
        ]
        .iter()
        .flat_map(|l| parse_claude(l))
        .collect();
        assert_eq!(
            ev,
            vec![
                Event::Limits(vec![("5-hour limit".into(), 39, 9), ("Weekly limit".into(), 93, 7)]),
                Event::Delta("Hi".into()),
                Event::Context(50, 0),
                Event::Output(Step { id: "b".into(), body: "no".into(), failed: true, ..Default::default() }),
                Event::Context(0, 200000),
                Event::Done(None),
            ]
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
                Event::Model("gemini-2.5-pro".into()),
                Event::Delta("Hel".into()),
                Event::File("a.ts".into()),
                step("t", "write_file", "a.ts"),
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
            vec![Event::File("b.rs".into()), step("", "editToolCall", "b.rs")]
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
                step("1", "Run", "ls"),
                Event::File("a.py".into()),
                step("", "Edit", "a.py"),
                Event::Text("Fixed.".into()),
                Event::Done(None),
            ]
        );
    }

    #[test]
    fn codex_commands_and_record_are_read() {
        let ps = r#""C:\\WINDOWS\\powershell.exe" -Command '$p='"'src/cart.ts'; "'$c -replace '"'\\bsku\\b','id'""#;
        assert_eq!(unwrap_shell(ps), r"$p='src/cart.ts'; $c -replace '\bsku\b','id'");
        assert_eq!(unwrap_shell("/bin/bash -lc 'ls -la'"), "ls -la");
        assert_eq!(unwrap_shell("git log -lc x"), "git log -lc x");
        assert!(parse_codex(r#"{"type":"error","message":"Reconnecting... 1/5"}"#).is_empty());
        let rec = r#"{"type":"turn_context","payload":{"model":"gpt-x"}}
{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":17824},"model_context_window":258400},"rate_limits":{"primary":{"used_percent":12.4,"window_minutes":43200,"resets_at":9},"secondary":null}}}"#;
        assert_eq!(
            codex_record(rec),
            vec![Event::Model("gpt-x".into()), Event::Context(17824, 258400), Event::Limits(vec![("Monthly limit".into(), 12, 9)])]
        );
    }

    #[test]
    fn antigravity_stream_becomes_events() {
        let ev: Vec<Event> = [
            r#"{"event":"init","conversation_id":"c1","init":{"cwd":"/x"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"Hi"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"a.ts"},"output":"ok"}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":3,"state":"ERROR","step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"ls"},"error":{"type":"TOOL_ERROR","message":"user denied permission to run command"}}}}"#,
            r#"{"event":"result","result":{"status":"SUCCESS","response":"Hi"}}"#,
        ]
        .iter()
        .flat_map(|l| parse_agy(l))
        .collect();
        assert_eq!(
            ev,
            vec![
                Event::Session("c1".into()),
                Event::Delta("Hi".into()),
                Event::File("a.ts".into()),
                step("2", "write_file", "a.ts"),
                Event::Output(Step { id: "2".into(), body: "ok".into(), ..Default::default() }),
                step("3", "run_command", "ls"),
                Event::Output(Step { id: "3".into(), body: "user denied permission to run command".into(), failed: true, ..Default::default() }),
                Event::Done(None),
            ]
        );
        assert_eq!(parse_agy(r#"{"event":"result","result":{"status":"ERROR","error":"not signed in"}}"#), vec![Event::Done(Some("not signed in".into()))]);
        assert_eq!(agy_models("Fetching available models...\ngemini-4-x\tGemini 4 (High)\n"), vec![("Gemini 4 (High)".to_string(), "gemini-4-x".to_string())]);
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
