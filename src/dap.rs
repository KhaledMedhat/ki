//! Debugging through the Debug Adapter Protocol: JSON messages framed like LSP, over the
//! adapter's stdin and stdout. CodeLLDB debugs Rust (and C/C++), debugpy debugs Python.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

/// A running debug adapter: its process (none for a second connection to a server)
/// and where its messages come and go.
struct Adapter {
    child: Option<Child>,
    stdin: Box<dyn Write + Send>,
    seq: i64,
    rx: Receiver<Value>,
}

fn spawn(program: &Path, args: &[String], cwd: &Path, piped: bool) -> Result<Child, String> {
    let mut c = Command::new(program);
    c.args(args)
        .current_dir(cwd)
        .stdin(if piped { Stdio::piped() } else { Stdio::null() })
        .stdout(if piped { Stdio::piped() } else { Stdio::null() })
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    c.spawn().map_err(|e| format!("Could not start the debugger: {e}"))
}

/// Reads framed messages from `out` onto a channel, on a thread of its own.
fn reader(out: impl Read + Send + 'static) -> Receiver<Value> {
    let mut out = BufReader::new(out);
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
    rx
}

impl Adapter {
    fn start(program: &Path, args: &[String], cwd: &Path) -> Result<Adapter, String> {
        let mut child = spawn(program, args, cwd, true)?;
        let stdin = Box::new(child.stdin.take().unwrap());
        let rx = reader(child.stdout.take().unwrap());
        Ok(Adapter { child: Some(child), stdin, seq: 0, rx })
    }

    /// A connection to a debug server listening on `port` (waits up to 10 s for it).
    fn connect(port: u16, child: Option<Child>) -> Result<Adapter, String> {
        let mut last = String::new();
        for _ in 0..100 {
            match std::net::TcpStream::connect(("127.0.0.1", port)) {
                Ok(s) => {
                    let rx = reader(s.try_clone().map_err(|e| e.to_string())?);
                    return Ok(Adapter { child, stdin: Box::new(s), seq: 0, rx });
                }
                Err(e) => last = e.to_string(),
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Err(format!("Could not reach the debugger: {last}"))
    }

    fn gone(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| c.try_wait().ok().flatten().is_some())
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
        if let Some(c) = &mut self.child {
            let _ = c.kill();
        }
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
    /// An expression: for watch `Some(i)`, or typed in the debug console.
    Eval(Option<usize>),
    Other,
}

/// One debugging session.
pub struct Session {
    adapter: Adapter,
    /// js-debug: the first connection (which owns the server) once the program's own
    /// session has its connection; and the server's port, to open that one.
    parent: Option<Adapter>,
    port: Option<u16>,
    /// When the session ended: the adapter is let go a moment later, after it has
    /// ended the program (a js-debug server would otherwise wait for more sessions).
    ended_at: Option<std::time::Instant>,
    launch: Value,
    /// "launch" or "attach".
    request: String,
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
    /// A breakpoint's condition and log message, by file and 0-based line.
    pub conds: HashMap<(PathBuf, usize), (String, String)>,
    /// Watched expressions and their values in the selected frame.
    pub watches: Vec<(String, String)>,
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
        let a = Adapter::start(adapter, args, cwd)?;
        Ok(Self::begin(a, None, adapter_id, launch, breakpoints))
    }

    /// Starts a debug server (`node dapDebugServer.js PORT`) and connects to it.
    pub fn start_server(
        program: &Path,
        args: &[String],
        cwd: &Path,
        port: u16,
        adapter_id: &str,
        launch: Value,
        breakpoints: Vec<(PathBuf, Vec<usize>)>,
    ) -> Result<Session, String> {
        let child = spawn(program, args, cwd, false)?;
        let a = Adapter::connect(port, Some(child))?;
        Ok(Self::begin(a, Some(port), adapter_id, launch, breakpoints))
    }

    fn begin(mut a: Adapter, port: Option<u16>, adapter_id: &str, launch: Value, breakpoints: Vec<(PathBuf, Vec<usize>)>) -> Session {
        let mut asked = HashMap::new();
        let id = a.request("initialize", init_args(adapter_id));
        asked.insert(id, Asked::Initialize);
        let request = launch["request"].as_str().unwrap_or("launch").to_string();
        Session {
            adapter: a,
            parent: None,
            port,
            ended_at: None,
            request,
            launch,
            asked,
            state: State::Starting,
            frames: vec![],
            frame: 0,
            vars: vec![],
            output: vec![],
            breakpoints,
            run_requests: vec![],
            conds: HashMap::new(),
            watches: vec![],
        }
    }

    fn ask(&mut self, command: &str, arguments: Value, what: Asked) {
        let id = self.adapter.request(command, arguments);
        self.asked.insert(id, what);
    }

    fn set_breakpoints(&mut self, path: &Path, lines: &[usize]) {
        let bps: Vec<Value> = lines
            .iter()
            .map(|&l| {
                let mut b = json!({"line": l + 1});
                if let Some((cond, log)) = self.conds.get(&(path.to_path_buf(), l)) {
                    if !cond.is_empty() {
                        b["condition"] = json!(cond);
                    }
                    if !log.is_empty() {
                        b["logMessage"] = json!(log);
                    }
                }
                b
            })
            .collect();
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
            for w in 0..self.watches.len() {
                let e = self.watches[w].0.clone();
                self.evaluate(&e, Some(w));
            }
        }
    }

