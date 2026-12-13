//! VS Code extensions, run by VS Code's own extension host (VSCodium's MIT build, with its own
//! Node). KI plays the part of VS Code's window: it starts the host, hands it the installed
//! extensions, the folder and the settings, and answers what the extensions ask of the window.
//!
//! The wire: the host talks over a named pipe; a tiny Node shim (`SHIM`) owns the pipe and
//! relays it over stdio, so KI only deals with a child process, as with language servers.
//! On the pipe, every message is a 13-byte frame (type, id, ack, length) then its bytes;
//! inside regular frames are RPC calls to services numbered by `exthost_ids.txt`.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

/// The host's services in protocol order: service n is line n (from 1).
const IDS: &str = include_str!("exthost_ids.txt");

/// Owns the pipe the host connects to and relays it over stdin/stdout, then starts the host.
const SHIM: &str = r#"const net = require('net'), cp = require('child_process'), path = require('path'), os = require('os');
const pipe = process.platform === 'win32' ? '\\\\.\\pipe\\ki-exthost-' + process.pid : path.join(os.tmpdir(), 'ki-exthost-' + process.pid + '.sock');
net.createServer(s => {
  process.stdin.pipe(s); s.pipe(process.stdout);
  s.on('close', () => process.exit(0));
}).listen(pipe, () => {
  const h = cp.spawn(process.execPath, [path.join(__dirname, 'out', 'bootstrap-fork.js'), '--type=extensionHost'], {
    env: { ...process.env, VSCODE_EXTHOST_IPC_HOOK: pipe, VSCODE_ESM_ENTRYPOINT: 'vs/workbench/api/node/extensionHostProcess',
      VSCODE_HANDLES_UNCAUGHT_ERRORS: 'true',
      VSCODE_NLS_CONFIG: JSON.stringify({ userLocale: 'en', osLocale: 'en', resolvedLanguage: 'en', defaultMessagesFile: path.join(__dirname, 'out', 'nls.messages.json') }) },
    stdio: ['ignore', 'ignore', 'inherit'] });
  h.on('exit', c => process.exit(c || 0));
});
process.stdin.on('end', () => process.exit(0));
"#;

/// An installed extension: its folder and package.json.
#[derive(Clone, Debug)]
pub struct Ext {
    pub dir: PathBuf,
    pub manifest: Value,
}

impl Ext {
    /// "publisher.name", as VS Code names it.
    pub fn id(&self) -> String {
        format!(
            "{}.{}",
            self.manifest["publisher"].as_str().unwrap_or(""),
            self.manifest["name"].as_str().unwrap_or("")
        )
    }
}

/// What the host said.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// An extension asks the window for something; answer with `reply`.
    Call {
        req: u32,
        service: String,
        method: String,
        args: Vec<Value>,
    },
    /// The answer to one of KI's calls (`None`: nothing, or an error).
    Reply { req: u32, value: Option<Value> },
}

struct Wire {
    stdin: ChildStdin,
    out_id: u32,
}

impl Wire {
    fn regular(&mut self, ack: u32, data: &[u8]) -> std::io::Result<()> {
        self.out_id += 1;
        self.stdin.write_all(&frame(1, self.out_id, ack, data))?;
        self.stdin.flush()
    }
}

