//! A small language-server client (JSON-RPC over stdio).
//! Requests carry an id; replies and server notifications come back through `poll`.

use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
};

use crate::markdown::{self, Block, Rich};
use serde_json::{Value, json};

pub enum Msg {
    Reply { id: u64, result: Value },
    Note { method: String, params: Value },
}

pub struct Client {
    child: Child,
    stdin: ChildStdin,
    rx: mpsc::Receiver<Value>,
    next_id: u64,
    pub ready: bool,
    /// The server wants to be asked for problems (textDocument/diagnostic).
    pub pull: bool,
    /// What the server said it can do.
    pub caps: Value,
    /// Requests sent before the server finished starting.
    queued: Vec<Value>,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

impl Client {
    /// Starts `program` for the folder `root` and asks it to initialize.
    pub fn start(program: &Path, args: &[String], root: &Path) -> Result<Self, String> {
        Self::start_with(program, args, root, Value::Null)
    }

    /// `start`, with the server's own `initializationOptions`.
    pub fn start_with(program: &Path, args: &[String], root: &Path, init: Value) -> Result<Self, String> {
        let mut cmd = Command::new(program);
        // A remote server (over wsl or ssh) moves to its folder itself.
        if crate::exthost::remote().is_none() {
            cmd.current_dir(root);
        }
        // A remote server's setup and errors go to `lsp-remote.log` in the data folder.
        let err = match crate::exthost::remote() {
            Some(_) => std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(crate::settings::data_dir().join("lsp-remote.log"))
                .map(Stdio::from)
                .unwrap_or(Stdio::null()),
            None => Stdio::null(),
        };
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(err);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // no console window
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("{}: {e}", program.display()))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            while let Some(v) = read_message(&mut r) {
                if tx.send(v).is_err() {
                    break;
                }
            }
        });
        let mut c = Self {
            child,
            stdin,
            rx,
            next_id: 1,
            ready: false,
            pull: false,
            caps: Value::Null,
            queued: vec![],
        };
        let uri = uri(root);
        c.send(&json!({
            "jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": {
                // Node servers quit when this process is gone, and KI's id means nothing on
                // another machine.
                "processId": crate::exthost::remote().is_none().then(std::process::id),
                "rootUri": uri,
                "workspaceFolders": [{ "uri": uri, "name": "root" }],
                "initializationOptions": init,
                "capabilities": {
                    "window": { "workDoneProgress": true, "showDocument": { "support": true } },
                    "textDocument": {
                        "synchronization": { "didSave": true },
                        "completion": { "completionItem": { "snippetSupport": true,
                            "resolveSupport": { "properties": ["additionalTextEdits", "detail", "documentation"] } } },
                        "hover": { "contentFormat": ["markdown", "plaintext"] },
                        "definition": {},
                        "implementation": {},
                        "typeDefinition": {},
                        "callHierarchy": {},
                        "codeAction": {
                            "codeActionLiteralSupport": { "codeActionKind": { "valueSet": [
                                "", "quickfix", "refactor", "refactor.extract", "refactor.inline",
                                "refactor.rewrite", "source", "source.organizeImports"] } },
                            "resolveSupport": { "properties": ["edit"] },
                            "dataSupport": true
                        },
                        "signatureHelp": { "signatureInformation": {
                            "parameterInformation": { "labelOffsetSupport": true } } },
                        "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                        "rename": { "prepareSupport": false },
                        "publishDiagnostics": {},
                        "diagnostic": {},
                        "inlayHint": {},
                        "foldingRange": { "lineFoldingOnly": true },
                        "codeLens": {},
                        "semanticTokens": { "requests": { "full": true }, "formats": ["relative"],
                            "tokenTypes": ["namespace", "type", "class", "enum", "interface", "struct",
                                "typeParameter", "parameter", "variable", "property", "enumMember", "event",
                                "function", "method", "macro", "keyword", "modifier", "comment", "string",
                                "number", "regexp", "operator", "decorator"],
                            "tokenModifiers": [] }
                    },
                    "experimental": { "commands": { "commands": [
                        "rust-analyzer.runSingle", "rust-analyzer.debugSingle", "rust-analyzer.showReferences", "rust-analyzer.gotoLocation"] } },
                    "workspace": { "workspaceEdit": { "documentChanges": true }, "applyEdit": true,
                                   "diagnostics": { "refreshSupport": true },
                                   "inlayHint": { "refreshSupport": true },
                                   "codeLens": { "refreshSupport": true },
                                   "semanticTokens": { "refreshSupport": true } }
                }
            }
        }));
        Ok(c)
    }

    fn send(&mut self, v: &Value) {
        let body = v.to_string();
        let _ = write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len());
        let _ = self.stdin.flush();
    }

    /// Sends a request; its reply comes back from `poll` with the returned id.
    pub fn request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let v = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if self.ready {
            self.send(&v);
        } else {
            self.queued.push(v);
        }
        id
    }

    pub fn notify(&mut self, method: &str, params: Value) {
        let v = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        if self.ready {
            self.send(&v);
        } else {
            self.queued.push(v);
        }
    }

    /// What arrived since the last call. Answers the server's own requests.
    pub fn poll(&mut self) -> Vec<Msg> {
        let mut out = vec![];
        while let Ok(v) = self.rx.try_recv() {
            let id = v.get("id").and_then(Value::as_u64);
            match (id, v.get("method").and_then(Value::as_str)) {
                // the server asks something: settings, progress tokens. "Nothing" works.
                // an edit from a command we ran (quick fixes): hand it on, say it was applied
                (_, Some("workspace/applyEdit")) if v.get("id").is_some() => {
                    self.send(
                        &json!({ "jsonrpc": "2.0", "id": v["id"], "result": { "applied": true } }),
                    );
                    out.push(Msg::Note {
                        method: "workspace/applyEdit".into(),
                        params: v["params"].clone(),
                    });
                }
                // Open a page (Copilot's sign-in): handed on to be opened.
                (_, Some(m @ ("window/showDocument" | "window/showMessageRequest"))) if v.get("id").is_some() => {
                    let result = if m == "window/showDocument" { json!({ "success": true }) } else { Value::Null };
                    self.send(&json!({ "jsonrpc": "2.0", "id": v["id"], "result": result }));
                    out.push(Msg::Note { method: m.to_string(), params: v["params"].clone() });
                }
                (_, Some(method)) if v.get("id").is_some() => {
                    let n = v["params"]["items"].as_array().map_or(0, Vec::len);
                    let result = if method == "workspace/configuration" {
                        Value::Array(vec![Value::Null; n])
                    } else {
                        Value::Null
                    };
                    self.send(&json!({ "jsonrpc": "2.0", "id": v["id"], "result": result }));
                    // "Ask me for problems again" (the project finished loading, a file changed).
                    if method.ends_with("/refresh") {
                        out.push(Msg::Note { method: method.to_string(), params: Value::Null });
                    }
                }
                (_, Some(method)) => out.push(Msg::Note {
                    method: method.to_string(),
                    params: v["params"].clone(),
                }),
                (Some(0), None) => {
                    self.ready = true;
                    let p = &v["result"]["capabilities"]["diagnosticProvider"];
                    self.pull = p.is_object() || p == true;
                    self.caps = v["result"]["capabilities"].clone();
                    self.send(&json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));
                    for q in std::mem::take(&mut self.queued) {
                        self.send(&q);
                    }
                    // Files opened before this reply were never asked for their problems.
                    out.push(Msg::Note { method: "initialized".into(), params: Value::Null });
                }
                (Some(id), None) => out.push(Msg::Reply {
                    id,
                    result: v.get("result").cloned().unwrap_or(Value::Null),
                }),
                _ => {}
            }
        }
        out
    }

    /// False once the server has stopped.
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