    /// Asks for `expr`'s value in the selected frame: a watch's (`Some(i)`), or one typed
    /// in the debug console, whose answer lands in the output.
    pub fn evaluate(&mut self, expr: &str, watch: Option<usize>) {
        let frame = self.frames.get(self.frame).filter(|_| matches!(self.state, State::Stopped(..))).map(|f| f.id);
        if watch.is_none() {
            self.output.push(format!("> {expr}"));
        }
        let mut args = json!({"expression": expr, "context": if watch.is_some() { "watch" } else { "repl" }});
        if let Some(f) = frame {
            args["frameId"] = json!(f);
        }
        self.ask("evaluate", args, Asked::Eval(watch));
    }

    /// Replaces the watched expressions, asking for their values when paused.
    pub fn set_watches(&mut self, exprs: &[String]) {
        self.watches = exprs.iter().map(|e| (e.clone(), String::new())).collect();
        if matches!(self.state, State::Stopped(..)) {
            for (w, e) in exprs.iter().enumerate() {
                self.evaluate(e, Some(w));
            }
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
        if matches!(self.state, State::Ended(_)) {
            if self.ended_at.is_none() {
                // Say goodbye so the adapter closes its terminal agent cleanly
                // (killing it outright left a ConnectionReset error in the terminal).
                self.adapter.request("disconnect", json!({}));
                if let Some(p) = &mut self.parent {
                    p.request("disconnect", json!({}));
                }
            }
            let at = *self.ended_at.get_or_insert_with(std::time::Instant::now);
            if at.elapsed().as_secs() >= 2 {
                self.parent = None;
                if let Some(c) = &mut self.adapter.child {
                    let _ = c.kill();
                }
            }
        }
        let msgs: Vec<Value> = self.adapter.rx.try_iter().collect();
        // The first connection still talks (output, the end) once the program has its own.
        let from_parent: Vec<Value> = self.parent.as_ref().map(|p| p.rx.try_iter().collect()).unwrap_or_default();
        for m in &from_parent {
            if m["type"] == "event" && matches!(m["event"].as_str(), Some("terminated" | "exited")) && !matches!(self.state, State::Ended(_)) {
                self.state = State::Ended(None);
                self.frames.clear();
                self.vars.clear();
            }
        }
        let gone = msgs.is_empty()
            && !matches!(self.state, State::Ended(_))
            && (self.adapter.gone() || self.parent.as_mut().is_some_and(Adapter::gone));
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
                    if let Some(Asked::Eval(w)) = what {
                        match w.and_then(|w| self.watches.get_mut(w)) {
                            Some(v) => v.1 = msg,
                            None => self.output.push(msg),
                        }
                        return;
                    }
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
                        let (l, r) = (self.launch.clone(), self.request.clone());
                        self.ask(&r, l, Asked::Launch);
                    }
                    Some(Asked::Eval(w)) => {
                        let v = body["result"].as_str().unwrap_or("").to_string();
                        match w {
                            Some(w) => {
                                if let Some(x) = self.watches.get_mut(w) {
                                    x.1 = v;
                                }
                            }
                            None => self.output.push(v),
                        }
                    }
                    Some(Asked::StackTrace) => {
                        // Runtime internals (node's loader) are marked "deemphasize": left out.
                        let all = body["stackFrames"].as_array().cloned().unwrap_or_default();
                        let own: Vec<&Value> = all.iter().filter(|f| f["source"]["presentationHint"] != "deemphasize").collect();
                        let frames = if own.is_empty() { all.iter().collect() } else { own };
                        self.frames = frames
                            .into_iter()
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
                if cmd == "startDebugging" && self.parent.is_none() {
                    // js-debug: the program gets its own session, on a new connection.
                    self.adapter.send(json!({"type": "response", "request_seq": seq, "command": cmd, "success": true, "body": {}}));
                    let Some(port) = self.port else { return };
                    match Adapter::connect(port, None) {
                        Ok(mut child) => {
                            let id = child.request("initialize", init_args("pwa-node"));
                            self.parent = Some(std::mem::replace(&mut self.adapter, child));
                            self.asked.clear();
                            self.asked.insert(id, Asked::Initialize);
                            self.launch = m["arguments"]["configuration"].clone();
                            self.request = m["arguments"]["request"].as_str().unwrap_or("launch").to_string();
                            self.state = State::Starting;
                        }
                        Err(e) => self.state = State::Ended(Some(e)),
                    }
                    return;
                }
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

fn init_args(adapter_id: &str) -> Value {
    json!({
        "clientID": "ki", "clientName": "KI", "adapterID": adapter_id,
        "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path",
        "supportsVariableType": true, "supportsRunInTerminalRequest": true,
        "supportsStartDebuggingRequest": true,
    })
}

/// A free local port for a debug server.
pub fn free_port() -> Result<u16, String> {
    std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| e.to_string())
}

/// `${workspaceFolder}`, `${file}` and friends in a launch.json value, filled in.
pub fn fill_vars(v: &mut Value, root: &Path, file: Option<&Path>) {
    match v {
        Value::String(s) if s.contains("${") => {
            let f = file.map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            let p = file.map(Path::new);
            let rel = p.and_then(|p| p.strip_prefix(root).ok()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            let dir = p.and_then(Path::parent).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
            let base = p.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let stem = p.and_then(Path::file_stem).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            *s = s
                .replace("${workspaceFolder}", &root.to_string_lossy())
                .replace("${workspaceRoot}", &root.to_string_lossy())
                .replace("${fileDirname}", &dir)
                .replace("${fileBasenameNoExtension}", &stem)
                .replace("${fileBasename}", &base)
                .replace("${relativeFile}", &rel)
                .replace("${file}", &f);
        }
        Value::Array(a) => a.iter_mut().for_each(|x| fill_vars(x, root, file)),
        Value::Object(o) => o.values_mut().for_each(|x| fill_vars(x, root, file)),
        _ => {}
    }
}

/// The first configuration in .vscode/launch.json, if there is one.
pub fn launch_config(root: &Path) -> Option<Value> {
    let t = std::fs::read_to_string(root.join(".vscode").join("launch.json")).ok()?;
    let v: Value = serde_json::from_str(&jsonc(&t)).ok()?;
    v["configurations"].as_array()?.first().cloned()
}

/// JSON with // and /* */ comments and trailing commas (VS Code's .vscode files) made plain.
pub fn jsonc(text: &str) -> String {
    let (mut out, mut chars) = (String::with_capacity(text.len()), text.chars().peekable());
    let mut in_str = false;
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_str = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                while chars.peek().is_some_and(|&c| c != '\n') {
                    chars.next();
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            (',', _) => {
                // A comma before a closing bracket goes.
                let rest: String = chars.clone().collect();
                if !rest.trim_start().starts_with(['}', ']']) {
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// What the Run panel offers to run in the terminal: package.json scripts (with the
/// package manager its lock file names) and .vscode/tasks.json tasks. (label, command)
pub fn tasks(root: &Path) -> Vec<(String, String)> {
    let mut out = vec![];
    let read = |p: &Path| std::fs::read_to_string(root.join(p)).ok().and_then(|t| serde_json::from_str::<Value>(&jsonc(&t)).ok());
    if let Some(pkg) = read(Path::new("package.json"))
        && let Some(scripts) = pkg["scripts"].as_object()
    {
        let pm = if root.join("pnpm-lock.yaml").is_file() {
            "pnpm"
        } else if root.join("yarn.lock").is_file() {
            "yarn"
        } else if root.join("bun.lockb").is_file() || root.join("bun.lock").is_file() {
            "bun"
        } else {
            "npm"
        };
        for name in scripts.keys() {
            out.push((format!("{pm}: {name}"), format!("{pm} run {name}")));
        }
    }
    if let Some(t) = read(&Path::new(".vscode").join("tasks.json")) {
        for task in t["tasks"].as_array().into_iter().flatten() {
            let Some(cmd) = task["command"].as_str() else { continue };
            let args: Vec<String> = task["args"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a.as_str().or_else(|| a["value"].as_str()))
                .map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.to_string() })
                .collect();
            let full = std::iter::once(cmd.to_string()).chain(args).collect::<Vec<_>>().join(" ");
            let label = task["label"].as_str().unwrap_or(cmd).to_string();
            out.push((label, full));
        }
    }
    out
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
    cargo_build_for(root, &["build".to_string()])
}

/// The program a cargo command line would run ("run …" or "test …"), built but not run.
pub fn cargo_build_for(root: &Path, cargo: &[String]) -> Result<PathBuf, String> {
    let mut args: Vec<String> = cargo.to_vec();
    match args.first().map(String::as_str) {
        Some("run") => args[0] = "build".into(),
        Some("test") => args.insert(1, "--no-run".into()),
        _ => {}
    }
    let mut c = Command::new("cargo");
    c.args(&args)
        .arg("--message-format=json-render-diagnostics")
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

    #[test]
    fn launch_json_variables() {
        let root = Path::new("/p");
        let mut v = json!({"program": "${workspaceFolder}/src/${fileBasenameNoExtension}.js", "args": ["${relativeFile}"]});
        fill_vars(&mut v, root, Some(Path::new("/p/src/app.ts")));
        assert_eq!(v["program"], format!("{}/src/app.js", root.display()));
        assert!(v["args"][0].as_str().unwrap().ends_with("app.ts"));
    }

    #[test]
    fn reads_scripts_and_tasks() {
        assert_eq!(jsonc("{\"a\": \"//x\", // note\n /* b */ \"c\": [1, 2,],}"), "{\"a\": \"//x\", \n  \"c\": [1, 2]}");
        let root = std::env::temp_dir().join(format!("ki-tasks-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".vscode")).unwrap();
        std::fs::write(root.join("package.json"), r#"{"scripts": {"dev": "vite", "test": "vitest"}}"#).unwrap();
        std::fs::write(root.join("yarn.lock"), "").unwrap();
        std::fs::write(root.join(".vscode").join("tasks.json"), "{\n // c\n \"tasks\": [{\"label\": \"Build\", \"command\": \"make\", \"args\": [\"all\", \"x y\"]},]}").unwrap();
        let t = tasks(&root);
        assert_eq!(t[0], ("yarn: dev".into(), "yarn run dev".into()));
        assert_eq!(t[2], ("Build".into(), "make all \"x y\"".into()));
        let _ = std::fs::remove_dir_all(&root);
    }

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
        let agents = std::cell::RefCell::new(vec![]);
        let wait = |s: &mut Session, f: &dyn Fn(&Session) -> bool| {
            for _ in 0..300 {
                s.tick();
                for r in s.run_requests.drain(..) {
                    // what KI's terminal would run
                    agents.borrow_mut().push(Command::new("cmd").args(["/d", "/c", &r]).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap());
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
        // The terminal agent ends cleanly: no ConnectionReset, exit code 0.
        for _ in 0..40 {
            s.tick();
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        for a in agents.into_inner() {
            let out = a.wait_with_output().unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && err.trim().is_empty(), "agent: {:?} {err}", out.status);
        }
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