pub struct Host {
    child: Child,
    wire: Arc<Mutex<Wire>>,
    in_id: Arc<AtomicU32>,
    /// The host has its startup data; calls made before wait in `queued`, since the first
    /// message it reads is taken as that data.
    ready: Arc<std::sync::atomic::AtomicBool>,
    queued: Vec<Vec<u8>>,
    rx: mpsc::Receiver<Event>,
    next_req: u32,
    /// What to send once a call is answered (an extension activated, then its command runs).
    then: HashMap<u32, (&'static str, &'static str, Value)>,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

impl Host {
    /// Starts the host in `host_dir` (the unpacked download) for the folder `root`, with `exts`.
    /// `config`: the extensions' settings, from `configuration`.
    pub fn start(
        host_dir: &Path,
        root: &Path,
        exts: &[Ext],
        config: Value,
        log: &Path,
    ) -> Result<Host, String> {
        let shim = host_dir.join("ki-host.cjs");
        std::fs::write(&shim, SHIM).map_err(|e| e.to_string())?;
        let node = host_dir.join(if cfg!(windows) { "node.exe" } else { "node" });
        let mut cmd = Command::new(&node);
        cmd.arg(&shim)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(
                std::fs::File::create(log)
                    .map(Stdio::from)
                    .unwrap_or(Stdio::null()),
            );
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // no console window
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("{}: {e}", node.display()))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let mut stdout = child.stdout.take().ok_or("no stdout")?;
        let wire = Arc::new(Mutex::new(Wire { stdin, out_id: 0 }));
        let in_id = Arc::new(AtomicU32::new(0));
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let init = serde_json::to_vec(&init_data(host_dir, root, exts)).unwrap();
        let startup = startup_calls(root, config);
        {
            let (wire, in_id, ready) = (wire.clone(), in_id.clone(), ready.clone());
            std::thread::spawn(move || {
                let mut head = [0u8; 13];
                while stdout.read_exact(&mut head).is_ok() {
                    let (kind, id) = (head[0], u32::from_be_bytes(head[1..5].try_into().unwrap()));
                    let len = u32::from_be_bytes(head[9..13].try_into().unwrap()) as usize;
                    let mut data = vec![0u8; len];
                    if stdout.read_exact(&mut data).is_err() {
                        break;
                    }
                    if kind != 1 || id <= in_id.load(Ordering::SeqCst) {
                        continue;
                    }
                    in_id.store(id, Ordering::SeqCst);
                    let ack = id;
                    let mut w = wire.lock().unwrap();
                    match data.as_slice() {
                        // Ready: it wants the extensions, folder and settings.
                        [2] => {
                            let _ = w.regular(ack, &init);
                        }
                        // Initialized: tell it the settings and folder, then start what starts.
                        [1] => {
                            for (i, (service, method, args)) in startup.iter().enumerate() {
                                let _ = w.regular(
                                    ack,
                                    &request(
                                        u32::MAX - i as u32,
                                        service_id(service),
                                        method,
                                        args,
                                        false,
                                    ),
                                );
                            }
                            ready.store(true, Ordering::SeqCst);
                        }
                        _ => {
                            drop(w);
                            if let Some(ev) = decode(&data)
                                && tx.send(ev).is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            });
        }
        {
            // Both sides send a keep-alive every 5 s; it also carries the ack.
            let (wire, in_id) = (wire.clone(), in_id.clone());
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(5));
                    let mut w = wire.lock().unwrap();
                    if w.stdin
                        .write_all(&frame(9, 0, in_id.load(Ordering::SeqCst), &[]))
                        .and_then(|_| w.stdin.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        Ok(Host {
            child,
            wire,
            in_id,
            ready,
            queued: vec![],
            rx,
            next_req: 1,
            then: HashMap::new(),
        })
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Calls `method` on the host's `service`; the answer comes back as a Reply with this id.
    pub fn call(&mut self, service: &str, method: &str, args: Value) -> u32 {
        self.send(service, method, args, false)
    }

    /// Like `call`, for methods whose last parameter is a CancellationToken (providers):
    /// the host adds the token itself.
    pub fn ask(&mut self, service: &str, method: &str, args: Value) -> u32 {
        self.send(service, method, args, true)
    }

    fn send(&mut self, service: &str, method: &str, args: Value, cancel: bool) -> u32 {
        let req = self.next_req;
        self.next_req += 1;
        self.queued
            .push(request(req, service_id(service), method, &args, cancel));
        self.flush();
        req
    }

    /// Sends the calls waiting for the host to be ready, once it is.
    fn flush(&mut self) {
        if self.queued.is_empty() || !self.ready.load(Ordering::SeqCst) {
            return;
        }
        let ack = self.in_id.load(Ordering::SeqCst);
        let mut w = self.wire.lock().unwrap();
        for m in self.queued.drain(..) {
            let _ = w.regular(ack, &m);
        }
    }

    /// Answers the host's call `req` (`None`: nothing, VS Code's `undefined`).
    pub fn reply(&mut self, req: u32, value: Option<Value>) {
        let ack = self.in_id.load(Ordering::SeqCst);
        let _ = self
            .wire
            .lock()
            .unwrap()
            .regular(ack, &reply_ok(req, value.as_ref()));
    }

    /// Runs an extension's command, starting the extension first if it waits for it.
    pub fn run_command(&mut self, id: &str, args: Vec<Value>) {
        let req = self.call(
            "ExtHostExtensionService",
            "$activateByEvent",
            json!([format!("onCommand:{id}"), 0]),
        );
        let mut all = vec![json!(id)];
        all.extend(args);
        self.then.insert(req, ("ExtHostCommands", "$executeContributedCommand", Value::Array(all)));
    }

    /// What the host said since last time.
    pub fn poll(&mut self) -> Vec<Event> {
        self.flush();
        let evs: Vec<Event> = self.rx.try_iter().collect();
        for ev in &evs {
            if let Event::Reply { req, .. } = ev
                && let Some((service, method, args)) = self.then.remove(req)
            {
                self.call(service, method, args);
            }
        }
        evs
    }
}

/// A frame: type, id, ack, length, then `data`.
fn frame(kind: u8, id: u32, ack: u32, data: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(13 + data.len());
    v.push(kind);
    v.extend(id.to_be_bytes());
    v.extend(ack.to_be_bytes());
    v.extend((data.len() as u32).to_be_bytes());
    v.extend(data);
    v
}

fn service_id(name: &str) -> u8 {
    IDS.lines()
        .position(|l| l.trim() == name)
        .map_or(0, |i| i as u8 + 1)
}

fn service_name(id: u8) -> String {
    IDS.lines()
        .nth((id as usize).wrapping_sub(1))
        .unwrap_or("?")
        .trim()
        .to_string()
}

/// A call with JSON arguments.
fn request(req: u32, service: u8, method: &str, args: &Value, cancel: bool) -> Vec<u8> {
    let (m, a) = (method.as_bytes(), args.to_string().into_bytes());
    // 1: JSON args; 2: the same, and the host passes a CancellationToken last.
    let mut v = vec![if cancel { 2u8 } else { 1u8 }];
    v.extend(req.to_be_bytes());
    v.push(service);
    v.push(m.len() as u8);
    v.extend(m);
    v.extend((a.len() as u32).to_be_bytes());
    v.extend(a);
    v
}

fn reply_ok(req: u32, value: Option<&Value>) -> Vec<u8> {
    match value {
        None => {
            let mut v = vec![7u8];
            v.extend(req.to_be_bytes());
            v
        }
        Some(x) => {
            let s = x.to_string().into_bytes();
            let mut v = vec![9u8];
            v.extend(req.to_be_bytes());
            v.extend((s.len() as u32).to_be_bytes());
            v.extend(s);
            v
        }
    }
}

/// Reads one RPC message; acknowledgements and cancellations come back as None.
fn decode(d: &[u8]) -> Option<Event> {
    let mut r = Reader { d, at: 0 };
    let kind = r.u8()?;
    let req = r.u32()?;
    match kind {
        1..=4 => {
            let service = service_name(r.u8()?);
            let n = r.u8()? as usize;
            let method = String::from_utf8_lossy(r.take(n)?).into_owned();
            let args = if kind <= 2 {
                let n = r.u32()? as usize;
                serde_json::from_slice::<Vec<Value>>(r.take(n)?).ok()?
            } else {
                (0..r.u8()?)
                    .map(|_| r.mixed())
                    .collect::<Option<Vec<_>>>()?
            };
            Some(Event::Call {
                req,
                service,
                method,
                args,
            })
        }
        7 | 12 => Some(Event::Reply { req, value: None }),
        8 => Some(Event::Reply {
            req,
            value: Some(Value::Null),
        }),
        9 | 10 => {
            if kind == 10 {
                r.u32()?;
            }
            let n = r.u32()? as usize;
            Some(Event::Reply {
                req,
                value: serde_json::from_slice(r.take(n)?).ok(),
            })
        }
        11 => Some(Event::Reply { req, value: None }),
        _ => None,
    }
}

struct Reader<'a> {
    d: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.d.get(self.at..self.at + n)?;
        self.at += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    /// One argument of a mixed call: JSON, bytes (not read), JSON with bytes, or undefined.
    fn mixed(&mut self) -> Option<Value> {
        match self.u8()? {
            1 => {
                let n = self.u32()? as usize;
                serde_json::from_slice(self.take(n)?).ok()
            }
            2 => {
                let n = self.u32()? as usize;
                self.take(n)?;
                Some(Value::Null)
            }
            3 => {
                let count = self.u32()?;
                let n = self.u32()? as usize;
                let v = serde_json::from_slice(self.take(n)?).ok();
                for _ in 0..count {
                    let n = self.u32()? as usize;
                    self.take(n)?;
                }
                v
            }
            _ => Some(Value::Null),
        }
    }
}

/// A file URI as VS Code sends it.
pub fn uri(p: &Path) -> Value {
    let s = p.to_string_lossy().replace('\\', "/");
    let path = if s.starts_with('/') {
        s
    } else {
        format!("/{s}")
    };
    json!({ "$mid": 1, "scheme": "file", "path": path })
}

fn ident(id: &str) -> Value {
    json!({ "value": id, "_lower": id.to_lowercase() })
}

/// When each extension wants to start: what it says, plus what VS Code adds by itself
/// (its commands start it).
fn activation_events(m: &Value) -> Vec<String> {
    let mut v: Vec<String> = m["activationEvents"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e.as_str().map(String::from))
        .collect();
    for c in m
        .pointer("/contributes/commands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(id) = c["command"].as_str() {
            v.push(format!("onCommand:{id}"));
        }
    }
    v
}

fn init_data(host_dir: &Path, root: &Path, exts: &[Ext]) -> Value {
    let store = crate::settings::data_dir().join("exthost");
    let descs: Vec<Value> = exts
        .iter()
        .map(|e| {
            let mut d = e.manifest.clone();
            d["identifier"] = ident(&e.id());
            d["isBuiltin"] = json!(false);
            d["isUserBuiltin"] = json!(false);
            d["isUnderDevelopment"] = json!(false);
            d["extensionLocation"] = uri(&e.dir);
            d["targetPlatform"] = json!("undefined");
            d["preRelease"] = json!(false);
            d
        })
        .collect();
    let events: serde_json::Map<String, Value> = exts
        .iter()
        .map(|e| (e.id(), json!(activation_events(&e.manifest))))
        .collect();
    json!({
        "version": "1.143.1", "quality": "stable", "parentPid": std::process::id(),
        "environment": {
            "isExtensionDevelopmentDebug": false, "appName": "KI", "appHost": "desktop", "appRoot": uri(host_dir),
            "appLanguage": "en", "isExtensionTelemetryLoggingOnly": false, "appUriScheme": "ki",
            "globalStorageHome": uri(&store.join("global")), "workspaceStorageHome": uri(&store.join("workspace")),
        },
        "workspace": { "id": workspace_id(root), "name": folder_name(root) },
        "extensions": {
            "versionId": 1, "allExtensions": descs, "activationEvents": events,
            "myExtensions": exts.iter().map(|e| ident(&e.id())).collect::<Vec<_>>(),
        },
        "telemetryInfo": { "sessionId": "ki", "machineId": "ki", "sqmId": "", "devDeviceId": "", "firstSessionDate": "2026-01-01" },
        "logLevel": 3, "loggers": [], "logsLocation": uri(&store.join("logs")), "autoStart": true,
        "remote": { "isRemote": false, "connectionData": null },
        "consoleForward": { "includeStack": false, "logNative": false }, "uiKind": 1,
    })
}

fn folder_name(root: &Path) -> String {
    root.file_name()
        .map_or("folder".into(), |n| n.to_string_lossy().into_owned())
}

fn workspace_id(root: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// Every setting the extensions declare, with its default (Null when it has none).
pub fn declared(exts: &[Ext]) -> Vec<(String, Value)> {
    let mut out = vec![];
    for e in exts {
        let conf = &e.manifest["contributes"]["configuration"];
        let parts: Vec<&Value> = match conf {
            Value::Array(a) => a.iter().collect(),
            v => vec![v],
        };
        for (key, p) in parts
            .iter()
            .filter_map(|c| c["properties"].as_object())
            .flatten()
        {
            out.push((key.clone(), p.get("default").cloned().unwrap_or(Value::Null)));
        }
    }
    out
}

/// Dotted keys and values as VS Code's configuration model ({"a": {"b": v}}).
fn model<'a>(pairs: impl IntoIterator<Item = (&'a String, &'a Value)>) -> Value {
    let mut contents = json!({});
    let mut keys = vec![];
    for (key, v) in pairs {
        let mut at = &mut contents;
        let names: Vec<&str> = key.split('.').collect();
        for n in &names[..names.len() - 1] {
            if !at[*n].is_object() {
                at[*n] = json!({});
            }
            at = &mut at[*n];
        }
        at[names[names.len() - 1]] = v.clone();
        keys.push(key.clone());
    }
    json!({ "contents": contents, "keys": keys, "overrides": [] })
}

/// The extensions' settings for the host: their defaults, then the user's values and the
/// project's (each a map of dotted key to value, taken only for keys an extension declares).
pub fn configuration(
    exts: &[Ext],
    user: &serde_json::Map<String, Value>,
    project: &serde_json::Map<String, Value>,
) -> Value {
    let decl = declared(exts);
    let ours = |m: &serde_json::Map<String, Value>| {
        let m: Vec<(&String, &Value)> = m.iter().filter(|(k, _)| decl.iter().any(|d| &d.0 == *k)).collect();
        model(m)
    };
    let defaults = model(decl.iter().filter(|d| !d.1.is_null()).map(|(k, v)| (k, v)));
    let empty = json!({ "contents": {}, "keys": [], "overrides": [] });
    json!({
        "defaults": defaults, "policy": empty, "application": empty, "userLocal": ours(user),
        "userRemote": empty, "workspace": ours(project), "folders": [], "configurationScopes": [],
    })
}

/// Sent once the host is up: settings, the folder, then the start of every extension
/// that starts with the window.
fn startup_calls(root: &Path, config: Value) -> Vec<(&'static str, &'static str, Value)> {
    vec![
        (
            "ExtHostConfiguration",
            "$initializeConfiguration",
            json!([config]),
        ),
        (
            "ExtHostWorkspace",
            "$initializeWorkspace",
            json!([{
            "id": workspace_id(root), "name": folder_name(root),
            "folders": [{ "uri": uri(root), "name": folder_name(root), "index": 0 }],
        }, true]),
        ),
        (
            "ExtHostExtensionService",
            "$activateByEvent",
            json!(["*", 0]),
        ),
        (
            "ExtHostExtensionService",
            "$activateByEvent",
            json!(["onStartupFinished", 0]),
        ),
    ]
}

/// The codicon `name` ("clock", as extensions write `$(clock)`) as an SVG. Every codicon,
/// aliases included, is embedded: `names.txt` maps names to glyph codes, `icons.txt` codes to SVGs.
pub fn codicon(name: &str) -> Option<&'static str> {
    let code = include_str!("../assets/codicons/names.txt")
        .lines()
        .find_map(|l| l.split_once(' ').filter(|(n, _)| *n == name))?
        .1
        .trim();
    include_str!("../assets/codicons/icons.txt")
        .lines()
        .find_map(|l| l.split_once('\t').filter(|(c, _)| *c == code))
        .map(|(_, svg)| svg.trim())
}

/// Codicon references in a status text, `$(name)`, split out: (icon or None, text) pieces.
pub fn icon_text(s: &str) -> Vec<(Option<String>, String)> {
    let mut out = vec![];
    let mut rest = s;
    while let Some(i) = rest.find("$(") {
        let Some(j) = rest[i..].find(')') else { break };
        if i > 0 {
            out.push((None, rest[..i].to_string()));
        }
        // "$(sync~spin)" spins in VS Code; the name is before the "~".
        let name = rest[i + 2..i + j]
            .split('~')
            .next()
            .unwrap_or("")
            .to_string();
        out.push((Some(name), String::new()));
        rest = &rest[i + j + 1..];
    }
    if !rest.is_empty() {
        out.push((None, rest.to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaks_the_wire() {
        assert_eq!(service_id("MainThreadAuthentication"), 1);
        assert_eq!(
            service_name(service_id("ExtHostCommands")),
            "ExtHostCommands"
        );
        let f = frame(1, 7, 3, b"ab");
        assert_eq!(f, [1, 0, 0, 0, 7, 0, 0, 0, 3, 0, 0, 0, 2, b'a', b'b']);
        // A call KI sends reads back as the same call.
        let r = request(
            5,
            service_id("MainThreadCommands"),
            "$registerCommand",
            &json!(["x.y"]),
            false,
        );
        assert_eq!(
            decode(&r),
            Some(Event::Call {
                req: 5,
                service: "MainThreadCommands".into(),
                method: "$registerCommand".into(),
                args: vec![json!("x.y")]
            })
        );
        // Replies: empty, and JSON.
        assert_eq!(
            decode(&reply_ok(9, None)),
            Some(Event::Reply {
                req: 9,
                value: None
            })
        );
        assert_eq!(
            decode(&reply_ok(9, Some(&json!("hi")))),
            Some(Event::Reply {
                req: 9,
                value: Some(json!("hi"))
            })
        );
        // A mixed call: a JSON argument, then undefined.
        let mut m = vec![3u8, 0, 0, 0, 4, service_id("MainThreadStatusBar"), 9];
        m.extend(b"$setEntry");
        m.push(2);
        m.extend([1, 0, 0, 0, 3]);
        m.extend(b"\"a\"");
        m.push(4);
        assert_eq!(
            decode(&m),
            Some(Event::Call {
                req: 4,
                service: "MainThreadStatusBar".into(),
                method: "$setEntry".into(),
                args: vec![json!("a"), Value::Null]
            })
        );
    }

    /// Runs a real host: KI_EXTHOST=<unpacked host> KI_EXT=<extension folder> cargo test -- --ignored host_runs
    #[test]
    #[ignore]
    fn host_runs() {
        let (Ok(host), Ok(ext)) = (std::env::var("KI_EXTHOST"), std::env::var("KI_EXT")) else {
            return;
        };
        let dir = PathBuf::from(ext);
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("package.json")).unwrap())
                .unwrap();
        let log = std::env::temp_dir().join("ki-exthost-test.log");
        let mut h = Host::start(
            Path::new(&host),
            &dir,
            &[Ext {
                dir: dir.clone(),
                manifest,
            }],
            configuration(&[], &Default::default(), &Default::default()),
            &log,
        )
        .unwrap();
        let mut seen = vec![];
        let mut ran = false;
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            for ev in h.poll() {
                if let Event::Call {
                    req,
                    service,
                    method,
                    args,
                } = &ev
                {
                    seen.push(format!("{service}.{method}"));
                    let answer = match method.as_str() {
                        "$getInitialState" => Some(json!({ "isFocused": true, "isActive": true })),
                        "$getTools" => Some(json!([])),
                        _ => None,
                    };
                    h.reply(*req, answer);
                    if method == "$registerCommand" && args[0] == "demo.hello" && !ran {
                        ran = true;
                        h.run_command("demo.hello", vec![]);
                    }
                }
                if let Event::Reply { value: Some(v), .. } = &ev
                    && v == "hi"
                {
                    seen.push("ran".into());
                }
            }
            if seen.iter().any(|s| s == "ran") {
                break;
            }
        }
        assert!(
            seen.iter()
                .any(|s| s == "MainThreadMessageService.$showMessage"),
            "{seen:?}"
        );
        assert!(seen.iter().any(|s| s == "ran"), "{seen:?}");
    }

    /// A real Open VSX extension: KI_EXTHOST=<unpacked host> KI_VSIX=<.vsix url> cargo test -- --ignored open_vsx_runs
    #[test]
    #[ignore]
    fn open_vsx_runs() {
        let (Ok(host), Ok(url)) = (std::env::var("KI_EXTHOST"), std::env::var("KI_VSIX")) else {
            return;
        };
        let tmp = std::env::temp_dir().join(format!("ki-vsix-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        crate::servers::fetch(&url, &tmp.join("x.vsix")).unwrap();
        crate::servers::unpack(&tmp.join("x.vsix"), &tmp).unwrap();
        let dir = tmp.join("extension");
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("package.json")).unwrap())
                .unwrap();
        let log = std::env::temp_dir().join("ki-exthost-vsx.log");
        let mut h = Host::start(Path::new(&host), &tmp, &[Ext { dir, manifest }], configuration(&[], &Default::default(), &Default::default()), &log).unwrap();
        let mut seen = vec![];
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(100));
            for ev in h.poll() {
                if let Event::Call {
                    req,
                    service,
                    method,
                    args,
                } = ev
                {
                    seen.push(format!(
                        "{service}.{method} {}",
                        Value::Array(args)
                            .to_string()
                            .chars()
                            .take(160)
                            .collect::<String>()
                    ));
                    let answer = match method.as_str() {
                        "$getInitialState" => Some(json!({ "isFocused": true, "isActive": true })),
                        "$getTools" => Some(json!([])),
                        _ => None,
                    };
                    h.reply(req, answer);
                }
            }
        }
        let _ = std::fs::remove_dir_all(&tmp);
        for s in &seen {
            println!("{s}");
        }
        assert!(
            seen.iter()
                .any(|s| s.starts_with("MainThreadExtensionService.$onDidActivateExtension")),
            "never activated"
        );
    }

