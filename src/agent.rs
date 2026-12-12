//! The agent panel's engine. KI hosts no AI: it runs the coding agent the user already
//! has (Claude Code or Codex) in its headless JSON mode, signed in with their own
//! account, and turns the event stream into chat messages.

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Provider {
    Claude,
    Codex,
}

pub const PROVIDERS: [Provider; 2] = [Provider::Claude, Provider::Codex];

/// How much the agent may do without asking (headless runs cannot ask).
pub const MODES: [&str; 3] = ["Plan", "Edit files", "Full access"];

/// A model name is passed on the command line, so only plain names are let through.
fn plain(model: &str) -> bool {
    !model.is_empty() && model.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

impl Provider {
    /// Its key in settings.json.
    pub fn id(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        }
    }

    /// The models to offer: (label, name passed with --model; empty for the agent's own default).
    pub fn models(self) -> Vec<(String, String)> {
        let mut v = vec![("Default".to_string(), String::new())];
        match self {
            Provider::Claude => {
                for m in ["fable", "opus", "sonnet", "haiku"] {
                    let mut label = m.to_string();
                    label[..1].make_ascii_uppercase();
                    v.push((label, m.into()));
                }
            }
            // Codex keeps the list its account may use in ~/.codex/models_cache.json.
            Provider::Codex => {
                let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
                let cache = home.map(|h| Path::new(&h).join(".codex").join("models_cache.json"));
                let json: Value = cache
                    .and_then(|c| std::fs::read_to_string(c).ok())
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
        }
        v
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::Claude => "Claude Code",
            Provider::Codex => "Codex",
        }
    }
    fn exe(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        }
    }
    /// How to get it, for the empty panel.
    pub fn install(self) -> &'static str {
        match self {
            Provider::Claude => "npm install -g @anthropic-ai/claude-code",
            Provider::Codex => "npm install -g @openai/codex",
        }
    }
    /// What signs the user in, run in a terminal window.
    pub fn login(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex login",
        }
    }

    /// The installed program: a real .exe is run directly, an npm shim through cmd.
    pub fn find(self) -> Option<PathBuf> {
        let name = self.exe();
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            dirs.push(Path::new(&home).join(".local").join("bin"));
        }
        // The Codex desktop app keeps its own codex.exe, one folder per version.
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let bin = Path::new(&local).join("OpenAI").join("Codex").join("bin");
            dirs.extend(std::fs::read_dir(bin).into_iter().flatten().flatten().map(|e| e.path()));
        }
        let exts: &[&str] = if cfg!(windows) { &["exe", "cmd"] } else { &[""] };
        dirs.iter().find_map(|d| {
            exts.iter()
                .map(|e| d.join(name).with_extension(e))
                .find(|p| p.is_file())
        })
    }

    /// Arguments for one turn. The prompt goes in on stdin, so it is never parsed by a shell.
    fn args(self, mode: usize, session: Option<&str>, model: &str) -> Vec<String> {
        let mut a: Vec<String> = vec![];
        let model = plain(model).then_some(model);
        match self {
            Provider::Claude => {
                a.extend(["-p", "--output-format", "stream-json", "--verbose", "--permission-mode"].map(String::from));
                a.push(["plan", "acceptEdits", "bypassPermissions"][mode].into());
                if let Some(m) = model {
                    a.extend(["--model".into(), m.into()]);
                }
                if let Some(s) = session {
                    a.extend(["--resume".into(), s.into()]);
                }
            }
            Provider::Codex => {
                a.extend(["exec", "--json", "--skip-git-repo-check", "--sandbox"].map(String::from));
                a.push(["read-only", "workspace-write", "danger-full-access"][mode].into());
                if let Some(m) = model {
                    a.extend(["-m".into(), m.into()]);
                }
                if let Some(s) = session {
                    a.extend(["resume".into(), s.into()]);
                }
                a.push("-".into()); // read the prompt from stdin
            }
        }
        a
    }
}

/// What happened during a turn.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The conversation id, to continue it next turn.
    Session(String),
    Text(String),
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

/// Events in one line of `claude -p --output-format stream-json`.
pub fn parse_claude(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    let mut out = vec![];
    match v["type"].as_str() {
        Some("system") if v["subtype"] == "init" => out.push(Event::Session(s(&v["session_id"]))),
        Some("assistant") => {
            for c in v["message"]["content"].as_array().into_iter().flatten() {
                match c["type"].as_str() {
                    Some("text") => out.push(Event::Text(s(&c["text"]))),
                    Some("tool_use") => {
                        let name = s(&c["name"]);
                        let i = &c["input"];
                        let gist = ["file_path", "command", "pattern", "url", "description"]
                            .iter()
                            .map(|k| s(&i[*k]))
                            .find(|x| !x.is_empty())
                            .unwrap_or_default();
                        if matches!(name.as_str(), "Edit" | "Write" | "MultiEdit" | "NotebookEdit") {
                            out.push(Event::File(gist.clone()));
                        }
                        out.push(Event::Tool(name, gist));
                    }
                    _ => {}
                }
            }
        }
        Some("result") => out.push(Event::Done(
            v["is_error"].as_bool().unwrap_or(false).then(|| s(&v["result"])),
        )),
        _ => {}
    }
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

/// Starts one turn of `p` in `root` with `prompt`, continuing `session` if given.
pub fn start(p: Provider, exe: &Path, root: &Path, mode: usize, session: Option<&str>, model: &str, prompt: &str) -> Result<Run, String> {
    let args = p.args(mode, session, model);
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
        Provider::Claude => parse_claude,
        Provider::Codex => parse_codex,
    };
    std::thread::spawn(move || {
        let mut done = false;
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            for e in parse(&line) {
                done |= matches!(e, Event::Done(_));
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
        let a = Provider::Claude.args(1, Some("s1"), "opus");
        assert!(a.contains(&"acceptEdits".to_string()) && a.ends_with(&["--resume".into(), "s1".into()]));
        assert!(a.windows(2).any(|w| w == ["--model", "opus"]));
        let c = Provider::Codex.args(0, None, "x & del *");
        assert_eq!(c.last().unwrap(), "-");
        assert!(c.contains(&"read-only".to_string()));
        assert!(!c.iter().any(|x| x.contains('&')), "odd model names are dropped");
    }

    /// Talks to the real Claude Code once (uses the signed-in account). Run by hand.
    #[test]
    #[ignore]
    fn zz_live_claude() {
        let exe = Provider::Claude.find().expect("claude installed");
        let run = start(Provider::Claude, &exe, &std::env::temp_dir(), 0, None, "", "Reply with just the word pong.").unwrap();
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
        let run = start(Provider::Codex, &exe, &std::env::temp_dir(), 0, None, "", "Reply with just the word pong.").unwrap();
        let ev: Vec<Event> = run.events.iter().collect();
        eprintln!("{ev:?}");
        assert!(ev.iter().any(|e| matches!(e, Event::Session(_))));
        assert!(ev.iter().any(|e| matches!(e, Event::Text(t) if t.to_lowercase().contains("pong"))));
        assert_eq!(ev.last(), Some(&Event::Done(None)));
    }
}
