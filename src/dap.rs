//! Debugging through the Debug Adapter Protocol: JSON messages framed like LSP, over the
//! adapter's stdin and stdout. CodeLLDB debugs Rust (and C/C++), debugpy debugs Python.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

/// A running debug adapter.
struct Adapter {
    child: Child,
    stdin: ChildStdin,
    seq: i64,
    rx: Receiver<Value>,
}

impl Adapter {
    fn start(program: &Path, args: &[String], cwd: &Path) -> Result<Adapter, String> {
        let mut c = Command::new(program);
        c.args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // no console window
        }
        let mut child = c.spawn().map_err(|e| format!("Could not start the debugger: {e}"))?;
        let stdin = child.stdin.take().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            loop {
                let mut len = 0;
                let mut line = String::new();
                loop {
                    line.clear();
                    if out.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let l = line.trim();
                    if l.is_empty() {
                        break;
                    }
                    if let Some(n) = l.strip_prefix("Content-Length:") {
                        len = n.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; len];
                if out.read_exact(&mut body).is_err() {
                    return;
                }
                if let Ok(v) = serde_json::from_slice::<Value>(&body)
                    && tx.send(v).is_err()
                {
                    return;
                }
            }
        });
        Ok(Adapter { child, stdin, seq: 0, rx })
    }

    fn send(&mut self, mut v: Value) -> i64 {
        self.seq += 1;
        v["seq"] = json!(self.seq);
        let body = v.to_string();
        let _ = write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len());
        let _ = self.stdin.flush();
        self.seq
    }

    fn request(&mut self, command: &str, arguments: Value) -> i64 {
        self.send(json!({"type": "request", "command": command, "arguments": arguments}))
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Starting,
    Running,
    /// Paused: the thread, and why ("breakpoint", "step", …).
    Stopped(i64, String),
    /// Over, with a reason when it went wrong.
    Ended(Option<String>),
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub id: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    /// 0-based.
    pub line: usize,
}

#[derive(Clone, Debug)]
pub struct Var {
    pub name: String,
    pub value: String,
    /// Nonzero when it has children to show.
    pub reference: i64,
    pub depth: usize,
    pub open: bool,
}

/// What a sent request was for, to read its answer.
enum Asked {
    Initialize,
    Launch,
    StackTrace,
    Scopes,
    /// Children of the variable with this reference; 0 for a frame's top level.
    Variables(i64),
    Other,
}

/// One debugging session.
pub struct Session {
    adapter: Adapter,
    launch: Value,
    asked: HashMap<i64, Asked>,
    pub state: State,
    pub frames: Vec<Frame>,
    /// The frame whose variables show.
    pub frame: usize,
    pub vars: Vec<Var>,
    pub output: Vec<String>,
    /// Breakpoints to send once the adapter is ready: file, 0-based lines.
    breakpoints: Vec<(PathBuf, Vec<usize>)>,
    /// Commands the adapter wants run in a terminal (the program, under a launcher
    /// that connects back), for KI's terminal panel to take.
    pub run_requests: Vec<String>,
}

impl Session {
    /// Starts `adapter` and launches the program described by `launch`.
    pub fn start(
        adapter: &Path,
        args: &[String],
        cwd: &Path,
        adapter_id: &str,
        launch: Value,
        breakpoints: Vec<(PathBuf, Vec<usize>)>,
    ) -> Result<Session, String> {
        let mut a = Adapter::start(adapter, args, cwd)?;
        let mut asked = HashMap::new();
        let id = a.request(
            "initialize",
            json!({
                "clientID": "ki", "clientName": "KI", "adapterID": adapter_id,
                "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path",
                "supportsVariableType": true, "supportsRunInTerminalRequest": true,
            }),
        );
        asked.insert(id, Asked::Initialize);
        Ok(Session {
            adapter: a,
            launch,
            asked,
            state: State::Starting,
            frames: vec![],
            frame: 0,
            vars: vec![],
            output: vec![],
            breakpoints,
            run_requests: vec![],
        })
    }

    fn ask(&mut self, command: &str, arguments: Value, what: Asked) {
        let id = self.adapter.request(command, arguments);
        self.asked.insert(id, what);
    }