    #[test]
    fn reads_extensions() {
        let e = Ext {
            dir: PathBuf::from("C:/x"),
            manifest: json!({ "publisher": "Pub", "name": "thing", "activationEvents": ["onLanguage:rust"],
                "contributes": { "commands": [{ "command": "thing.go" }],
                    "configuration": { "properties": { "thing.size": { "default": 3 }, "thing.deep.on": { "default": true } } } } }),
        };
        assert_eq!(e.id(), "Pub.thing");
        assert_eq!(
            activation_events(&e.manifest),
            ["onLanguage:rust", "onCommand:thing.go"]
        );
        // Defaults, then the user's value for a declared key; undeclared keys stay out.
        let user = json!({ "thing.size": 5, "editor.font_size": 14 });
        let c = configuration(&[e], user.as_object().unwrap(), &serde_json::Map::new());
        assert_eq!(
            c["defaults"]["contents"],
            json!({ "thing": { "size": 3, "deep": { "on": true } } })
        );
        assert_eq!(c["userLocal"]["contents"], json!({ "thing": { "size": 5 } }));
        assert_eq!(uri(Path::new("C:\\a\\b"))["path"], "/C:/a/b");
        assert!(codicon("clock").is_some_and(|s| s.starts_with("<svg")));
        assert_eq!(codicon("clock"), codicon("history"));
        assert_eq!(codicon("nope"), None);
        assert_eq!(
            icon_text("$(sync~spin) Go"),
            [(Some("sync".into()), String::new()), (None, " Go".into())]
        );
    }
}