/// One message: `Content-Length` headers, a blank line, then that many bytes of JSON.
fn read_message(r: &mut impl BufRead) -> Option<Value> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.strip_prefix("Content-Length:") {
            len = n.trim().parse().ok();
        }
    }
    let mut body = vec![0; len?];
    r.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

// ---------- files and positions ----------

/// `file:///D:/a%20b/c.rs` for `D:\a b\c.rs`.
pub fn uri(path: &Path) -> String {
    // A remote machine's server knows its own paths.
    let s = match crate::exthost::remote() {
        Some(r) => r.there(&path.to_string_lossy()),
        None => path.to_string_lossy().replace('\\', "/"),
    };
    let mut out = String::from(if s.starts_with('/') {
        "file://"
    } else {
        "file:///"
    });
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => {
                out.push(b as char)
            }
            _ => out += &format!("%{b:02X}"),
        }
    }
    out
}

pub fn path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(b) = rest
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    let s = String::from_utf8(out).ok()?;
    if s.starts_with('/')
        && let Some(p) = crate::exthost::local_path(&s)
    {
        return Some(p);
    }
    // "/D:/x" on Windows
    let s = match s.as_bytes() {
        [b'/', _, b':', ..] => &s[1..],
        _ => &s,
    };
    Some(PathBuf::from(s.replace('/', std::path::MAIN_SEPARATOR_STR)))
}