    fn set_breakpoints(&mut self, path: &Path, lines: &[usize]) {
        let bps: Vec<Value> = lines.iter().map(|l| json!({"line": l + 1})).collect();
        self.ask(
            "setBreakpoints",
            json!({"source": {"path": path}, "breakpoints": bps}),
            Asked::Other,
        );
    }

    /// Breakpoints in `path` changed while debugging.
    pub fn update_breakpoints(&mut self, path: &Path, lines: &[usize]) {
        match self.breakpoints.iter_mut().find(|b| b.0 == path) {
            Some(b) => b.1 = lines.to_vec(),
            None => self.breakpoints.push((path.to_path_buf(), lines.to_vec())),
        }
        if !matches!(self.state, State::Starting | State::Ended(_)) {
            self.set_breakpoints(path, lines);
        }
    }

    fn thread(&self) -> i64 {
        match self.state {
            State::Stopped(t, _) => t,
            _ => 1,
        }
    }

    /// "continue", "next", "stepIn" or "stepOut".
    pub fn step(&mut self, how: &str) {
        if let State::Stopped(t, _) = self.state {
            self.ask(how, json!({"threadId": t}), Asked::Other);
            self.state = State::Running;
        }
    }

    pub fn pause(&mut self) {
        if self.state == State::Running {
            let t = self.thread();
            self.ask("pause", json!({"threadId": t}), Asked::Other);
        }
    }

    pub fn stop(&mut self) {
        self.ask("disconnect", json!({"terminateDebuggee": true}), Asked::Other);
        self.state = State::Ended(None);
    }

    /// Shows the variables of frame `i`.
    pub fn select_frame(&mut self, i: usize) {
        if let Some(f) = self.frames.get(i) {
            self.frame = i;
            let id = f.id;
            self.ask("scopes", json!({"frameId": id}), Asked::Scopes);
        }
    }

    /// Opens or closes the variable at `i` in `vars`.
    pub fn toggle_var(&mut self, i: usize) {
        let Some(v) = self.vars.get_mut(i) else { return };
        if v.reference == 0 {
            return;
        }
        if v.open {
            v.open = false;
            let d = v.depth;
            let end = (i + 1..self.vars.len()).find(|&k| self.vars[k].depth <= d).unwrap_or(self.vars.len());
            self.vars.drain(i + 1..end);
        } else {
            v.open = true;
            let r = v.reference;
            self.ask("variables", json!({"variablesReference": r}), Asked::Variables(r));
        }
    }

    /// Reads what the adapter said. True if anything changed.
    pub fn tick(&mut self) -> bool {
        let msgs: Vec<Value> = self.adapter.rx.try_iter().collect();
        let gone = msgs.is_empty()
            && !matches!(self.state, State::Ended(_))
            && self.adapter.child.try_wait().ok().flatten().is_some();
        if gone {
            self.state = State::Ended(Some("The debugger quit".into()));
            return true;
        }
        for m in &msgs {
            self.handle(m);
        }
        !msgs.is_empty()
    }