/// The same file? Windows paths ignore case, and servers lowercase drive letters.
pub fn same_file(a: &Path, b: &Path) -> bool {
    file_key(a) == file_key(b)
}

/// A path spelled one way: lowercase, backslashes on Windows.
pub fn file_key(p: &Path) -> String {
    let s = p.to_string_lossy().to_lowercase();
    if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s
    }
}

/// UTF-16 column of char column `col` in `line`.
pub fn col16(line: &str, col: usize) -> usize {
    line.chars().take(col).map(char::len_utf16).sum()
}

/// Char column of UTF-16 column `c16` in `line`.
pub fn col_from16(line: &str, c16: usize) -> usize {
    let mut n = 0;
    for (i, c) in line.chars().enumerate() {
        if n >= c16 {
            return i;
        }
        n += c.len_utf16();
    }
    line.chars().count()
}

/// `{line, character}` from a JSON position.
pub fn pos(v: &Value) -> (usize, usize) {
    (
        v["line"].as_u64().unwrap_or(0) as usize,
        v["character"].as_u64().unwrap_or(0) as usize,
    )
}

/// A hover answer as blocks to draw. Rules between its parts are dropped.
pub fn hover_blocks(result: &Value) -> Vec<Block> {
    fn part(v: &Value, out: &mut Vec<Block>) {
        let text = v["value"].as_str().unwrap_or("").trim();
        match v {
            Value::Array(a) => a.iter().for_each(|v| part(v, out)),
            Value::String(s) => out.extend(markdown::parse(s, &|_| None)),
            _ if text.is_empty() => {}
            // The old {language, value} pair is code.
            _ if v["language"].is_string() => {
                let lang = v["language"].as_str().unwrap_or("").to_string();
                let ink = markdown::lang_of(&lang).map_or(vec![], |l| crate::syntax::highlight(l, text));
                out.push(Block::Code { lang, text: text.into(), ink });
            }
            _ if v["kind"] == "plaintext" => out.push(Block::Text(markdown::Kind::Para, Rich::plain(text))),
            _ => out.extend(markdown::parse(text, &|_| None)),
        }
    }
    let mut out = vec![];
    part(&result["contents"], &mut out);
    out.retain(|b| !matches!(b, Block::Rule));
    out
}

/// The edits of a WorkspaceEdit per file: (range start, range end, new text), positions
/// as (line, UTF-16 column).
pub type Edits = Vec<((usize, usize), (usize, usize), String)>;

/// A TextEdit[] (formatting replies, workspace edits).
pub fn text_edits(a: &Value) -> Edits {
    a.as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            (
                pos(&e["range"]["start"]),
                pos(&e["range"]["end"]),
                e["newText"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

pub fn workspace_edits(v: &Value) -> Vec<(PathBuf, Edits)> {
    let edits = text_edits;
    let mut out = vec![];
    if let Some(changes) = v["changes"].as_object() {
        for (u, e) in changes {
            if let Some(p) = path(u) {
                out.push((p, edits(e)));
            }
        }
    }
    for d in v["documentChanges"].as_array().into_iter().flatten() {
        if let Some(p) = d["textDocument"]["uri"].as_str().and_then(path) {
            out.push((p, edits(&d["edits"])));
        }
    }
    out
}

/// Applies edits (line, UTF-16 column) to `text`, last first so positions stay valid.
pub fn apply_edits(text: &str, edits: &Edits) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let offset = |(l, c): (usize, usize)| -> usize {
        let before: usize = lines.iter().take(l).map(|x| x.len() + 1).sum();
        let line = lines.get(l).copied().unwrap_or("");
        let line = line.strip_suffix('\r').unwrap_or(line);
        let col = col_from16(line, c);
        (before + line.char_indices().nth(col).map_or(line.len(), |(i, _)| i)).min(text.len())
    };
    let mut spans: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|(a, b, t)| (offset(*a), offset(*b), t.as_str()))
        .collect();
    spans.sort_by_key(|s| std::cmp::Reverse(s.0));
    let mut out = text.to_string();
    for (a, b, t) in spans {
        out.replace_range(a..b.max(a), t);
    }
    out
}

/// A problem the server found; columns are UTF-16.
#[derive(Clone)]
pub struct Diag {
    pub start: (usize, usize),
    pub end: (usize, usize),
    /// 1 error, 2 warning, 3 information, 4 hint.
    pub severity: u8,
    pub message: String,
    /// Unused code (the server's "unnecessary" tag): drawn greyed out.
    pub faded: bool,
    /// As the server sent it, to hand back when asking for quick fixes.
    pub raw: Value,
}

/// The file and problems of a publishDiagnostics notification.
pub fn diagnostics(params: &Value) -> Option<(PathBuf, Vec<Diag>)> {
    let p = path(params["uri"].as_str()?)?;
    let d = params["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| Diag {
            start: pos(&d["range"]["start"]),
            end: pos(&d["range"]["end"]),
            severity: d["severity"].as_u64().unwrap_or(1) as u8,
            message: d["message"].as_str().unwrap_or("").to_string(),
            faded: d["tags"]
                .as_array()
                .is_some_and(|t| t.iter().any(|x| x.as_u64() == Some(1))),
            raw: d.clone(),
        })
        .collect();
    Some((p, d))
}

#[derive(Clone)]
pub struct Item {
    pub label: String,
    pub detail: String,
    pub insert: String,
    pub filter: String,
    /// LSP CompletionItemKind (2 method, 3 function, 6 variable, 7 class, 14 keyword, 15 snippet …).
    pub kind: u8,
    /// `insert` is snippet syntax ($1, ${1:name}, $0).
    pub snippet: bool,
    /// Where the server's text edit starts (line, UTF-16 column), when it gave one.
    pub edit_start: Option<(usize, usize)>,
    /// Edits elsewhere that come with it (an auto-import at the top of the file).
    pub extra: Edits,
    /// The item as the server sent it, for completionItem/resolve.
    pub raw: Value,
}

/// Snippet text as plain text, and the char offset where the cursor goes: the first
/// tab stop ($1), else the end stop ($0). Placeholders keep their default, choices
/// their first option, variables nothing.
pub fn expand_snippet(s: &str) -> (String, Option<usize>) {
    let (mut out, mut stops) = (String::new(), vec![]);
    expand_into(&s.chars().collect::<Vec<_>>(), &mut out, &mut stops);
    stops.sort_by_key(|&(n, _)| if n == 0 { usize::MAX } else { n });
    (out, stops.first().map(|&(_, at)| at))
}