    fn handle(&mut self, m: &Value) {
        match m["type"].as_str() {
            Some("response") => {
                let what = m["request_seq"].as_i64().and_then(|s| self.asked.remove(&s));
                if m["success"] == false {
                    let msg = m["message"].as_str().unwrap_or("request failed").to_string();
                    let msg = m["body"]["error"]["format"].as_str().map_or(msg, str::to_string);
                    if matches!(what, Some(Asked::Launch | Asked::Initialize)) {
                        self.state = State::Ended(Some(msg));
                    } else if matches!(m["command"].as_str(), Some("setBreakpoints" | "continue" | "next" | "stepIn" | "stepOut"))
                        && !msg.contains("canceled")
                    {
                        self.output.push(format!("error: {msg}"));
                    }
                    return;
                }
                let body = &m["body"];
                match what {
                    Some(Asked::Initialize) => {
                        let l = self.launch.clone();
                        self.ask("launch", l, Asked::Launch);
                    }
                    Some(Asked::StackTrace) => {
                        self.frames = body["stackFrames"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|f| Frame {
                                id: f["id"].as_i64().unwrap_or(0),
                                name: f["name"].as_str().unwrap_or("?").to_string(),
                                path: f["source"]["path"].as_str().map(PathBuf::from),
                                line: (f["line"].as_u64().unwrap_or(1) as usize).saturating_sub(1),
                            })
                            .collect();
                        // The top frame with source is where the user is.
                        let top = self.frames.iter().position(|f| f.path.is_some()).unwrap_or(0);
                        self.select_frame(top);
                    }
                    Some(Asked::Scopes) => {
                        let scopes = body["scopes"].as_array().cloned().unwrap_or_default();
                        let first = scopes
                            .iter()
                            .find(|s| s["expensive"] != true)
                            .or(scopes.first())
                            .and_then(|s| s["variablesReference"].as_i64());
                        match first {
                            Some(r) => self.ask("variables", json!({"variablesReference": r}), Asked::Variables(0)),
                            None => self.vars.clear(),
                        }
                    }
                    Some(Asked::Variables(parent)) => {
                        let (at, depth) = if parent == 0 {
                            self.vars.clear();
                            (0, 0)
                        } else {
                            match self.vars.iter().position(|v| v.reference == parent && v.open) {
                                Some(i) => (i + 1, self.vars[i].depth + 1),
                                None => return,
                            }
                        };
                        let kids: Vec<Var> = body["variables"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|v| Var {
                                name: v["name"].as_str().unwrap_or("?").to_string(),
                                value: v["value"].as_str().unwrap_or("").to_string(),
                                reference: v["variablesReference"].as_i64().unwrap_or(0),
                                depth,
                                open: false,
                            })
                            .collect();
                        self.vars.splice(at..at, kids);
                    }
                    _ => {}
                }
            }
            Some("event") => {
                let body = &m["body"];
                match m["event"].as_str() {
                    Some("initialized") => {
                        for (p, lines) in self.breakpoints.clone() {
                            self.set_breakpoints(&p, &lines);
                        }
                        self.ask("configurationDone", json!({}), Asked::Other);
                        self.state = State::Running;
                    }
                    Some("stopped") => {
                        let t = body["threadId"].as_i64().unwrap_or(1);
                        let why = body["reason"].as_str().unwrap_or("paused").to_string();
                        self.state = State::Stopped(t, why);
                        self.ask("stackTrace", json!({"threadId": t, "levels": 64}), Asked::StackTrace);
                    }
                    Some("continued") => self.state = State::Running,
                    Some("output") => {
                        if body["category"] != "telemetry" {
                            let text = body["output"].as_str().unwrap_or("");
                            self.output.extend(text.lines().map(str::to_string));
                            let n = self.output.len();
                            if n > 2000 {
                                self.output.drain(..n - 2000);
                            }
                        }
                    }
                    Some("terminated") | Some("exited") => {
                        if !matches!(self.state, State::Ended(_)) {
                            self.state = State::Ended(None);
                        }
                        self.frames.clear();
                        self.vars.clear();
                    }
                    _ => {}
                }
            }
            Some("request") => {
                // The adapter asks for the program to run in a terminal: KI's terminal
                // panel runs it, so it has a real console. Other reverse requests are declined.
                let seq = m["seq"].as_i64().unwrap_or(0);
                let cmd = m["command"].as_str().unwrap_or("").to_string();
                let ok = cmd == "runInTerminal";
                if ok {
                    let args: Vec<String> = m["arguments"]["args"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|x| x.as_str())
                        .map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.to_string() })
                        .collect();
                    self.run_requests.push(args.join(" "));
                }
                self.adapter.send(json!({
                    "type": "response", "request_seq": seq, "command": cmd,
                    "success": ok, "message": if ok { "" } else { "not supported" }, "body": {},
                }));
            }
            _ => {}
        }
    }
}

/// python.exe on PATH (not the Microsoft Store stand-in).
pub fn python() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|d| !d.to_string_lossy().contains("WindowsApps"))
        .flat_map(|d| [d.join("python.exe"), d.join("python3")])
        .find(|p| p.is_file())
}

/// The program `cargo build` makes in `root` (its first binary), building it first.
pub fn cargo_build(root: &Path) -> Result<PathBuf, String> {
    let mut c = Command::new("cargo");
    c.args(["build", "--message-format=json-render-diagnostics"])
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let out = c.output().map_err(|e| format!("Could not run cargo: {e}"))?;
    let exe = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["reason"] == "compiler-artifact")
        .filter_map(|v| v["executable"].as_str().map(PathBuf::from))
        .last();
    match exe {
        Some(e) if out.status.success() => Ok(e),
        _ if !out.status.success() => {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(err
                .lines()
                .find(|l| l.starts_with("error"))
                .unwrap_or("cargo build failed")
                .to_string())
        }
        _ => Err("This crate has no program to run".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Debugs a real Rust program with CodeLLDB: stops at a breakpoint, reads a variable,
    /// steps, runs to the end. Downloads CodeLLDB the first time. Run by hand.
    #[test]
    #[ignore]
    fn zz_live_codelldb() {
        let root = std::env::temp_dir().join(format!("ki-dap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
        let main = root.join("src").join("main.rs");
        std::fs::write(&main, "fn main() {\n    let answer = 40 + 2;\n    println!(\"{answer}\");\n    let done = answer * 2;\n    println!(\"{done}\");\n}\n").unwrap();
        let exe = cargo_build(&root).unwrap();
        let adapter = crate::servers::codelldb().unwrap();
        let mut s = Session::start(
            &adapter,
            &[],
            &root,
            "lldb",
            json!({"type": "lldb", "request": "launch", "program": exe, "cwd": root, "terminal": "integrated"}),
            vec![(main.clone(), vec![2])],
        )
        .unwrap();
        let wait = |s: &mut Session, f: &dyn Fn(&Session) -> bool| {
            for _ in 0..300 {
                s.tick();
                for r in s.run_requests.drain(..) {
                    // what KI's terminal would run
                    let _ = Command::new("cmd").args(["/d", "/c", &r]).stdout(Stdio::null()).spawn();
                }
                if f(s) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            panic!("timed out: {:?} {:?}", s.state, s.output);
        };
        wait(&mut s, &|s| matches!(s.state, State::Stopped(..)) && !s.vars.is_empty());
        assert_eq!(s.frames[s.frame].line, 2);
        let answer = s.vars.iter().find(|v| v.name == "answer").expect("answer");
        assert_eq!(answer.value, "42");
        // One source line can be several machine locations, so keep going until the end.
        s.step("next");
        wait(&mut s, &|s| matches!(s.state, State::Stopped(..)));
        for _ in 0..10 {
            if matches!(s.state, State::Ended(_)) {
                break;
            }
            s.step("continue");
            wait(&mut s, &|s| !matches!(s.state, State::Running));
        }
        assert_eq!(s.state, State::Ended(None));
        drop(s);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Needs python with debugpy on PATH.
    #[test]
    #[ignore]
    fn zz_live_debugpy() {
        let root = std::env::temp_dir().join(format!("ki-dap-py-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("demo.py");
        std::fs::write(&file, "answer = 40 + 2
print(answer)
done = answer * 2
print(done)
").unwrap();
        let python = python().expect("python on PATH");
        let mut s = Session::start(
            &python,
            &["-m".into(), "debugpy.adapter".into()],
            &root,
            "debugpy",
            json!({"type": "python", "request": "launch", "program": file, "cwd": root, "console": "internalConsole", "justMyCode": true}),
            vec![(file.clone(), vec![1])],
        )
        .unwrap();
        let wait = |s: &mut Session, f: &dyn Fn(&Session) -> bool| {
            for _ in 0..300 {
                s.tick();
                if f(s) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            panic!("timed out: {:?} {:?}", s.state, s.output);
        };
        wait(&mut s, &|s| matches!(s.state, State::Stopped(..)) && !s.vars.is_empty());
        assert_eq!(s.frames[s.frame].line, 1);
        let answer = s.vars.iter().find(|v| v.name == "answer").expect("answer");
        assert_eq!(answer.value, "42");
        s.step("next");
        wait(&mut s, &|s| matches!(s.state, State::Stopped(..)) && s.frames.get(s.frame).is_some_and(|f| f.line == 2));
        s.step("continue");
        wait(&mut s, &|s| matches!(s.state, State::Ended(_)));
        assert!(s.output.iter().any(|l| l.contains("84")), "{:?}", s.output);
        drop(s);
        let _ = std::fs::remove_dir_all(&root);
    }
}