fn expand_into(c: &[char], out: &mut String, stops: &mut Vec<(usize, usize)>) {
    let n = |out: &String| out.chars().count();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '\\' if i + 1 < c.len() => {
                out.push(c[i + 1]);
                i += 2;
            }
            '$' if c.get(i + 1).is_some_and(char::is_ascii_digit) => {
                let mut j = i + 1;
                while c.get(j).is_some_and(char::is_ascii_digit) {
                    j += 1;
                }
                let num: usize = c[i + 1..j].iter().collect::<String>().parse().unwrap_or(0);
                stops.push((num, n(out)));
                i = j;
            }
            '$' if c.get(i + 1) == Some(&'{') => {
                // The matching brace, nested ones included.
                let (mut depth, mut j) = (0, i + 1);
                while j < c.len() {
                    match c[j] {
                        '\\' => j += 1,
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                let inner = &c[i + 2..j.min(c.len())];
                let digits = inner.iter().take_while(|d| d.is_ascii_digit()).count();
                let rest = &inner[digits..];
                if digits > 0 {
                    let num: usize = inner[..digits].iter().collect::<String>().parse().unwrap_or(0);
                    stops.push((num, n(out)));
                    match rest.first() {
                        Some(':') => expand_into(&rest[1..], out, stops),
                        Some('|') => out.extend(rest[1..].iter().take_while(|&&d| d != ',' && d != '|')),
                        _ => {}
                    }
                } else if let Some(k) = rest.iter().position(|&d| d == ':') {
                    expand_into(&rest[k + 1..], out, stops); // a variable's default
                }
                i = j + 1;
            }
            '$' if c.get(i + 1).is_some_and(|d| d.is_ascii_alphabetic() || *d == '_') => {
                i += 1;
                while c.get(i).is_some_and(|d| d.is_ascii_alphanumeric() || *d == '_') {
                    i += 1;
                }
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
}

/// Completion items, in the server's order.
pub fn completion_items(result: &Value) -> Vec<Item> {
    let list = result.as_array().or_else(|| result["items"].as_array());
    let mut v: Vec<(String, Item)> = list
        .into_iter()
        .flatten()
        .map(|i| {
            let label = i["label"].as_str().unwrap_or("").to_string();
            let s = |k: &str| i[k].as_str().map(str::to_string);
            let edit = &i["textEdit"];
            let insert = edit["newText"]
                .as_str()
                .map(str::to_string)
                .or_else(|| s("insertText"))
                .unwrap_or_else(|| label.clone());
            // A TextEdit has a range; an InsertReplaceEdit an insert and a replace range.
            let start = [&edit["range"]["start"], &edit["insert"]["start"]]
                .into_iter()
                .find_map(|p| Some((p["line"].as_u64()? as usize, p["character"].as_u64()? as usize)));
            let item = Item {
                detail: s("detail").unwrap_or_default(),
                filter: s("filterText").unwrap_or_else(|| label.clone()),
                insert,
                label,
                kind: i["kind"].as_u64().unwrap_or(0) as u8,
                snippet: i["insertTextFormat"].as_u64() == Some(2),
                edit_start: start,
                extra: text_edits(&i["additionalTextEdits"]),
                raw: i.clone(),
            };
            (s("sortText").unwrap_or_else(|| item.label.clone()), item)
        })
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v.into_iter().map(|x| x.1).collect()
}

/// The active signature of a signatureHelp reply: its label, the byte range of the
/// active parameter in it, and its docs.
pub fn signature(result: &Value) -> Option<(String, Option<(usize, usize)>, String)> {
    let sigs = result["signatures"].as_array()?;
    let s = sigs
        .get(result["activeSignature"].as_u64().unwrap_or(0) as usize)
        .or(sigs.first())?;
    let label = s["label"].as_str()?.to_string();
    let n = s["activeParameter"]
        .as_u64()
        .or(result["activeParameter"].as_u64())
        .unwrap_or(0) as usize;
    let p = &s["parameters"][n]["label"];
    let range = match (p.as_str(), p.as_array()) {
        (Some(t), _) => label.find(t).map(|i| (i, i + t.len())),
        (_, Some(a)) => {
            // UTF-16 offsets into the label
            let at = |c16: u64| {
                let ch = col_from16(&label, c16 as usize);
                label.char_indices().nth(ch).map_or(label.len(), |(i, _)| i)
            };
            Some((at(a.first()?.as_u64()?), at(a.get(1)?.as_u64()?)))
        }
        _ => None,
    };
    let doc = s["documentation"]
        .as_str()
        .or(s["documentation"]["value"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    Some((label, range, doc))
}

pub struct Symbol {
    pub name: String,
    /// "function", "struct", … then the container ("in Foo"), for the dim right column.
    pub detail: String,
    /// None: the file that was asked about.
    pub path: Option<PathBuf>,
    pub at: (usize, usize),
}

fn kind_name(k: u64) -> &'static str {
    const NAMES: &[&str] = &[
        "",
        "file",
        "module",
        "namespace",
        "package",
        "class",
        "method",
        "property",
        "field",
        "constructor",
        "enum",
        "interface",
        "function",
        "variable",
        "constant",
        "string",
        "number",
        "boolean",
        "array",
        "object",
        "key",
        "null",
        "enum member",
        "struct",
        "event",
        "operator",
        "type parameter",
    ];
    NAMES.get(k as usize).copied().unwrap_or("")
}

/// Symbols of a documentSymbol (nested or flat) or workspace/symbol reply, flattened.
pub fn symbols(result: &Value) -> Vec<Symbol> {
    fn walk(v: &Value, container: &str, out: &mut Vec<Symbol>) {
        for s in v.as_array().into_iter().flatten() {
            let name = s["name"].as_str().unwrap_or("").to_string();
            let within = s["containerName"].as_str().unwrap_or(container);
            let kind = kind_name(s["kind"].as_u64().unwrap_or(0));
            let detail = match (kind, within) {
                (k, "") => k.to_string(),
                (k, c) => format!("{k} in {c}"),
            };
            let (path, range) = if s["location"].is_object() {
                let l = &s["location"];
                (l["uri"].as_str().and_then(path), &l["range"])
            } else {
                (None, &s["selectionRange"])
            };
            out.push(Symbol {
                name: name.clone(),
                detail,
                path,
                at: pos(&range["start"]),
            });
            walk(&s["children"], &name, out);
        }
    }
    let mut out = vec![];
    walk(result, "", &mut out);
    out
}

/// The first place of a definition reply (Location, Location[] or LocationLink[]).
pub fn location(result: &Value) -> Option<(PathBuf, (usize, usize))> {
    locations(result).into_iter().next()
}

/// Every place in a Location, Location[] or LocationLink[] reply.
pub fn locations(result: &Value) -> Vec<(PathBuf, (usize, usize))> {
    let one = std::slice::from_ref(result);
    let all = result.as_array().map_or(one, Vec::as_slice);
    all.iter()
        .filter_map(|l| {
            let u = l["uri"].as_str().or(l["targetUri"].as_str())?;
            let r = if l["range"].is_object() {
                &l["range"]
            } else {
                &l["targetSelectionRange"]
            };
            Some((path(u)?, pos(&r["start"])))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_marks_the_active_parameter() {
        let r = json!({ "signatures": [{ "label": "fn add(a: i32, b: i32) -> i32",
            "parameters": [{ "label": "a: i32" }, { "label": [15, 21] }] }],
            "activeParameter": 1 });
        let (label, range, _) = signature(&r).unwrap();
        let (a, b) = range.unwrap();
        assert_eq!(&label[a..b], "b: i32");
        assert!(signature(&Value::Null).is_none());
    }

    #[test]
    fn nested_and_flat_symbols() {
        let nested = json!([{ "name": "Foo", "kind": 23,
            "selectionRange": { "start": { "line": 1, "character": 7 } },
            "children": [{ "name": "bar", "kind": 6,
                "selectionRange": { "start": { "line": 2, "character": 4 } } }] }]);
        let s = symbols(&nested);
        assert_eq!(s.len(), 2);
        assert_eq!(
            (s[1].name.as_str(), s[1].detail.as_str(), s[1].at),
            ("bar", "method in Foo", (2, 4))
        );
        let flat = json!([{ "name": "main", "kind": 12,
            "location": { "uri": "file:///C:/a.rs", "range": { "start": { "line": 0, "character": 3 } } } }]);
        assert!(symbols(&flat)[0].path.is_some());
    }

    #[test]
    fn locations_of_every_reply_shape() {
        let loc = json!({ "uri": "file:///C:/a.rs", "range": { "start": { "line": 2, "character": 4 } } });
        let link = json!({ "targetUri": "file:///C:/b.rs",
            "targetSelectionRange": { "start": { "line": 7, "character": 1 } } });
        assert_eq!(locations(&loc).len(), 1);
        let both = locations(&json!([loc, link]));
        assert_eq!(both.len(), 2);
        assert_eq!(both[1].1, (7, 1));
        assert!(locations(&Value::Null).is_empty());
    }

    #[test]
    fn framing_round_trip() {
        let body = r#"{"jsonrpc":"2.0","id":3,"result":null}"#;
        let raw = format!(
            "Content-Length: {}\r\n\r\n{body}Content-Length: 2\r\n\r\n{{}}",
            body.len()
        );
        let mut r = BufReader::new(raw.as_bytes());
        assert_eq!(read_message(&mut r).unwrap()["id"], 3);
        assert!(read_message(&mut r).unwrap().is_object());
        assert!(read_message(&mut r).is_none());
    }

    #[test]
    fn uris_and_paths() {
        let p = Path::new(r"D:\My Projects\ki\src\main.rs");
        let u = uri(p);
        assert_eq!(u, "file:///D:/My%20Projects/ki/src/main.rs");
        assert!(same_file(&path(&u).unwrap(), p));
        assert!(same_file(
            &path("file:///d%3A/My%20Projects/ki/src/main.rs").unwrap(),
            p
        ));
    }

    #[test]
    fn utf16_columns() {
        let l = "a😀b";
        assert_eq!(col16(l, 2), 3);
        assert_eq!(col_from16(l, 3), 2);
        assert_eq!(col_from16(l, 99), 3);
    }

    #[test]
    fn edits_apply_back_to_front() {
        let e: Edits = vec![
            ((0, 4), (0, 7), "bar".into()),
            ((1, 0), (1, 3), "bar".into()),
        ];
        assert_eq!(
            apply_edits("let foo = 1;\nfoo + 1", &e),
            "let bar = 1;\nbar + 1"
        );
    }

    #[test]
    fn hovers_become_blocks() {
        let shown = |v: Value| -> Vec<String> {
            hover_blocks(&v)
                .iter()
                .map(|b| match b {
                    Block::Code { text, .. } => format!("code {text}"),
                    Block::Text(_, r) => format!("{} {}", r.text, r.links.len()),
                    _ => "?".into(),
                })
                .collect()
        };
        let md = "```rust\nfn main()\n```\n---\nDocs at https://a.b";
        assert_eq!(shown(json!({ "contents": { "kind": "markdown", "value": md } })), ["code fn main()", "Docs at https://a.b 1"]);
        assert_eq!(shown(json!({ "contents": [{ "language": "ts", "value": "let a" }, "*x*", ""] })), ["code let a", "x 0"]);
        assert_eq!(shown(json!({ "contents": { "kind": "plaintext", "value": "*a*\nb" } })), ["*a*\nb 0"]);
        assert!(shown(Value::Null).is_empty());
    }

    #[test]
    fn snippets_expand_with_the_cursor_at_the_first_stop() {
        assert_eq!(expand_snippet("<div>$0</div>"), ("<div></div>".into(), Some(5)));
        assert_eq!(expand_snippet("fn ${1:name}($2) {\n\t$0\n}"), ("fn name() {\n\t\n}".into(), Some(3)));
        assert_eq!(expand_snippet("${1|a,b|} \\$x $TM_FILENAME"), ("a $x ".into(), Some(0)));
        assert_eq!(expand_snippet("plain"), ("plain".into(), None));
        assert_eq!(expand_snippet("${1:outer ${2:inner}}!"), ("outer inner!".into(), Some(0)));
    }

    #[test]
    fn completions_and_locations() {
        let v = json!({ "items": [
            { "label": "push", "sortText": "b", "textEdit": { "newText": "push" } },
            { "label": "pop", "sortText": "a", "detail": "fn pop()" }
        ] });
        let items = completion_items(&v);
        assert_eq!(items[0].label, "pop");
        assert_eq!(items[1].insert, "push");
        let l = json!([{ "targetUri": "file:///D:/a.rs", "targetSelectionRange": { "start": { "line": 3, "character": 4 } } }]);
        assert_eq!(location(&l).unwrap().1, (3, 4));
        let d = json!({ "uri": "file:///D:/a.rs", "diagnostics": [{ "range": { "start": { "line": 1, "character": 2 }, "end": { "line": 1, "character": 5 } }, "severity": 2, "message": "unused" }] });
        assert_eq!(diagnostics(&d).unwrap().1[0].severity, 2);
    }
}

/// An inlay hint's label as shown, with the padding the server asked for.
pub fn inlay_label(h: &Value) -> String {
    let label = match &h["label"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["value"].as_str()).collect(),
        _ => String::new(),
    };
    let label: String = if label.chars().count() > 40 {
        label.chars().take(39).chain(['…']).collect()
    } else {
        label
    };
    let pad = |k: &str| if h[k].as_bool() == Some(true) { " " } else { "" };
    format!("{}{label}{}", pad("paddingLeft"), pad("paddingRight"))
}

/// A semantic tokens reply as (line, UTF-16 start, UTF-16 length, kind), for the kinds
/// that have a colour.
pub fn semantic_tokens(data: &Value, legend: &Value) -> Vec<(usize, usize, usize, crate::syntax::Kind)> {
    use crate::syntax::Kind;
    let names: Vec<&str> = legend["tokenTypes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let nums: Vec<u64> = data["data"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
    let (mut line, mut start, mut out) = (0usize, 0usize, vec![]);
    for t in nums.chunks_exact(5) {
        if t[0] > 0 {
            line += t[0] as usize;
            start = 0;
        }
        start += t[1] as usize;
        let kind = match names.get(t[3] as usize).copied().unwrap_or("") {
            "keyword" | "modifier" | "operator" => Kind::Keyword,
            "string" | "regexp" => Kind::String,
            "number" | "enumMember" => Kind::Number,
            "function" | "method" | "macro" | "decorator" => Kind::Function,
            "namespace" | "type" | "class" | "enum" | "interface" | "struct" | "typeParameter" => Kind::Type,
            "parameter" => Kind::SelfKw,
            "comment" => Kind::Comment,
            "property" => Kind::Tag,
            _ => continue,
        };
        out.push((line, start, t[2] as usize, kind));
    }
    out
}

#[test]
fn semantic_tokens_decode_relative_positions() {
    let legend = serde_json::json!({ "tokenTypes": ["keyword", "variable", "function"] });
    let data = serde_json::json!({ "data": [0, 0, 3, 0, 0, 0, 4, 1, 1, 0, 0, 6, 4, 2, 0, 2, 2, 5, 0, 0] });
    use crate::syntax::Kind;
    assert_eq!(semantic_tokens(&data, &legend), vec![(0, 0, 3, Kind::Keyword), (0, 10, 4, Kind::Function), (2, 2, 5, Kind::Keyword)]);
}
