//! Code intelligence: problems, hover, go to definition, completion and rename, from the
//! built-in language servers (`servers.rs`). The state lives in `Ki::intel`; a server starts
//! (downloading itself the first time) once a file of its language is open.

use std::sync::mpsc;
use std::time::Instant;

use serde_json::{Value, json};

use super::*;
use ext_ui::Feature;
use gpui::TextLayout;
use markdown::{Block, Kind, Rich};

/// What a row of the status bar's language menu does.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum LangAct {
    /// Format the language with an extension (its id), "server" or "none".
    Formatter(String),
    Restart(&'static str),
}

enum Wait {
    Hover(Pos),
    /// Asked from this spot of the open file.
    Definition(Pos),
    /// Whether the name under Ctrl and the mouse (row, columns) leads anywhere.
    Link(usize, (usize, usize)),
    /// Every use of this name.
    References(String),
    /// Implementations or the type's definition: (what, name). One opens, several list.
    Many(&'static str, String),
    /// Call hierarchy: the item under the caret, then who calls it.
    CallPrep(String, PathBuf),
    Callers(String),
    /// Parameter hints for the call at the caret.
    Signature,
    /// Quick fixes for the caret.
    Actions,
    /// A quick fix filled in by the server (codeAction/resolve).
    Resolved,
    /// Symbols for the quick-open query this key stands for.
    Symbols(String, Option<PathBuf>),
    /// Formatting of a file at this edit count; save after if true.
    Format(PathBuf, u64, bool),
    Completion(Pos),
    /// A picked suggestion filled in by the server: its auto-import goes into this file.
    CompletionExtra(PathBuf),
    Rename,
    /// Pulled problems of a file.
    Problems(PathBuf),
    /// Inlay hints of a file at this edit count.
    Inlays(PathBuf, u64),
    Folds(PathBuf, u64),
    Semantic(PathBuf),
    Lenses(PathBuf),
    /// One code lens filled in: (file, its place in the list).
    LensResolved(PathBuf, usize),
}

/// A code lens: a link shown after a line ("Run", "3 references").
pub(crate) struct Lens {
    pub row: usize,
    pub raw: Value,
}

impl Lens {
    pub fn title(&self) -> Option<&str> {
        // The glyphs servers put in front are dropped.
        self.raw["command"]["title"]
            .as_str()
            .map(|t| t.trim_start_matches(|c: char| !c.is_alphanumeric()))
            .filter(|t| !t.is_empty())
    }
}

pub struct Completion {
    /// Where the word being completed starts.
    start: Pos,
    items: Vec<lsp::Item>,
    /// Highlighted row of the filtered list.
    sel: usize,
}

pub struct Hover {
    pos: Pos,
    diags: Vec<(u8, Rich)>,
    blocks: Vec<Block>,
    /// Selected text, from where the drag began to where it is: (piece, byte).
    sel: Option<((usize, usize), (usize, usize))>,
    dragging: bool,
    over_link: bool,
    /// Every text of the card as last drawn, with its links.
    pieces: RefCell<Vec<Piece>>,
}

type Piece = (TextLayout, String, Vec<(Range<usize>, String)>);

impl Hover {
    /// The selection within piece `i`.
    fn sel_in(&self, i: usize, len: usize) -> Option<Range<usize>> {
        let (a, b) = self.sel?;
        let (a, z) = (a.min(b), a.max(b));
        let r = if i == a.0 { a.1.min(len) } else { 0 }..if i == z.0 { z.1.min(len) } else { len };
        (a.0 <= i && i <= z.0 && r.start < r.end).then_some(r)
    }

    fn selected(&self) -> Option<String> {
        let parts: Vec<String> = (self.pieces.borrow().iter().enumerate())
            .filter_map(|(i, (_, t, _))| Some(t[self.sel_in(i, t.len())?].to_string()))
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n"))
    }

    /// The piece and byte nearest to `p`, and the link there.
    fn hit(&self, p: gpui::Point<Pixels>) -> Option<((usize, usize), Option<String>)> {
        let pieces = self.pieces.borrow();
        // The line counts first, then how far along it.
        let off = |b: Bounds<Pixels>| {
            let out = |v: Pixels, lo: Pixels, hi: Pixels| f32::from((lo - v).max(v - hi).max(px(0.)));
            out(p.y, b.top(), b.bottom()) * 1000. + out(p.x, b.left(), b.right())
        };
        let (i, (layout, text, links)) =
            pieces.iter().enumerate().min_by(|a, b| off(a.1.0.bounds()).total_cmp(&off(b.1.0.bounds())))?;
        let at = layout.index_for_position(p);
        let link = at.ok().and_then(|at| links.iter().find(|l| l.0.contains(&at))).map(|l| l.1.clone());
        Some(((i, at.unwrap_or_else(|e| e).min(text.len())), link))
    }
}

/// A name or web address that Ctrl+click opens, under the mouse while Ctrl is held.
struct Link {
    row: usize,
    cols: (usize, usize),
    /// It leads somewhere (a name waits for the server to say so).
    ok: bool,
}

/// One language server's life.
enum State {
    /// Being found or downloaded on a thread (true: downloading).
    Getting(mpsc::Receiver<Result<servers::Cmd, String>>, bool),
    On(Running),
    Off(String),
}

struct Running {
    client: lsp::Client,
    /// Per open file, the buffer's edit count the server last saw.
    sent: HashMap<PathBuf, u64>,
    wait: HashMap<u64, Wait>,
    /// Running server tasks ("Indexing") by token.
    progress: HashMap<String, String>,
    /// Ask again for every open file's problems (pull servers): what was asked while the
    /// project loaded may have come back empty.
    repull: bool,
    /// Per open file, the edit count inlay hints (and the like) were last asked for.
    extra_done: HashMap<PathBuf, u64>,
    /// Per open file, an edit count and since when it held: asked once it rests.
    extra_seen: HashMap<PathBuf, (u64, Instant)>,
}

#[derive(Default)]
pub struct Intel {
    /// By server name.
    servers: HashMap<&'static str, State>,
    /// Inlay hints and code lens were on at the last look (Settings).
    inlays_on: (bool, bool),
    /// Code lens per file.
    pub(crate) lenses: HashMap<PathBuf, Vec<Lens>>,
    looping: bool,
    /// Problems per file (lowercased path): pushed by the server, and pulled from it.
    pub(crate) diags: HashMap<String, (PathBuf, [Vec<lsp::Diag>; 3])>,
    /// Where the mouse rests, since when, and whether hover was asked for.
    hover_at: Option<(Pos, Instant, bool)>,
    /// The tab the mouse is over when it is not the active one (the other split pane).
    pub(crate) hover_tab: Option<usize>,
    hover: Option<Hover>,
    /// The mouse is on the card (it stays while there, so it can be scrolled).
    hover_inside: bool,
    /// When the mouse left the card's word; the card goes after a short grace.
    hover_leave: Option<Instant>,
    /// Where the mouse is over the code (row, x).
    pub(crate) mouse: Option<(usize, Pixels)>,
    link: Option<Link>,
    completion: Option<Completion>,
    /// Quick fixes on offer and the highlighted one.
    actions: Option<(Vec<Value>, usize)>,
    /// Symbols for quick open's @ and #, and the request they answer.
    symbols: Vec<lsp::Symbol>,
    sym_key: String,
    /// Parameter hints: the row they belong to, label, active parameter bytes, docs.
    signature: Option<(usize, String, Option<(usize, usize)>, String)>,
    complete_id: (&'static str, u64),
    pub rename_to: String,
    rename_at: Option<(PathBuf, Pos)>,
}

fn key(p: &Path) -> String {
    lsp::file_key(p)
}

fn ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn server_name(p: &Path) -> Option<&'static str> {
    servers::for_path(p).map(|s| s.name)
}

impl Ki {
    /// Stops language server `name` (it starts again with the next file that needs it).
    pub(crate) fn stop_server(&mut self, name: &str) {
        self.intel.servers.remove(name);
    }

    /// Starts the server of every open file's language that isn't running yet.
    pub(crate) fn ensure_lsp(&mut self, cx: &mut Context<Self>) {
        let mut recommend = vec![];
        for t in &self.tabs {
            let Some(s) = t.path().and_then(servers::for_path) else {
                continue;
            };
            if self.intel.servers.contains_key(s.name) || self.ext_off(s.name) {
                continue;
            }
            // Missing language support is offered (VS Code style), never fetched unasked.
            if s.needs_download() {
                recommend.push(s);
                continue;
            }
            let (tx, rx) = mpsc::channel();
            let root = self.root.clone();
            std::thread::spawn(move || tx.send(s.command(&root)));
            self.intel
                .servers
                .insert(s.name, State::Getting(rx, s.needs_download()));
        }
        if let Some(s) = recommend.first() {
            self.recommend_server(s);
        }
        if self.intel.servers.is_empty() || std::mem::replace(&mut self.intel.looping, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
                let Ok(true) = this.update(cx, |this, cx| {
                    if this.lsp_tick() {
                        cx.notify();
                    }
                    true
                }) else {
                    break;
                };
            }
        })
        .detach();
    }

    /// Starts servers that are ready, sends changed text and takes in what the servers said.
    /// True if anything shows differently.
    fn lsp_tick(&mut self) -> bool {
        let mut changed = false;
        let mut denied = None;
        for (name, st) in self.intel.servers.iter_mut() {
            let next = match st {
                State::Getting(rx, _) => match rx.try_recv() {
                    Ok(Ok(cmd)) => Some(
                        match lsp::Client::start(&cmd.program, &cmd.args, &self.root) {
                            Ok(client) => State::On(Running {
                                client,
                                sent: HashMap::new(),
                                wait: HashMap::new(),
                                progress: HashMap::new(),
                                repull: false,
                                extra_done: HashMap::new(),
                                extra_seen: HashMap::new(),
                            }),
                            Err(e) => State::Off(format!("{name}: {e}")),
                        },
                    ),
                    Ok(Err(e)) => {
                        denied = Some(e.clone());
                        Some(State::Off(format!("{name}: {e}")))
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Some(State::Off(format!("{name} could not start")))
                    }
                    Err(mpsc::TryRecvError::Empty) => None,
                },
                State::On(r) => (!r.client.alive()).then(|| State::Off(format!("{name} stopped"))),
                _ => None,
            };
            if let Some(n) = next {
                *st = n;
                changed = true;
            }
        }
        if let Some(e) = denied {
            self.ssh_login_failed(&e);
        }
        self.lsp_sync();
        changed |= self.lsp_extras();
        let mut msgs = vec![];
        for (&name, st) in self.intel.servers.iter_mut() {
            if let State::On(r) = st {
                msgs.extend(r.client.poll().into_iter().map(|m| (name, m)));
            }
        }
        changed |= !msgs.is_empty();
        for (name, m) in msgs {
            self.lsp_msg(name, m);
        }
        changed |= self.symbol_tick();
        changed |= self.hover_tick();
        changed
    }

    /// Shows the hover card after the mouse rests, hides it after it leaves. Also run from
    /// the app tick, so files without a server (problems from extensions) get cards too.
    pub(crate) fn hover_tick(&mut self) -> bool {
        let mut changed = false;
        // Being read: the mouse is on the card, or text in it is selected.
        let held = self.intel.hover_inside || self.intel.hover.as_ref().is_some_and(|h| h.dragging || h.sel.is_some());
        if self.intel.hover.is_some()
            && !held
            && self
                .intel
                .hover_leave
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(350))
        {
            self.intel.hover = None;
            self.intel.hover_leave = None;
            changed = true;
        }
        if let Some((p, t, false)) = self.intel.hover_at
            && t.elapsed() >= Duration::from_millis(450)
            && !held
        {
            self.intel.hover_at = Some((p, t, true));
            changed |= self.request_hover(p);
        }
        changed
    }

    /// Tells each server which of its files are open and what they hold now.
    pub(crate) fn lsp_sync(&mut self) {
        for (&name, st) in self.intel.servers.iter_mut() {
            let State::On(r) = st else {
                continue;
            };
            let mut open = vec![];
            let again = std::mem::take(&mut r.repull);
            for t in &self.tabs {
                let Doc::File { path, buf } = &t.doc else {
                    continue;
                };
                if server_name(path) != Some(name) {
                    continue;
                }
                open.push(path.clone());
                let uri = lsp::uri(path);
                match r.sent.get(path) {
                    Some(&e) if e == buf.edits && !(again && r.client.pull) => continue,
                    Some(&e) if e == buf.edits => {}
                    Some(_) => r.client.notify(
                        "textDocument/didChange",
                        json!({ "textDocument": { "uri": uri, "version": buf.edits },
                                "contentChanges": [{ "text": buf.text_lf() }] }),
                    ),
                    None => r.client.notify(
                        "textDocument/didOpen",
                        json!({ "textDocument": { "uri": uri,
                                "languageId": servers::language_id(path),
                                "version": buf.edits, "text": buf.text_lf() } }),
                    ),
                }
                r.sent.insert(path.clone(), buf.edits);
                if r.client.pull {
                    let id = r.client.request(
                        "textDocument/diagnostic",
                        json!({ "textDocument": { "uri": uri } }),
                    );
                    r.wait.insert(id, Wait::Problems(path.clone()));
                }
            }
            let client = &mut r.client;
            r.sent.retain(|p, _| {
                let keep = open.contains(p);
                if !keep {
                    client.notify(
                        "textDocument/didClose",
                        json!({ "textDocument": { "uri": lsp::uri(p) } }),
                    );
                }
                keep
            });
        }
    }

    /// The open buffer of `path`.
    /// Colours files whose extension grammar finished compiling.
    pub(crate) fn tm_tick(&mut self) -> bool {
        let mut any = false;
        for t in &mut self.tabs {
            if let Doc::File { buf, .. } = &mut t.doc {
                any |= buf.tm_tick();
            }
        }
        any
    }

    fn buf_of(&mut self, path: &Path) -> Option<&mut Buffer> {
        self.tabs.iter_mut().find_map(|t| match &mut t.doc {
            Doc::File { path: p, buf } if p == path => Some(buf),
            _ => None,
        })
    }

    /// Asks each server for what it draws over a file (inlay hints), once its text has
    /// rested a moment after an edit. True if something shows differently.
    fn lsp_extras(&mut self) -> bool {
        let on = self.settings.on(settings::Key::InlayHints);
        let lens_on = self.settings.on(settings::Key::CodeLens);
        let mut changed = false;
        if (on, lens_on) != self.intel.inlays_on {
            self.intel.inlays_on = (on, lens_on);
            if !lens_on {
                self.intel.lenses.clear();
            }
            for st in self.intel.servers.values_mut() {
                if let State::On(r) = st {
                    r.extra_done.clear();
                }
            }
            if !on {
                for t in &mut self.tabs {
                    if let Doc::File { buf, .. } = &mut t.doc {
                        buf.set_inlays(vec![]);
                    }
                }
                changed = true;
            }
        }
        for (&name, st) in self.intel.servers.iter_mut() {
            let State::On(r) = st else { continue };
            if !r.client.ready {
                continue;
            }
            let can = |k: &str| !r.client.caps[k].is_null() && r.client.caps[k] != false;
            let (inlays, folds, lenses) = (on && can("inlayHintProvider"), can("foldingRangeProvider"), lens_on && can("codeLensProvider"));
            let semantic = r.client.caps["semanticTokensProvider"]["full"].as_bool() == Some(true)
                || r.client.caps["semanticTokensProvider"]["full"].is_object();
            for t in &self.tabs {
                let Doc::File { path, buf } = &t.doc else { continue };
                if server_name(path) != Some(name) || r.extra_done.get(path) == Some(&buf.edits) {
                    continue;
                }
                let seen = r.extra_seen.entry(path.clone()).or_insert((buf.edits, Instant::now()));
                if seen.0 != buf.edits {
                    *seen = (buf.edits, Instant::now());
                    continue;
                }
                if seen.1.elapsed() < Duration::from_millis(250) {
                    continue;
                }
                r.extra_done.insert(path.clone(), buf.edits);
                let doc = json!({ "uri": lsp::uri(path) });
                if inlays {
                    let last = buf.lines.len().saturating_sub(1);
                    let n16 = buf.lines.get(last).map_or(0, |l| l.text.encode_utf16().count());
                    let end = json!({ "line": last, "character": n16 });
                    let id = r.client.request(
                        "textDocument/inlayHint",
                        json!({ "textDocument": doc, "range": { "start": { "line": 0, "character": 0 }, "end": end } }),
                    );
                    r.wait.insert(id, Wait::Inlays(path.clone(), buf.edits));
                }
                if folds {
                    let id = r.client.request("textDocument/foldingRange", json!({ "textDocument": doc }));
                    r.wait.insert(id, Wait::Folds(path.clone(), buf.edits));
                }
                if semantic && buf.lang.is_none() && buf.tm.is_none() {
                    let id = r.client.request("textDocument/semanticTokens/full", json!({ "textDocument": doc }));
                    r.wait.insert(id, Wait::Semantic(path.clone()));
                }
                if lenses {
                    let id = r.client.request("textDocument/codeLens", json!({ "textDocument": doc }));
                    r.wait.insert(id, Wait::Lenses(path.clone()));
                }
            }
            r.extra_seen.retain(|p, _| self.tabs.iter().any(|t| t.path() == Some(p)));
            r.extra_done.retain(|p, _| self.tabs.iter().any(|t| t.path() == Some(p)));
        }
        changed
    }

    /// Code lens `i` of `path` was clicked: run its command.
    pub(crate) fn run_lens(&mut self, path: &Path, i: usize, cx: &mut Context<Self>) {
        let Some(l) = self.intel.lenses.get(path).and_then(|v| v.get(i)) else { return };
        let (cmd, title) = (l.raw["command"].clone(), l.title().unwrap_or("").to_string());
        let id = cmd["command"].as_str().unwrap_or("");
        let args = cmd["arguments"].as_array().cloned().unwrap_or_default();
        match id {
            "rust-analyzer.debugSingle" => {
                let a = &args.first().cloned().unwrap_or_default()["args"];
                let list = |k: &str| a[k].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>();
                self.debug_cargo(list("cargoArgs"), list("executableArgs"));
            }
            "rust-analyzer.runSingle" => {
                let a = &args.first().cloned().unwrap_or_default()["args"];
                let words = |k: &str| a[k].as_array().into_iter().flatten().filter_map(Value::as_str).map(shell_word).collect::<Vec<_>>().join(" ");
                let (cargo, exe) = (words("cargoArgs"), words("executableArgs"));
                let line = if exe.is_empty() { format!("cargo {cargo}") } else { format!("cargo {cargo} -- {exe}") };
                self.term_run(&line, cx);
            }
            "rust-analyzer.showReferences" | "editor.action.showReferences" => {
                let locs = args.get(2).map(lsp::locations).unwrap_or_default();
                let word = title.split_whitespace().last().unwrap_or("references").to_string();
                match locs.as_slice() {
                    [(p, (l, c))] => self.goto16(p.clone(), *l, *c),
                    _ => self.show_references("reference", word, locs),
                }
            }
            "rust-analyzer.gotoLocation" => {
                if let Some((p, (l, c))) = args.first().and_then(lsp::location) {
                    self.goto16(p, l, c);
                }
            }
            "" => {}
            _ => {
                let Some(r) = self.running(path) else { return };
                r.client.request("workspace/executeCommand", json!({ "command": id, "arguments": args }));
            }
        }
    }

    /// The running server for `path`.
    fn running(&mut self, path: &Path) -> Option<&mut Running> {
        match self.intel.servers.get_mut(server_name(path)?)? {
            State::On(r) => Some(r),
            _ => None,
        }
    }

    /// The open file has a running server.
    fn active_served(&self) -> bool {
        self.active_tab()
            .and_then(Tab::path)
            .and_then(server_name)
            .and_then(|n| self.intel.servers.get(n))
            .is_some_and(|s| matches!(s, State::On(_)))
    }

    pub(crate) fn lsp_saved(&mut self, path: &Path) {
        if let Some(r) = self.running(path) {
            r.client.notify(
                "textDocument/didSave",
                json!({ "textDocument": { "uri": lsp::uri(path) } }),
            );
        }
    }

    fn lsp_msg(&mut self, name: &'static str, m: lsp::Msg) {
        let Some(State::On(r)) = self.intel.servers.get_mut(name) else {
            return;
        };
        match m {
            lsp::Msg::Note { method, params } => match method.as_str() {
                "textDocument/publishDiagnostics" => {
                    if let Some((p, d)) = lsp::diagnostics(&params) {
                        self.set_diags(p, 0, d);
                    }
                }
                "workspace/applyEdit" => self.apply_workspace_edit(&params["edit"], None),
                "workspace/diagnostic/refresh" | "initialized" => {
                    r.repull = true;
                    r.extra_done.clear();
                }
                m if m.ends_with("/refresh") => r.extra_done.clear(),
                "$/progress" => {
                    let token = params["token"].to_string();
                    let v = &params["value"];
                    match v["kind"].as_str() {
                        Some("begin") => {
                            let title = v["title"].as_str().unwrap_or("Working").to_string();
                            r.progress.insert(token, title);
                        }
                        Some("end") => {
                            r.progress.remove(&token);
                            r.repull = true;
                            r.extra_done.clear();
                        }
                        _ => {}
                    }
                }
                _ => {}
            },
            lsp::Msg::Reply { id, result } => match r.wait.remove(&id) {
                Some(Wait::Hover(p)) => {
                    if let Some(h) = &mut self.intel.hover
                        && h.pos == p
                    {
                        let mut b = lsp::hover_blocks(&result);
                        b.append(&mut h.blocks); // extensions' answers came first
                        h.blocks = b;
                    }
                }
                Some(Wait::Symbols(k, file)) if k == self.intel.sym_key => {
                    let mut s = lsp::symbols(&result);
                    for x in &mut s {
                        if x.path.is_none() {
                            x.path = file.clone();
                        }
                    }
                    self.intel.symbols = s;
                }
                Some(Wait::Actions) => {
                    self.offer_actions(result.as_array().cloned().unwrap_or_default())
                }
                Some(Wait::Resolved) => self.run_action(result, false),
                Some(Wait::Signature) => {
                    let row = self.active_tab().and_then(Tab::buf).map(|b| b.cur.row);
                    self.intel.signature = row
                        .zip(lsp::signature(&result))
                        .map(|(row, (label, active, doc))| (row, label, active, doc));
                }
                Some(Wait::Format(p, at, save)) => self.apply_format(&p, at, save, &result),
                Some(Wait::References(word)) => self.show_references("reference", word, lsp::locations(&result)),
                Some(Wait::Many(what, word)) => match lsp::locations(&result).as_slice() {
                    [] => self.status = Some(format!("No {what} found").into()),
                    [(p, (l, c))] => self.goto16(p.clone(), *l, *c),
                    many => self.show_references(what, word, many.to_vec()),
                },
                Some(Wait::CallPrep(word, p)) => match result.as_array().and_then(|v| v.first()).cloned() {
                    Some(item) => {
                        if let Some(r) = self.running(&p) {
                            let id = r.client.request("callHierarchy/incomingCalls", json!({ "item": item }));
                            r.wait.insert(id, Wait::Callers(word));
                        }
                    }
                    None => self.status = Some(format!("No calls to {word}").into()),
                },
                Some(Wait::Callers(word)) => {
                    let locs = result
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|c| {
                            let p = c["from"]["uri"].as_str().and_then(lsp::path);
                            c["fromRanges"].as_array().cloned().unwrap_or_default().into_iter().filter_map(move |r| Some((p.clone()?, lsp::pos(&r["start"]))))
                        })
                        .collect();
                    self.show_references("call", word, locs);
                }
                Some(Wait::Link(row, cols)) => {
                    if let Some(l) = self.intel.link.as_mut().filter(|l| l.row == row && l.cols == cols) {
                        l.ok = lsp::location(&result).is_some();
                    }
                }
                Some(Wait::Definition(at)) => match lsp::location(&result) {
                    // Already there: what uses it is the useful answer, as in VS Code.
                    Some((p, (l, c))) if l == at.row && self.is_word(&p, l, c, at) => self.find_references(),
                    Some((p, (l, c))) => self.goto16(p, l, c),
                    None => self.status = Some("No definition found".into()),
                },
                Some(Wait::Completion(start)) if (name, id) == self.intel.complete_id => {
                    let mut items = lsp::completion_items(&result);
                    items.extend(self.emmet_items(start));
                    items.extend(self.snippet_items());
                    if let Some(c) = self.intel.completion.take_if(|c| c.start == start) {
                        items.extend(c.items.into_iter().filter(|i| !i.raw["ki_ext"].is_null()));
                    }
                    self.intel.completion = (!items.is_empty()).then_some(Completion {
                        start,
                        items,
                        sel: 0,
                    });
                    self.follow_completion();
                }
                Some(Wait::CompletionExtra(p)) => self.apply_extra_edits(&p, &lsp::text_edits(&result["additionalTextEdits"])),
                Some(Wait::Rename) => self.apply_workspace_edit(&result, Some("Renamed")),
                Some(Wait::Inlays(p, at)) => {
                    if let Some(b) = self.buf_of(&p).filter(|b| b.edits == at) {
                        let hints = result
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|h| {
                                let (l, c16) = lsp::pos(&h["position"]);
                                let line = b.lines.get(l)?;
                                Some((l, lsp::col_from16(&line.text, c16), lsp::inlay_label(h).into()))
                            })
                            .collect();
                        b.set_inlays(hints);
                    }
                }
                Some(Wait::Folds(p, at)) => {
                    if let Some(b) = self.buf_of(&p) {
                        let v = result
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|f| Some((f["startLine"].as_u64()? as usize, f["endLine"].as_u64()? as usize)))
                            .collect();
                        b.lsp_folds = (v, at);
                    }
                }
                Some(Wait::Semantic(p)) => {
                    let legend = r.client.caps["semanticTokensProvider"]["legend"].clone();
                    if let Some(b) = self.buf_of(&p) {
                        let toks = lsp::semantic_tokens(&result, &legend)
                            .into_iter()
                            .filter_map(|(l, s16, n16, k)| {
                                let t = &b.lines.get(l)?.text;
                                Some((l, lsp::col_from16(t, s16)..lsp::col_from16(t, s16 + n16), k))
                            })
                            .collect();
                        b.set_semantic(toks);
                    }
                }
                Some(Wait::Lenses(p)) => {
                    let resolve = r.client.caps["codeLensProvider"]["resolveProvider"] == true;
                    let list: Vec<Lens> = result
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|l| Lens { row: l["range"]["start"]["line"].as_u64().unwrap_or(0) as usize, raw: l.clone() })
                        .collect();
                    if resolve {
                        for (i, l) in list.iter().enumerate().filter(|(_, l)| l.raw["command"].is_null()) {
                            let id = r.client.request("codeLens/resolve", l.raw.clone());
                            r.wait.insert(id, Wait::LensResolved(p.clone(), i));
                        }
                    }
                    self.intel.lenses.insert(p, list);
                }
                Some(Wait::LensResolved(p, i)) => {
                    if let Some(l) = self.intel.lenses.get_mut(&p).and_then(|v| v.get_mut(i))
                        && result.is_object()
                    {
                        l.raw = result;
                    }
                }
                Some(Wait::Problems(p)) => {
                    // "unchanged" replies have no items: keep what is there.
                    if let Some(items) = result.get("items") {
                        let v = json!({ "uri": lsp::uri(&p), "diagnostics": items });
                        if let Some((_, d)) = lsp::diagnostics(&v) {
                            self.set_diags(p, 1, d);
                        }
                    }
                }
                _ => {}
            },
        }
    }

    /// Asks the open file's server about position `p`. None if there is no server or file.
    fn lsp_at(
        &mut self,
        w: Wait,
        method: &str,
        p: Pos,
        more: Value,
    ) -> Option<(&'static str, u64)> {
        self.lsp_sync();
        let t = if matches!(w, Wait::Hover(_)) { self.hover_doc()? } else { self.active_tab()? };
        let (path, b) = (t.path()?.to_path_buf(), t.buf()?);
        let mut params = json!({
            "textDocument": { "uri": lsp::uri(&path) },
            "position": { "line": p.row, "character": lsp::col16(&b.lines.get(p.row)?.text, p.col) },
        });
        if let (Some(o), Value::Object(m)) = (params.as_object_mut(), more) {
            o.extend(m);
        }
        let r = self.running(&path)?;
        let id = r.client.request(method, params);
        r.wait.insert(id, w);
        Some((server_name(&path)?, id))
    }

    /// Opens `path` at `line` and UTF-16 column `c16`.
    pub(crate) fn goto16(&mut self, path: PathBuf, line: usize, c16: usize) {
        // Servers lowercase drive letters: reuse the tab or the project's spelling.
        let path = self
            .tabs
            .iter()
            .filter_map(Tab::path)
            .find(|q| lsp::same_file(q, &path))
            .map(Path::to_path_buf)
            .or_else(|| {
                let (r, p) = (self.root.to_string_lossy(), path.to_string_lossy());
                key(&path)
                    .starts_with(&key(&self.root))
                    .then(|| PathBuf::from(format!("{r}{}", &p[r.len()..])))
            })
            .unwrap_or(path);
        self.open(path);
        self.field = None;
        if let Some(b) = self.buf_mut() {
            let col = b
                .lines
                .get(line)
                .map_or(0, |l| lsp::col_from16(&l.text, c16));
            b.move_to(Pos::new(line, col), false);
            self.reveal_cursor();
        }
    }

    /// What the open file's server is up to, unless it is running.
    fn server_note(&self) -> Option<String> {
        let path = self.active_tab()?.path()?;
        let Some(name) = server_name(path) else {
            return Some(format!("No code intelligence for {} files", language(path)));
        };
        match self.intel.servers.get(name)? {
            State::Getting(_, true) => Some(format!("Downloading {name}…")),
            State::Getting(_, false) => Some(format!("Starting {name}…")),
            State::Off(e) => Some(e.clone()),
            State::On(_) => None,
        }
    }

    pub(crate) fn no_server(&mut self) {
        if let Some(n) = self.server_note() {
            self.status = Some(n.into());
        }
    }

    pub(crate) fn set_diags(&mut self, p: PathBuf, source: usize, d: Vec<lsp::Diag>) {
        let e = self
            .intel
            .diags
            .entry(key(&p))
            .or_insert_with(|| (p, Default::default()));
        e.1[source] = d;
    }

    /// `p` as the project shows it: relative with `/`, or whole when outside it.
    fn shown_path(&self, p: &Path) -> String {
        let (r, s) = (self.root.to_string_lossy(), p.to_string_lossy());
        let inside = key(p).starts_with(&key(&self.root)) && s.len() > r.len();
        let rel = if inside {
            s[r.len()..].trim_start_matches(['\\', '/'])
        } else {
            &s
        };
        rel.replace('\\', "/")
    }

    /// The formatter picked for `path`'s language in the status bar's language menu
    /// (`ki.formatter` in the user's settings): an extension's id, "server" or "none".
    /// None until one is picked: then a formatter extension goes first.
    pub(crate) fn formatter_choice(&self, path: &Path) -> Option<String> {
        self.settings.others().0.get("ki.formatter")?.get(language(path))?.as_str().map(String::from)
    }

    pub(crate) fn set_formatter(&mut self, path: &Path, v: &str) {
        let mut m = self.settings.others().0.get("ki.formatter").and_then(Value::as_object).cloned().unwrap_or_default();
        m.insert(language(path).into(), Value::from(v));
        self.settings.set_other("ki.formatter", Some(Value::Object(m)));
        if let Err(e) = self.settings.save() {
            self.status = Some(format!("Could not save the formatter: {e}").into());
        }
    }

    /// The status bar's language menu for the open file: which formatter formats it
    /// (each extension formatter, the language server, or none) and restarting its server.
    /// Rows are (label, what it does).
    pub(crate) fn language_menu(&self) -> Vec<(String, String, LangAct)> {
        let Some(path) = self.active_tab().and_then(Tab::path) else { return vec![] };
        let lang = language(path);
        let choice = self.formatter_choice(path);
        let exts = self.ext_formatters(path);
        let server = server_name(path);
        // What formats it now, with nothing picked: the first extension, else the server.
        let now = choice.clone().or_else(|| exts.first().map(|e| e.0.clone())).or(server.map(|_| "server".into()));
        let tag = |k: &str, what: &str| if now.as_deref() == Some(k) { format!("{what} · in use") } else { what.to_string() };
        let mut rows = vec![];
        for (id, name) in &exts {
            rows.push((format!("Format {lang} with {name}"), tag(id, "Extension"), LangAct::Formatter(id.clone())));
        }
        if let Some(s) = server {
            rows.push((format!("Format {lang} with the {s} language server"), tag("server", "Built in"), LangAct::Formatter("server".into())));
        }
        rows.push((format!("Don't format {lang} files"), tag("none", "Format document does nothing"), LangAct::Formatter("none".into())));
        if let Some(s) = server {
            let state = match self.intel.servers.get(s) {
                Some(State::On(_)) => "Running",
                Some(State::Off(_)) => "Stopped",
                Some(State::Getting(..)) => "Starting",
                None => "Not started",
            };
            rows.push((format!("Restart the {s} language server"), state.into(), LangAct::Restart(s)));
        }
        rows
    }

    /// Does what a language menu row says.
    pub(crate) fn language_act(&mut self, act: LangAct, cx: &mut Context<Self>) {
        match act {
            LangAct::Formatter(v) => {
                if let Some(path) = self.active_tab().and_then(Tab::path).map(Path::to_path_buf) {
                    self.set_formatter(&path, &v);
                    self.status = Some(match v.as_str() {
                        "none" => format!("{} files won't be formatted", language(&path)),
                        _ => format!("{} files are formatted with your pick (Shift Alt F)", language(&path)),
                    }.into());
                }
            }
            LangAct::Restart(s) => {
                self.stop_server(s);
                self.ensure_lsp(cx);
                self.status = Some(format!("Restarting {s}…").into());
            }
        }
    }

    /// Asks `path`'s server to format it. False when no server runs for it.
    pub(crate) fn format_file(&mut self, path: &Path, save: bool) -> bool {
        let Some(at) = self
            .tabs
            .iter()
            .find(|t| t.path() == Some(path))
            .and_then(Tab::buf)
            .map(|b| b.edits)
        else {
            return false;
        };
        let tab = self.settings.get(settings::Key::TabSize) as u64;
        self.lsp_sync();
        match self.formatter_choice(path).as_deref() {
            Some("none") => {
                if !save {
                    self.status = Some(format!("Formatting is off for {} files (click the language in the status bar)", language(path)).into());
                }
                return true;
            }
            Some("server") => {}
            // The chosen extension, if it still formats this.
            Some(id) if self.ext_format(path, at, save, Some(id)) => return true,
            // A formatter extension (Prettier) was installed for this: it goes first.
            _ if self.ext_format(path, at, save, None) => return true,
            _ => {}
        }
        let Some(r) = self.running(path) else {
            return false;
        };
        let id = r.client.request(
            "textDocument/formatting",
            json!({ "textDocument": { "uri": lsp::uri(path) },
                    "options": { "tabSize": tab, "insertSpaces": true } }),
        );
        r.wait
            .insert(id, Wait::Format(path.to_path_buf(), at, save));
        true
    }

    /// Puts a formatting reply into the file, unless it changed since it was asked for.
    pub(crate) fn apply_format(&mut self, path: &Path, at: u64, save: bool, result: &Value) {
        let edits = lsp::text_edits(result);
        let Some(i) = self.tabs.iter().position(|t| t.path() == Some(path)) else {
            return;
        };
        let Doc::File { buf, .. } = &mut self.tabs[i].doc else {
            return;
        };
        if buf.edits != at {
            return; // typed meanwhile: the edits no longer fit
        }
        let old = buf.text_lf();
        let new = lsp::apply_edits(&old, &edits);
        if new == old {
            if !save {
                self.status = Some("Already formatted".into());
            }
            return;
        }
        buf.set_text(&new);
        if save {
            self.write_tab(i);
        } else {
            self.status = Some("Formatted".into());
        }
    }

    pub(crate) fn find_references(&mut self) {
        let Some(b) = self.active_tab().and_then(Tab::buf) else {
            return;
        };
        let start = b.word_start();
        let word: String = b.lines[start.row]
            .text
            .chars()
            .skip(start.col)
            .take_while(|&c| ident(c))
            .collect();
        if word.is_empty() {
            self.status = Some("Put the cursor on a name to find its references".into());
            return;
        }
        let ctx = json!({ "context": { "includeDeclaration": true } });
        let at = Pos::new(start.row, start.col);
        let note = format!("Finding references to {word}…");
        if self
            .lsp_at(Wait::References(word), "textDocument/references", at, ctx)
            .is_none()
        {
            self.no_server();
        } else {
            self.status = Some(note.into());
        }
    }

    /// Lists the places in the search panel, grouped by file like search results.
    /// Implementations or type definitions of the name under the caret (`what` names them).
    pub(crate) fn go_to_many(&mut self, method: &str, what: &'static str) {
        let Some(b) = self.active_tab().and_then(Tab::buf) else { return };
        let (cur, word) = (b.cur, b.word_here().unwrap_or_default());
        if self.lsp_at(Wait::Many(what, word), method, cur, json!({})).is_none() {
            self.no_server();
        }
    }

    /// Who calls the function under the caret, listed like references.
    pub(crate) fn show_callers(&mut self) {
        let Some(t) = self.active_tab() else { return };
        let (Some(p), Some(b)) = (t.path().map(Path::to_path_buf), t.buf()) else { return };
        let (cur, word) = (b.cur, b.word_here().unwrap_or_default());
        if self.lsp_at(Wait::CallPrep(word.clone(), p), "textDocument/prepareCallHierarchy", cur, json!({})).is_none() {
            self.no_server();
        } else {
            self.status = Some(format!("Finding calls to {word}…").into());
        }
    }

    fn show_references(&mut self, kind: &str, word: String, locs: Vec<(PathBuf, (usize, usize))>) {
        let mut files: Vec<(String, Vec<(usize, Vec<std::ops::Range<usize>>, String)>)> = vec![];
        for (p, (line, c16)) in locs {
            let text = self
                .tabs
                .iter()
                .find(|t| t.path().is_some_and(|q| lsp::same_file(q, &p)))
                .and_then(Tab::buf)
                .and_then(|b| b.lines.get(line).map(|l| l.text.to_string()))
                .or_else(|| {
                    let all = std::fs::read_to_string(&p).ok()?;
                    all.lines().nth(line).map(str::to_string)
                })
                .unwrap_or_default();
            let ch = lsp::col_from16(&text, c16);
            let byte = text.char_indices().nth(ch).map_or(text.len(), |(i, _)| i);
            let rel = self.shown_path(&p);
            let hit = (line, vec![byte..byte + word.len()], text);
            match files.iter_mut().find(|f| f.0 == rel) {
                Some(f) => f.1.push(hit),
                None => files.push((rel, vec![hit])),
            }
        }
        for f in &mut files {
            f.1.sort_by_key(|h| (h.0, h.1[0].start));
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let n: usize = files.iter().map(|f| f.1.len()).sum();
        if n == 0 {
            self.status = Some(format!("No {kind}s of {word}").into());
            return;
        }
        self.status = None;
        self.search_task = None;
        self.hits_note = Some(format!(
            "{n} {} {} {word} in {} {}",
            if n == 1 { kind.to_string() } else { format!("{kind}s") },
            if kind == "reference" || kind == "call" { "to" } else { "of" },
            files.len(),
            if files.len() == 1 { "file" } else { "files" }
        ));
        self.hits = Some((files, false));
        self.panel = Panel::Search;
        self.show_sidebar = true;
    }

    /// Every error and warning the servers know of, grouped by file, errors first.
    pub(crate) fn problems_panel(&self, d: Div, cx: &mut Context<Self>) -> Div {
        let mut files: Vec<(String, &PathBuf, Vec<&lsp::Diag>)> = self
            .intel
            .diags
            .values()
            .map(|(p, both)| {
                let mut v: Vec<&lsp::Diag> =
                    both.iter().flatten().filter(|d| d.severity <= 3).collect();
                v.sort_by_key(|d| (d.severity, d.start));
                (self.shown_path(p), p, v)
            })
            .filter(|f| !f.2.is_empty())
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let n: usize = files.iter().map(|f| f.2.len()).sum();
        let summary = if n == 0 {
            "No problems found in open files".to_string()
        } else {
            format!(
                "{n} {} in {} {}",
                if n == 1 { "problem" } else { "problems" },
                files.len(),
                if files.len() == 1 { "file" } else { "files" }
            )
        };
        let mut k = 0u64;
        let mut rows: Vec<AnyElement> = vec![];
        for (rel, path, diags) in files {
            let name_start = rel.rfind('/').map_or(0, |p| p + 1);
            rows.push(
                div()
                    .h(u(ROW_H))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(6.))
                    .px(u(10.))
                    .child(file_mark(&rel[name_start..], TEXT_3))
                    .child(clip(rel[name_start..].to_string()).text_color(rgba(TEXT_STRONG)))
                    .child(
                        clip_path(rel[..name_start].trim_end_matches('/').to_string())
                            .flex_1()
                            .text_size(u(TINY_SIZE))
                            .text_color(rgba(TEXT_3)),
                    )
                    .child(
                        div()
                            .text_size(u(TINY_SIZE))
                            .text_color(rgba(TEXT_2))
                            .child(diags.len().to_string()),
                    )
                    .into_any_element(),
            );
            for d in diags {
                k += 1;
                let (p, (line, c16)) = (path.clone(), d.start);
                let colour = match d.severity {
                    1 => DIAG_ERROR,
                    2 => DIAG_WARN,
                    _ => DIAG_INFO,
                };
                rows.push(
                    div()
                        .id(ElementId::NamedInteger("problem".into(), k))
                        .min_h(u(26.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(u(8.))
                        .pl(u(32.))
                        .pr(u(10.))
                        .rounded(u(R_ROW))
                        .cursor_pointer()
                        .text_size(u(SMALL_SIZE))
                        .hover(|s| s.bg(rgba(HOVER)))
                        .child(
                            div()
                                .size(u(7.))
                                .flex_none()
                                .rounded_full()
                                .bg(rgba(colour)),
                        )
                        .child(
                            clip(d.message.lines().next().unwrap_or("").to_string())
                                .flex_1()
                                .text_color(rgba(TEXT)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(u(TINY_SIZE))
                                .text_color(rgba(TEXT_3))
                                .child(format!("{}:{}", line + 1, c16 + 1)),
                        )
                        .tooltip(tip(d.message.clone(), None))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.goto16(p.clone(), line, c16);
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
        }
        d.child(
            div()
                .px(u(10.))
                .pt(u(8.))
                .pb(u(4.))
                .text_size(u(TINY_SIZE))
                .text_color(rgba(TEXT_3))
                .child(summary),
        )
        .child(
            div()
                .id("problems-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(rows),
        )
    }

    pub(crate) fn intel_completion_open(&self) -> bool {
        self.intel.completion.is_some()
    }

    pub(crate) fn go_to_definition(&mut self) {
        let Some(cur) = self.active_tab().and_then(Tab::buf).map(|b| b.cur) else {
            return;
        };
        if self
            .lsp_at(Wait::Definition(cur), "textDocument/definition", cur, json!({}))
            .is_none()
        {
            self.no_server();
        }
    }

    /// (l, c16) of `p` is the open file's name at `at`.
    fn is_word(&self, p: &Path, l: usize, c16: usize, at: Pos) -> bool {
        let Some(t) = self.active_tab() else { return false };
        let line = t.buf().and_then(|b| b.lines.get(l));
        t.path().is_some_and(|q| lsp::same_file(q, p))
            && line.is_some_and(|x| lsp::col_from16(&x.text, c16) == word_cols(&x.text, at.col).0)
    }

    // ---------- Ctrl and the mouse ----------

    /// The web address at `p`: its columns and itself.
    pub(crate) fn url_at(&self, p: Pos) -> Option<((usize, usize), String)> {
        let t = &self.active_tab()?.buf()?.lines.get(p.row)?.text;
        let col = |b: usize| t[..b].chars().count();
        markdown::urls(t)
            .into_iter()
            .map(|r| ((col(r.start), col(r.end)), t[r].to_string()))
            .find(|((a, z), _)| (*a..*z).contains(&p.col))
    }

    /// The mouse is at `at` over the code, with Ctrl held or not: finds what a click would
    /// open. True if the underline changed.
    pub(crate) fn link_move(&mut self, at: Option<(usize, Pixels)>, ctrl: bool, window: &Window) -> bool {
        self.intel.mouse = at;
        let found = at.filter(|_| ctrl).and_then(|(row, x)| {
            let p = self.code_over(row, x, window)?;
            if let Some((cols, _)) = self.url_at(p) {
                return Some((row, cols, true));
            }
            let cols = word_cols(&self.active_tab()?.buf()?.lines.get(row)?.text, p.col);
            (cols.0 < cols.1).then_some((row, cols, false))
        });
        let Some((row, cols, ok)) = found else {
            return self.intel.link.take().is_some();
        };
        if self.intel.link.as_ref().is_some_and(|l| l.row == row && l.cols == cols) {
            return false;
        }
        self.intel.link = Some(Link { row, cols, ok });
        if !ok {
            self.lsp_at(Wait::Link(row, cols), "textDocument/definition", Pos::new(row, cols.0), json!({}));
        }
        true
    }

    /// What to underline on `row`.
    pub(crate) fn link_on(&self, row: usize) -> Option<(Pos, Pos)> {
        let l = self.intel.link.as_ref().filter(|l| l.ok && l.row == row)?;
        Some((Pos::new(row, l.cols.0), Pos::new(row, l.cols.1)))
    }

    /// The mouse left the code (for the card, or another part of the window).
    pub(crate) fn mouse_left_code(&mut self) {
        (self.intel.mouse, self.intel.link) = (None, None);
        self.intel.hover_at = self.intel.hover_at.filter(|h| h.2);
        if self.intel.hover.is_some() && self.intel.hover_leave.is_none() {
            self.intel.hover_leave = Some(Instant::now());
        }
    }

    // ---------- hover ----------

    pub(crate) fn hover_selection(&self) -> Option<String> {
        self.intel.hover.as_ref()?.selected()
    }

    /// The mouse button came up: a drag in the card ends.
    pub(crate) fn hover_drop(&mut self) {
        if let Some(h) = &mut self.intel.hover {
            h.dragging = false;
        }
    }

    /// The tab hover is about: the one under the mouse, the active one by default.
    pub(crate) fn hover_doc(&self) -> Option<&Tab> {
        self.intel.hover_tab.and_then(|i| self.tabs.get(i)).or_else(|| self.active_tab())
    }

    fn request_hover(&mut self, p: Pos) -> bool {
        let Some(path) = self.hover_doc().and_then(Tab::path).map(Path::to_path_buf) else {
            return false;
        };
        let diags = self.diags_at(&path, p);
        let server = self
            .lsp_at(Wait::Hover(p), "textDocument/hover", p, json!({}))
            .is_some();
        // ponytail: extensions answer for the active document only.
        let ext = self.intel.hover_tab.is_none() && self.ext_hover(p);
        // No server (plain text): problems from extensions still get a hover.
        if !server && !ext && diags.is_empty() {
            return false;
        }
        self.intel.hover_leave = None;
        self.intel.hover = Some(Hover {
            pos: p,
            diags,
            blocks: vec![],
            sel: None,
            dragging: false,
            over_link: false,
            pieces: Default::default(),
        });
        true
    }

    fn diags_at(&self, path: &Path, p: Pos) -> Vec<(u8, Rich)> {
        let Some(line) = self
            .hover_doc()
            .and_then(Tab::buf)
            .and_then(|b| b.lines.get(p.row))
        else {
            return vec![];
        };
        let here = (p.row, lsp::col16(&line.text, p.col));
        self.intel
            .diags
            .get(&key(path))
            .into_iter()
            .flat_map(|e| e.1.iter().flatten())
            .filter(|d| d.start <= here && here <= d.end)
            .map(|d| (d.severity, Rich::plain(&d.message)))
            .collect()
    }

    /// The mouse moved over code row `row` of tab `ti`. True if a card went away.
    pub(crate) fn hover_move(&mut self, ti: usize, row: usize, x: Pixels, window: &Window) -> bool {
        let other = (self.active != Some(ti)).then_some(ti);
        let mut gone = false;
        if self.intel.hover_tab != other {
            gone = self.intel.hover.is_some();
            self.hide_hover();
            self.intel.hover_tab = other;
        }
        let path = self.tabs.get(ti).and_then(Tab::path);
        let has_diags = path
            .and_then(|p| self.intel.diags.get(&key(p)))
            .is_some_and(|e| e.1.iter().any(|d| !d.is_empty()));
        let running = path
            .and_then(server_name)
            .and_then(|n| self.intel.servers.get(n))
            .is_some_and(|s| matches!(s, State::On(_)));
        let served = running || has_diags || (other.is_none() && self.ext_serves(Feature::Hover));
        if !served || !self.settings.on(settings::Key::Hover) {
            return gone;
        }
        let p = self.code_over_in(ti, row, x, window);
        if let (Some(p), Some((h, ..))) = (p, self.intel.hover_at)
            && self.same_word(h, p)
        {
            self.intel.hover_leave = None;
            return false;
        }
        // Off the word: the card lingers a moment, so the mouse can reach it.
        if self.intel.hover.is_some() && self.intel.hover_leave.is_none() {
            self.intel.hover_leave = Some(Instant::now());
        }
        self.intel.hover_at = p.map(|p| (p, Instant::now(), false));
        gone
    }

    /// Both positions inside one identifier (or the very same spot).
    fn same_word(&self, a: Pos, b: Pos) -> bool {
        if a == b {
            return true;
        }
        let Some(l) = self
            .hover_doc()
            .and_then(Tab::buf)
            .and_then(|t| t.lines.get(a.row))
        else {
            return false;
        };
        let (lo, hi) = (a.col.min(b.col), a.col.max(b.col));
        a.row == b.row && l.text.chars().skip(lo).take(hi - lo + 1).all(ident)
    }

    pub(crate) fn hide_hover(&mut self) {
        self.intel.hover = None;
        self.intel.hover_at = None;
        self.intel.hover_inside = false;
        self.intel.hover_leave = None;
    }

    // ---------- completion ----------

    pub(crate) fn request_completion(&mut self) {
        let Some(b) = self.active_tab().and_then(Tab::buf) else {
            return;
        };
        let (start, cur) = (b.word_start(), b.cur);
        let server = self.lsp_at(
            Wait::Completion(start),
            "textDocument/completion",
            cur,
            json!({}),
        );
        if let Some(at) = server {
            self.intel.complete_id = at;
        }
        if !self.ext_complete(start, cur) && server.is_none() {
            self.no_server();
        }
    }

    /// Suggestions from an extension (LSP CompletionItems) for the word at `start`.
    pub(crate) fn add_completions(&mut self, start: Pos, items: Value) {
        let here = self
            .active_tab()
            .and_then(Tab::buf)
            .is_some_and(|b| b.cur.row == start.row && b.cur.col >= start.col);
        let new = lsp::completion_items(&items);
        if !here || new.is_empty() {
            return;
        }
        match &mut self.intel.completion {
            Some(c) if c.start == start => c.items.extend(new),
            _ => {
                self.intel.completion = Some(Completion {
                    start,
                    items: new,
                    sel: 0,
                })
            }
        }
        self.follow_completion();
    }

    /// An extension's hover (VS Code's: `contents` as markdown) for the card at `p`.
    pub(crate) fn add_hover(&mut self, p: Pos, result: &Value) {
        if let Some(h) = &mut self.intel.hover
            && h.pos == p
        {
            h.blocks.extend(lsp::hover_blocks(result));
        }
    }

    /// Snippets for the open file's language.
    fn snippet_items(&self) -> Vec<lsp::Item> {
        self.active_tab().and_then(Tab::path).map_or(vec![], |p| snippets::items(&servers::language_id(p), p))
    }

    /// Tag suggestions like VS Code's Emmet for markup files (div -> <div></div>), unless
    /// the word follows `<` (the server names tags there) or is part of a longer name.
    fn emmet_items(&self, start: Pos) -> Vec<lsp::Item> {
        let Some((path, b)) = self.active_tab().and_then(|t| Some((t.path()?, t.buf()?))) else {
            return vec![];
        };
        let jsx = matches!(servers::language_id(path).as_str(), "javascriptreact" | "typescriptreact");
        let before = start.col.checked_sub(1).and_then(|i| b.lines[start.row].text.chars().nth(i));
        if !markup(path) || before.is_some_and(|c| !(c.is_whitespace() || ">({[,;:?=".contains(c))) {
            return vec![];
        }
        TAGS.iter()
            .map(|&t| lsp::Item {
                label: t.into(),
                detail: EMMET.into(),
                insert: match (VOID.contains(&t), jsx) {
                    (true, true) => format!("<{t} />"),
                    (true, false) => format!("<{t}>"),
                    _ => format!("<{t}>$0</{t}>"),
                },
                filter: t.into(),
                kind: 15,
                snippet: true,
                edit_start: None,
                extra: vec![],
                raw: Value::Null,
            })
            .collect()
    }

    /// `>` typed after `<tag …` in a markup file: adds `</tag>` after the cursor.
    fn close_tag(&mut self) {
        let Some((path, b)) = self.active_tab().and_then(|t| Some((t.path()?, t.buf()?))) else {
            return;
        };
        let jsx = matches!(servers::language_id(path).as_str(), "javascriptreact" | "typescriptreact");
        let chars: Vec<char> = b.lines[b.cur.row].text.chars().collect();
        let Some(tag) = open_tag(&chars[..b.cur.col.min(chars.len())]) else {
            return;
        };
        let after: String = chars[b.cur.col.min(chars.len())..].iter().collect();
        let close = format!("</{tag}>");
        if (!jsx && VOID.contains(&tag.to_ascii_lowercase().as_str())) || after.starts_with(&close) {
            return;
        }
        let Some(b) = self.buf_mut() else {
            return;
        };
        let at = b.cur;
        b.replace_selection(&close);
        b.move_to(at, false);
    }

    /// Text was typed into the file: keep the completion list in step, or open one.
    pub(crate) fn after_typing(&mut self, text: &str) {
        let is_markup = self.active_tab().and_then(Tab::path).is_some_and(markup);
        if is_markup && text == ">" {
            self.close_tag();
        }
        if !self.active_served() && !self.ext_serves(Feature::Complete) {
            // No server: tag suggestions still come in markup files.
            self.follow_completion();
            let auto = self.settings.on(settings::Key::AutoComplete);
            if auto && self.intel.completion.is_none() && !text.is_empty() && text.chars().all(ident) {
                let start = self.active_tab().and_then(Tab::buf).map(|b| b.word_start());
                if let Some(start) = start {
                    let mut items = self.emmet_items(start);
                    items.extend(self.snippet_items());
                    if !items.is_empty() {
                        self.intel.completion = Some(Completion { start, items, sel: 0 });
                        self.follow_completion();
                    }
                }
            }
            return;
        }
        self.hide_hover();
        self.follow_completion();
        let Some(b) = self.active_tab().and_then(Tab::buf) else {
            return;
        };
        let chars: Vec<char> = b.lines[b.cur.row].text.chars().collect();
        let before = |n: usize| b.cur.col.checked_sub(n).and_then(|i| chars.get(i).copied());
        let word = b.word_start();
        let starts_word = chars.get(word.col).is_some_and(|c| !c.is_ascii_digit());
        let typed_ident = !text.is_empty() && text.chars().all(ident);
        let trigger = text == "."
            || (text == ":" && before(2) == Some(':'))
            || (text == ">" && before(2) == Some('-'));
        // Parameter hints: open on ( and , ; gone on ) or once the caret leaves the line.
        match text {
            "(" | "," => self.request_signature(),
            ")" => self.intel.signature = None,
            _ => {}
        }
        let trigger = trigger || self.ext_trigger(&text);
        let auto = self.settings.on(settings::Key::AutoComplete);
        if auto && ((typed_ident && starts_word && self.intel.completion.is_none()) || trigger) {
            self.request_completion();
        }
    }

    /// The typed part of the word being completed; None once the cursor left it.
    fn completion_prefix(&self) -> Option<String> {
        let c = self.intel.completion.as_ref()?;
        let b = self.active_tab()?.buf()?;
        if b.cur.row != c.start.row || b.cur.col < c.start.col {
            return None;
        }
        let p: String = b.lines[b.cur.row]
            .text
            .chars()
            .skip(c.start.col)
            .take(b.cur.col - c.start.col)
            .collect();
        p.chars().all(ident).then_some(p)
    }

    /// Closes the list if the cursor left the word; starts at the top again otherwise.
    pub(crate) fn follow_completion(&mut self) {
        if self.intel.completion.is_some() && self.completion_prefix().is_none() {
            self.intel.completion = None;
        }
        if let Some(c) = &mut self.intel.completion {
            c.sel = 0;
        }
    }

    /// Indexes of the items that match what was typed, best first.
    fn completion_list(&self) -> Vec<usize> {
        let (Some(c), Some(p)) = (&self.intel.completion, self.completion_prefix()) else {
            return vec![];
        };
        if p.is_empty() {
            return (0..c.items.len()).collect();
        }
        let mut v: Vec<(u32, usize, usize)> = c
            .items
            .iter()
            .enumerate()
            // Tag suggestions only by their start, so they never crowd the server's.
            .filter(|(_, it)| it.detail != EMMET || it.filter.starts_with(&p))
            // Equal scores keep the server's order; tags go shortest first (div before dialog).
            .filter_map(|(i, it)| {
                let short = if it.detail == EMMET { it.filter.len() } else { 0 };
                fuzzy::score(&p, &it.filter).map(|(s, _)| (s, short, i))
            })
            .collect();
        v.sort();
        v.into_iter().map(|x| x.2).collect()
    }

    /// Keys for an open completion list. False: not ours.
    pub(crate) fn completion_key(&mut self, key: &str) -> bool {
        if self.actions_key(key) {
            return true;
        }
        if key == "escape"
            && self.intel.completion.is_none()
            && self.intel.signature.take().is_some()
        {
            return true;
        }
        let list = self.completion_list();
        let Some(c) = &mut self.intel.completion else {
            return false;
        };
        if list.is_empty() {
            return false;
        }
        let n = list.len();
        match key {
            "up" => c.sel = (c.sel + n - 1) % n,
            "down" => c.sel = (c.sel + 1) % n,
            "escape" => self.intel.completion = None,
            "enter" | "tab" => {
                let i = list[c.sel.min(n - 1)];
                self.accept_completion(i);
            }
            _ => return false,
        }
        true
    }

    fn accept_completion(&mut self, i: usize) {
        let Some(c) = self.intel.completion.take() else {
            return;
        };
        let it = c.items[i].clone();
        let path = self.active_tab().and_then(Tab::path).map(Path::to_path_buf);
        let is_markup = path.as_deref().is_some_and(markup);
        let (extra, raw) = (it.extra.clone(), it.raw.clone());
        let Some(b) = self.buf_mut() else {
            return;
        };
        let cur = b.cur;
        let line: String = b.lines[cur.row].text.to_string();
        let mut start = c.start;
        if let Some((l, c16)) = it.edit_start
            && l == cur.row
        {
            start.col = lsp::col_from16(&line, c16).min(cur.col);
        }
        let (mut text, mut snippet) = (it.insert, it.snippet);
        // A tag name picked after `<` gets its closing tag too, the cursor between.
        let before = start.col.checked_sub(1).and_then(|i| line.chars().nth(i));
        let next = line.chars().nth(cur.col);
        if is_markup
            && before == Some('<')
            && next != Some('>')
            && !text.is_empty()
            && text.chars().all(|ch| ch.is_ascii_alphanumeric() || "-.:_".contains(ch))
        {
            text = if VOID.contains(&text.as_str()) { format!("{text}>") } else { format!("{text}>$0</{text}>") };
            snippet = true;
        }
        if snippet && text.contains('\n') {
            // Later lines start at this line's indent (LSP's adjustIndentation).
            let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
            text = text.replace('\n', &format!("\n{indent}"));
        }
        let (text, at) = if snippet { lsp::expand_snippet(&text) } else { (text, None) };
        b.select(start, cur);
        b.replace_selection(&text);
        if let Some(k) = at {
            let mut p = start;
            for ch in text.chars().take(k) {
                if ch == '\n' {
                    p = Pos::new(p.row + 1, 0);
                } else {
                    p.col += 1;
                }
            }
            b.move_to(p, false);
        }
        // Its auto-import: sent with it, or (TypeScript and others) only when asked for.
        if let Some(path) = path {
            if !extra.is_empty() {
                self.apply_extra_edits(&path, &extra);
            } else if !raw["data"].is_null() {
                self.lsp_sync();
                if let Some(r) = self.running(&path) {
                    let id = r.client.request("completionItem/resolve", raw);
                    r.wait.insert(id, Wait::CompletionExtra(path));
                }
            }
        }
        self.reveal_cursor();
    }

    /// Edits that come with a picked suggestion (imports at the top): applied to the
    /// file's buffer, the cursor moved down by the lines they add above it.
    fn apply_extra_edits(&mut self, path: &Path, edits: &lsp::Edits) {
        if edits.is_empty() {
            return;
        }
        let Some(Tab { doc: Doc::File { buf, .. }, .. }) = self.tabs.iter_mut().find(|t| t.path().is_some_and(|q| lsp::same_file(q, path))) else {
            return;
        };
        let old = buf.text_lf();
        let (cur, anchor) = (buf.cur, buf.anchor);
        let text = lsp::apply_edits(&old, edits);
        buf.set_text(&text);
        buf.cur = buf.clamp(moved_by_edits(&old, &text, edits, cur));
        buf.anchor = buf.clamp(moved_by_edits(&old, &text, edits, anchor));
        self.status = Some("Added the import".into());
    }

    pub(crate) fn intel_close_completion(&mut self) {
        self.intel.completion = None;
    }

    // ---------- rename ----------

    pub(crate) fn start_rename(&mut self) {
        let Some((path, b)) = self.active_tab().and_then(|t| Some((t.path()?, t.buf()?))) else {
            return;
        };
        if !self.active_served() {
            return self.no_server();
        }
        let start = b.word_start();
        let word: String = b.lines[start.row]
            .text
            .chars()
            .skip(start.col)
            .take_while(|&c| ident(c))
            .collect();
        if word.is_empty() {
            self.status = Some("Put the cursor on a name to rename it".into());
            return;
        }
        self.intel.rename_at = Some((path.to_path_buf(), b.cur));
        self.intel.rename_to = word;
        self.field = Some(Field::Rename);
    }

    pub(crate) fn do_rename(&mut self) {
        self.field = None;
        let Some((path, p)) = self.intel.rename_at.take() else {
            return;
        };
        let name = self.intel.rename_to.trim().to_string();
        if name.is_empty() || self.active_tab().and_then(Tab::path) != Some(&path) {
            return;
        }
        if self
            .lsp_at(
                Wait::Rename,
                "textDocument/rename",
                p,
                json!({ "newName": name }),
            )
            .is_none()
        {
            self.no_server();
        }
    }

    /// Applies a rename: open files change as one undo step each, others on disk.
    /// `verb` names it in the status bar ("Renamed 3 places in 1 file"); None stays quiet.
    pub(crate) fn apply_workspace_edit(&mut self, v: &Value, verb: Option<&str>) {
        let all = lsp::workspace_edits(v);
        if all.is_empty() {
            if verb.is_some() {
                self.status = Some("This can't be renamed".into());
            }
            return;
        }
        let mut n = 0;
        for (p, edits) in &all {
            n += edits.len();
            let tab = self
                .tabs
                .iter_mut()
                .find(|t| t.path().is_some_and(|q| lsp::same_file(q, p)));
            if let Some(Tab {
                doc: Doc::File { buf, .. },
                ..
            }) = tab
            {
                let old = buf.text_lf();
                let (cur, anchor) = (buf.cur, buf.anchor);
                let text = lsp::apply_edits(&old, edits);
                buf.set_text(&text);
                buf.cur = buf.clamp(moved_by_edits(&old, &text, edits, cur));
                buf.anchor = buf.clamp(moved_by_edits(&old, &text, edits, anchor));
            } else if let Ok(text) = std::fs::read_to_string(p) {
                let _ = std::fs::write(p, lsp::apply_edits(&text, edits));
            }
        }
        let files = if all.len() == 1 {
            "1 file".into()
        } else {
            format!("{} files", all.len())
        };
        if let Some(verb) = verb {
            self.status = Some(format!("{verb} {n} places in {files}").into());
        }
    }

    // ---------- quick fixes ----------

    /// Asks for the quick fixes at the caret (or selection), passing the problems there.
    pub(crate) fn request_actions(&mut self) {
        let Some((path, b)) = self
            .active_tab()
            .and_then(|t| Some((t.path()?.to_path_buf(), t.buf()?)))
        else {
            return;
        };
        let (a, z) = (b.cur.min(b.anchor), b.cur.max(b.anchor));
        let p16 = |p: Pos| {
            (
                p.row,
                b.lines.get(p.row).map_or(0, |l| lsp::col16(&l.text, p.col)),
            )
        };
        let (a16, z16) = (p16(a), p16(z));
        let here: Vec<Value> = self
            .intel
            .diags
            .get(&key(&path))
            .into_iter()
            .flat_map(|e| e.1.iter().flatten())
            .filter(|d| d.start.0 <= z16.0 && d.end.0 >= a16.0)
            .map(|d| d.raw.clone())
            .collect();
        let range = json!({ "start": { "line": a16.0, "character": a16.1 },
                            "end": { "line": z16.0, "character": z16.1 } });
        let params = json!({ "textDocument": { "uri": lsp::uri(&path) }, "range": range,
                             "context": { "diagnostics": here } });
        self.lsp_sync();
        self.intel.actions = None;
        let server = match self.running(&path) {
            Some(r) => {
                let id = r.client.request("textDocument/codeAction", params);
                r.wait.insert(id, Wait::Actions);
                true
            }
            None => false,
        };
        if !self.ext_quick_fixes(a, z) && !server {
            self.no_server();
        }
    }

    /// Quick fixes that came in (from the server or an extension), added to those shown.
    pub(crate) fn offer_actions(&mut self, list: Vec<Value>) {
        let mut list: Vec<Value> = list
            .into_iter()
            .filter(|a| a["disabled"].is_null())
            .collect();
        if let Some((old, _)) = self.intel.actions.take() {
            list.extend(old);
        }
        // Fixes for the problem first (preferred ones on top), refactors after.
        list.sort_by_key(|a| {
            let fix = a["kind"]
                .as_str()
                .is_some_and(|k| k.starts_with("quickfix"));
            (!a["isPreferred"].as_bool().unwrap_or(false), !fix)
        });
        if list.is_empty() {
            if !self.ext_waiting(Feature::Actions) {
                self.status = Some("No quick fixes here".into());
            }
        } else {
            self.intel.completion = None;
            self.intel.actions = Some((list, 0));
        }
    }

    /// Carries out a quick fix: its edit, then its command. Asks the server to fill in
    /// the edit first when it sent only a sketch (`resolve`).
    fn run_action(&mut self, a: Value, resolve: bool) {
        if !a["ki_ext"].is_null() {
            return self.ext_run_action(&a);
        }
        let path = self.active_tab().and_then(Tab::path).map(Path::to_path_buf);
        if resolve && a["edit"].is_null() && !a["data"].is_null() {
            if let Some(r) = path.as_deref().and_then(|p| self.running(p)) {
                let id = r.client.request("codeAction/resolve", a);
                r.wait.insert(id, Wait::Resolved);
            }
            return;
        }
        if !a["edit"].is_null() {
            self.apply_workspace_edit(&a["edit"], None);
        }
        // A Command is either the action itself or its `command` field.
        let cmd = if a["command"].is_string() {
            &a
        } else {
            &a["command"]
        };
        if let Some(name) = cmd["command"].as_str()
            && let Some(r) = path.as_deref().and_then(|p| self.running(p))
        {
            r.client.request(
                "workspace/executeCommand",
                json!({ "command": name, "arguments": cmd["arguments"].clone() }),
            );
        }
        if let Some(t) = a["title"].as_str() {
            self.status = Some(t.to_string().into());
        }
    }

    /// Keys while the quick-fix list is open. False: not ours (and the list closes).
    fn actions_key(&mut self, key: &str) -> bool {
        let Some((list, sel)) = &mut self.intel.actions else {
            return false;
        };
        let n = list.len();
        match key {
            "up" => *sel = (*sel + n - 1) % n,
            "down" => *sel = (*sel + 1) % n,
            "enter" | "tab" => {
                let a = list[*sel].clone();
                self.intel.actions = None;
                self.run_action(a, true);
            }
            "escape" => self.intel.actions = None,
            _ => {
                self.intel.actions = None;
                return false;
            }
        }
        true
    }

    fn actions_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (list, sel) = self.intel.actions.as_ref()?;
        Some(
            div()
                .id("actions")
                .occlude()
                .min_w(u(260.))
                .max_w(u(520.))
                .max_h(u(26. * 10. + 8.))
                .overflow_y_scroll()
                .p(u(4.))
                .flex()
                .flex_col()
                .rounded(u(R_ROW))
                .bg(rgba(OVERLAY))
                .border_1()
                .border_color(rgba(LINE_STRONG))
                .shadow_md()
                .font_family(UI_FONT)
                .text_size(u(SMALL_SIZE))
                .children(list.iter().enumerate().map(|(i, a)| {
                    let fix = a["kind"]
                        .as_str()
                        .is_some_and(|k| k.starts_with("quickfix"));
                    let a = a.clone();
                    div()
                        .id(("action", i))
                        .h(u(26.))
                        .px(u(8.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(u(8.))
                        .rounded(u(6.))
                        .cursor_pointer()
                        .when(i == *sel, |d| d.bg(rgba(SELECT)))
                        .hover(|d| d.bg(rgba(HOVER)))
                        .child(icon_sized(
                            if fix { "sparkles" } else { "type" },
                            TEXT_3,
                            14.,
                        ))
                        .child(
                            clip(a["title"].as_str().unwrap_or("").to_string())
                                .text_color(rgba(TEXT_STRONG)),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.intel.actions = None;
                                this.run_action(a.clone(), true);
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                }))
                .into_any_element(),
        )
    }

    // ---------- drawing ----------

    /// Problems of the open file on screen rows `range`: (from, to, severity, unused) in
    /// char columns.
    pub(crate) fn row_diags(&self, ti: usize, range: &Range<usize>) -> Vec<(Pos, Pos, u8, bool)> {
        let Some((path, b)) = self.tabs.get(ti).and_then(|t| Some((t.path()?, t.buf()?))) else {
            return vec![];
        };
        let col = |(l, c): (usize, usize)| {
            Pos::new(l, b.lines.get(l).map_or(0, |x| lsp::col_from16(&x.text, c)))
        };
        self.intel
            .diags
            .get(&key(path))
            .into_iter()
            .flat_map(|e| e.1.iter().flatten())
            .filter(|d| {
                (d.severity <= 3 || d.faded) && d.start.0 < range.end && d.end.0 >= range.start
            })
            .map(|d| {
                let (a, mut z) = (col(d.start), col(d.end));
                if a == z {
                    z.col += 1; // a point still gets a mark
                }
                (a, z, d.severity, d.faded)
            })
            .collect()
    }

    /// Error and warning counts over the project, and what the server is busy with.
    pub(crate) fn intel_status(&self) -> (usize, usize, Option<String>) {
        let all = self.intel.diags.values().flat_map(|e| e.1.iter().flatten());
        let errors = all.clone().filter(|d| d.severity == 1).count();
        let warnings = all.filter(|d| d.severity == 2).count();
        let busy = self.intel.servers.values().find_map(|s| match s {
            State::On(r) => r.progress.values().next().cloned(),
            _ => None,
        });
        // Notes about other files' servers stay out of the way; "no server" too.
        let note = self.server_note().filter(|n| !n.starts_with("No code"));
        (errors, warnings, busy.or(note))
    }

    /// Asks for symbols when quick open's @ or # query needs new ones. True when the
    /// list was cleared.
    fn symbol_tick(&mut self) -> bool {
        let Popover::QuickOpen { query, .. } = &self.popover else {
            return false;
        };
        let Some(path) = self.active_tab().and_then(Tab::path).map(Path::to_path_buf) else {
            return false;
        };
        let (key, method, params) = match query.chars().next() {
            Some('@') => {
                let edits = self.active_tab().and_then(Tab::buf).map_or(0, |b| b.edits);
                (
                    format!("@{}#{edits}", key(&path)),
                    "textDocument/documentSymbol",
                    json!({ "textDocument": { "uri": lsp::uri(&path) } }),
                )
            }
            Some('#') => (
                query.clone(),
                "workspace/symbol",
                json!({ "query": query[1..].trim() }),
            ),
            _ => return false,
        };
        if key == self.intel.sym_key {
            return false;
        }
        self.intel.sym_key = key.clone();
        self.intel.symbols.clear();
        let file = key.starts_with('@').then(|| path.clone());
        if let Some(r) = self.running(&path) {
            let id = r.client.request(method, params);
            r.wait.insert(id, Wait::Symbols(key, file));
        }
        true
    }

    /// Symbols matching quick open's @ / # query: index and matched name bytes.
    pub(crate) fn symbol_results(&self, query: &str) -> Vec<(usize, Vec<usize>)> {
        let q = query.get(1..).unwrap_or("").trim();
        let s = &self.intel.symbols;
        if q.is_empty() {
            return (0..s.len().min(500)).map(|i| (i, vec![])).collect();
        }
        let mut v: Vec<(u32, usize, Vec<usize>)> = s
            .iter()
            .enumerate()
            .filter_map(|(i, x)| fuzzy::score(q, &x.name).map(|(sc, p)| (sc, i, p)))
            .collect();
        v.sort_by_key(|h| (h.0, h.1));
        v.into_iter().take(500).map(|(_, i, p)| (i, p)).collect()
    }

    pub(crate) fn symbol(&self, i: usize) -> Option<&lsp::Symbol> {
        self.intel.symbols.get(i)
    }

    /// Opens symbol `i` and closes quick open.
    pub(crate) fn go_to_symbol(&mut self, i: usize) {
        let Some((Some(p), (l, c))) = self.intel.symbols.get(i).map(|s| (s.path.clone(), s.at))
        else {
            return;
        };
        self.popover = Popover::None;
        self.goto16(p, l, c);
    }

    /// Whether symbols are on their way (for the quick open's empty text).
    pub(crate) fn symbols_served(&self) -> bool {
        self.active_served()
    }

    /// The parameter hints card, to hang above the caret on `row`.
    pub(crate) fn signature_card(&self, row: usize) -> Option<AnyElement> {
        let (r, label, active, doc) = self.intel.signature.as_ref()?;
        if *r != row {
            return None;
        }
        let hl: Vec<(Range<usize>, HighlightStyle)> = active
            .filter(|(a, b)| a < b && *b <= label.len())
            .map(|(a, b)| {
                (
                    a..b,
                    HighlightStyle {
                        color: Some(rgba(TEXT_STRONG).into()),
                        background_color: Some(rgba(CODE_SELECT).into()),
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                )
            })
            .into_iter()
            .collect();
        Some(
            div()
                .max_w(u(560.))
                .p(u(8.))
                .flex()
                .flex_col()
                .gap(u(6.))
                .rounded(u(R_ROW))
                .bg(rgba(OVERLAY))
                .border_1()
                .border_color(rgba(LINE_STRONG))
                .shadow_md()
                .whitespace_normal()
                .child(
                    div()
                        .font_family(code_font())
                        .text_size(u(SMALL_SIZE))
                        .text_color(rgba(CODE))
                        .child(StyledText::new(label.clone()).with_highlights(hl)),
                )
                .when(!doc.is_empty(), |d| {
                    d.child(
                        div()
                            .font_family(UI_FONT)
                            .text_size(u(SMALL_SIZE))
                            .text_color(rgba(TEXT_2))
                            .child(doc.lines().take(6).collect::<Vec<_>>().join("\n")),
                    )
                })
                .into_any_element(),
        )
    }

    pub(crate) fn request_signature(&mut self) {
        let Some(cur) = self.active_tab().and_then(Tab::buf).map(|b| b.cur) else {
            return;
        };
        if self
            .lsp_at(
                Wait::Signature,
                "textDocument/signatureHelp",
                cur,
                json!({}),
            )
            .is_none()
        {
            self.no_server();
        }
    }

    /// The completion list, to hang under the cursor.
    pub(crate) fn completion_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(a) = self.actions_card(cx) {
            return Some(a);
        }
        let list = self.completion_list();
        let c = self.intel.completion.as_ref()?;
        if list.is_empty() {
            return None;
        }
        const SHOW: usize = 10;
        let prefix = self.completion_prefix().unwrap_or_default();
        let sel = c.sel.min(list.len() - 1);
        let top = sel.saturating_sub(SHOW - 1);
        Some(
            div()
                .id("completion")
                .occlude()
                .w(u(420.))
                .p(u(4.))
                .flex()
                .flex_col()
                .rounded(u(R_ROW))
                .bg(rgba(OVERLAY))
                .border_1()
                .border_color(rgba(LINE_STRONG))
                .shadow_md()
                .font_family(code_font())
                .text_size(u(SMALL_SIZE))
                .children(
                    list.iter()
                        .enumerate()
                        .skip(top)
                        .take(SHOW)
                        .map(|(row, &i)| {
                            let it = &c.items[i];
                            let (glyph, color) = kind_look(it.kind);
                            let mut tint = rgba(color);
                            tint.a = 0.16;
                            // The typed letters in the accent, like Go to file.
                            let hits = if it.filter == it.label {
                                fuzzy::score(&prefix, &it.label).map_or(vec![], |(_, h)| h)
                            } else {
                                vec![]
                            };
                            let runs = it.label.char_indices().map(|(k, ch)| {
                                div()
                                    .when(hits.contains(&k), |d| d.text_color(rgba(FOCUS)).font_weight(FontWeight::SEMIBOLD))
                                    .child(ch.to_string())
                            });
                            div()
                                .id(("completion-item", i))
                                .h(u(26.))
                                .pl(u(4.))
                                .pr(u(8.))
                                .flex()
                                .items_center()
                                .gap(u(8.))
                                .rounded(u(6.))
                                .cursor_pointer()
                                .when(row == sel, |d| d.bg(rgba(SELECT)))
                                .hover(|d| d.bg(rgba(HOVER)))
                                .child(
                                    div()
                                        .size(u(18.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(u(4.))
                                        .bg(tint)
                                        .child(icon(glyph, color).size(u(14.))),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_color(rgba(TEXT_STRONG))
                                        .children(runs),
                                )
                                .child(div().flex_1())
                                .child(
                                    clip(it.detail.clone())
                                        .max_w(u(200.))
                                        .text_color(rgba(if row == sel { TEXT_2 } else { TEXT_3 })),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.accept_completion(i);
                                        cx.stop_propagation();
                                        cx.notify();
                                    }),
                                )
                        }),
                ),
        )
        .map(IntoElement::into_any_element)
    }

    /// The hover card for row `row`, if the mouse rests there.
    pub(crate) fn hover_card(
        &self,
        row: usize,
        cx: &mut Context<Self>,
    ) -> Option<(Pos, AnyElement)> {
        let h = self.intel.hover.as_ref()?;
        if h.pos.row != row || (h.diags.is_empty() && h.blocks.is_empty()) {
            return None;
        }
        // Each text goes through here, so the mouse can find it and a selection shows.
        h.pieces.borrow_mut().clear();
        let piece = |text: &str, mut runs: Vec<TextRun>, links: &[(Range<usize>, String)]| {
            let mut pieces = h.pieces.borrow_mut();
            if let Some(sel) = h.sel_in(pieces.len(), text.len()) {
                runs = mark_runs(runs, sel, rgba(CODE_SELECT).into());
            }
            let t = StyledText::new(text.to_string()).with_runs(runs);
            pieces.push((t.layout().clone(), text.to_string(), links.to_vec()));
            t
        };
        let rich = |r: &Rich, color: u32, bold: bool| {
            let (mut runs, mut at) = (agent_ui::rich_runs(r, color, bold), 0);
            for run in &mut runs {
                if r.links.iter().any(|l| l.0.contains(&at)) {
                    run.underline = Some(gpui::UnderlineStyle { thickness: px(1.), ..Default::default() });
                }
                at += run.len;
            }
            piece(&r.text, runs, &r.links)
        };
        let file_lang = self.hover_doc().and_then(Tab::path).and_then(syntax::for_path);
        let card = div()
            .id("hover")
            .occlude()
            .map(|d| if h.over_link { d.cursor_pointer() } else { d.cursor_text() })
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                this.intel.hover_inside = *inside;
                if !*inside {
                    this.intel.hover_leave = Some(Instant::now());
                }
                cx.notify();
            }))
            // Dragging selects; a plain click follows the link under it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let Some(h) = &mut this.intel.hover else { return };
                    let Some(((i, at), _)) = h.hit(ev.position) else { return };
                    let (a, z) = h.pieces.borrow().get(i).map_or((at, at), |p| match ev.click_count {
                        1 => (at, at),
                        2 => word_at(&p.1, at),
                        _ => (0, p.1.len()),
                    });
                    h.sel = Some(((i, a), (i, z)));
                    h.dragging = ev.click_count == 1;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let Some(h) = &mut this.intel.hover else { return };
                let Some((at, link)) = h.hit(ev.position) else { return };
                let was = (h.sel, h.over_link);
                h.over_link = link.is_some() && !h.dragging;
                if h.dragging && ev.pressed_button == Some(MouseButton::Left) {
                    h.sel = h.sel.map(|(a, _)| (a, at));
                }
                if was != (h.sel, h.over_link) {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| {
                    let Some(h) = &mut this.intel.hover else { return };
                    h.dragging = false;
                    if h.sel.is_some_and(|(a, b)| a == b) {
                        h.sel = None;
                        if let Some((_, Some(to))) = h.hit(ev.position) {
                            this.hide_hover();
                            this.agent_follow(&to, cx);
                        }
                    }
                    cx.notify();
                }),
            )
            .max_w(u(560.))
            .max_h(u(320.))
            .overflow_y_scroll()
            .p(u(10.))
            .flex()
            .flex_col()
            .gap(u(8.))
            .rounded(u(R_ROW))
            .bg(rgba(OVERLAY))
            .border_1()
            .border_color(rgba(LINE_STRONG))
            .shadow_md()
            .font_family(UI_FONT)
            .text_size(u(SMALL_SIZE))
            .whitespace_normal()
            .children(h.diags.iter().map(|(sev, m)| {
                div()
                    .flex()
                    .gap(u(8.))
                    .child(
                        div()
                            .mt(u(5.))
                            .size(u(8.))
                            .flex_none()
                            .rounded_full()
                            .bg(rgba(match *sev { 1 => DIAG_ERROR, 2 => DIAG_WARN, _ => DIAG_INFO })),
                    )
                    .child(div().flex_1().min_w_0().child(rich(m, TEXT, false)))
            }))
            .when(!h.diags.is_empty(), |d| {
                let at = h.pos;
                d.child(
                    div()
                        .id("hover-fix")
                        .flex()
                        .items_center()
                        .gap(u(6.))
                        .text_color(rgba(FOCUS))
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .child("Quick fix…")
                        .children(self.keys(Cmd::QuickFix).map(|k| div().text_color(rgba(TEXT_3)).child(k)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hide_hover();
                            if let Some(b) = this.buf_mut() {
                                b.move_to(at, false);
                            }
                            this.request_actions();
                            cx.notify();
                        })),
                )
            })
            .children(h.blocks.iter().map(|b| match b {
                Block::Text(Kind::Head(_), r) => div().child(rich(r, TEXT_STRONG, true)),
                Block::Text(Kind::Item(depth, marker), r) => div()
                    .flex()
                    .pl(u(*depth as f32 * 14.))
                    .child(match marker.as_deref() {
                        Some("") => div().w(u(14.)).flex_none().pt(u(7.)).child(div().size(u(4.)).rounded_full().bg(rgba(TEXT_3))),
                        m => div().min_w(u(14.)).flex_none().pr(u(4.)).text_color(rgba(TEXT_3)).child(m.unwrap_or("").to_string()),
                    })
                    .child(div().flex_1().min_w_0().child(rich(r, TEXT_2, false))),
                Block::Text(_, r) => div().child(rich(r, TEXT_2, false)),
                Block::Table(rows) => div().flex().flex_col().gap(u(4.)).children(rows.iter().enumerate().map(|(y, row)| {
                    div().flex().gap(u(12.)).children(row.iter().map(|c| div().flex_1().min_w_0().child(rich(c, TEXT_2, y == 0))))
                })),
                Block::Rule => div(),
                Block::Code { text, ink, .. } => {
                    let run = |len: usize, color: Option<gpui::Hsla>| TextRun {
                        len,
                        font: font(code_font()),
                        color: color.unwrap_or(rgba(CODE).into()),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    // A fence without a language we know: the file's own.
                    let ink = match file_lang.filter(|_| ink.is_empty()) {
                        Some(l) => syntax::highlight(l, text),
                        None => ink.clone(),
                    };
                    let (mut runs, mut at) = (vec![], 0);
                    for (r, k) in ink {
                        if r.start > at {
                            runs.push(run(r.start - at, None));
                        }
                        runs.push(run(r.len(), editor::style_for(k).color));
                        at = r.end;
                    }
                    if at < text.len() {
                        runs.push(run(text.len() - at, None));
                    }
                    div().px(u(8.)).py(u(6.)).rounded(u(6.)).bg(rgba(RAISED)).child(piece(text, runs, &[]))
                }
            }));
        Some((h.pos, card.into_any_element()))
    }

    /// The box F2 opens.
    pub(crate) fn rename_bar(&self, cx: &mut Context<Self>) -> Div {
        div()
            .absolute()
            .top(u(8.))
            .right(u(16.))
            .w(u(360.))
            .p(u(8.))
            .flex()
            .flex_col()
            .gap(u(6.))
            .rounded(u(R_CARD))
            .bg(rgba(OVERLAY))
            .border_1()
            .border_color(rgba(LINE_STRONG))
            .shadow_md()
            .text_size(u(TINY_SIZE))
            .text_color(rgba(TEXT_3))
            .child("Rename symbol · Enter to rename everywhere, Esc to cancel")
            .child(self.text_field("rename", Field::Rename, "New name", cx))
    }
}

/// Where `p` (in `old`) ends up once `edits` made `new`: it moves by what the edits
/// ending at or before it added or took away.
fn moved_by_edits(old: &str, new: &str, edits: &lsp::Edits, p: Pos) -> Pos {
    let lines: Vec<&str> = old.split('\n').collect();
    let off = |row: usize, col: usize| -> usize {
        lines.iter().take(row).map(|l| l.chars().count() + 1).sum::<usize>() + col
    };
    let off16 = |(l, c16): (usize, usize)| off(l, lines.get(l).map_or(0, |s| lsp::col_from16(s, c16)));
    let at = off(p.row, p.col);
    let d: isize = edits
        .iter()
        .filter(|e| off16(e.1) <= at)
        .map(|e| e.2.chars().count() as isize - (off16(e.1) - off16(e.0)) as isize)
        .sum();
    let mut left = (at as isize + d).max(0) as usize;
    for (row, l) in new.split('\n').enumerate() {
        let n = l.chars().count();
        if left <= n {
            return Pos::new(row, left);
        }
        left -= n + 1;
    }
    p
}

#[test]
fn cursor_follows_an_import_above_it() {
    let old = "greetTheWorld\n";
    let edits = vec![((0, 0), (0, 0), "import { g } from \"./u\";\n\n".to_string())];
    let new = lsp::apply_edits(old, &edits);
    assert_eq!(moved_by_edits(old, &new, &edits, Pos::new(0, 13)), Pos::new(2, 13));
}

/// The detail every tag suggestion carries; it also marks them.
const EMMET: &str = "Emmet abbreviation";

/// HTML elements offered as tag suggestions.
const TAGS: &[&str] = &[
    "a", "abbr", "address", "area", "article", "aside", "audio", "b", "blockquote", "body", "br",
    "button", "canvas", "caption", "code", "col", "dd", "details", "dialog", "div", "dl", "dt", "em",
    "embed", "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6",
    "head", "header", "hr", "html", "i", "iframe", "img", "input", "label", "legend", "li", "link",
    "main", "mark", "meta", "nav", "noscript", "ol", "optgroup", "option", "output", "p", "picture",
    "pre", "progress", "section", "select", "slot", "small", "source", "span", "strong", "style",
    "sub", "summary", "sup", "svg", "table", "tbody", "td", "template", "textarea", "tfoot", "th",
    "thead", "time", "title", "tr", "u", "ul", "video",
];
/// Elements that never close in HTML.
const VOID: &[&str] = &[
    "area", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr",
];

fn markup(path: &Path) -> bool {
    let e = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(e.as_str(), "html" | "htm" | "xhtml" | "jsx" | "tsx" | "vue" | "svelte" | "astro" | "php")
}

/// The tag a line opens right before the cursor (`<div class="x">`), if any; not a
/// closing tag, a self-closing one, or a generic like `Vec<T>`.
fn open_tag(before: &[char]) -> Option<String> {
    let (&'>', rest) = before.split_last()? else {
        return None;
    };
    if rest.last() == Some(&'/') {
        return None;
    }
    let lt = rest.iter().rposition(|&c| c == '<')?;
    if rest[lt + 1..].contains(&'>') {
        return None;
    }
    if lt > 0 && (rest[lt - 1].is_alphanumeric() || rest[lt - 1] == '_') {
        return None;
    }
    let tag: String = rest[lt + 1..]
        .iter()
        .take_while(|c| c.is_alphanumeric() || "-.:_".contains(**c))
        .collect();
    tag.chars().next().filter(|c| c.is_alphabetic()).map(|_| tag)
}

/// Each completion kind's codicon and colour, from the syntax colours.
fn kind_look(kind: u8) -> (&'static str, u32) {
    match kind {
        2 | 3 | 4 => ("symbol-method", SYN_SELF),
        5 => ("symbol-field", SYN_KEYWORD),
        6 | 18 => ("symbol-variable", SYN_KEYWORD),
        7 | 22 => ("symbol-class", SYN_FUNCTION),
        8 | 25 => ("symbol-interface", SYN_FUNCTION),
        9 | 19 => ("symbol-namespace", TEXT_2),
        10 => ("symbol-property", SYN_KEYWORD),
        13 | 20 => ("symbol-enum", SYN_NUMBER),
        14 | 24 => ("symbol-keyword", TEXT_2),
        15 => ("symbol-snippet", SYN_STRING),
        12 | 21 => ("symbol-constant", SYN_NUMBER),
        17 => ("file", TEXT_2),
        _ => ("symbol-misc", TEXT_3),
    }
}

/// The columns of the name touching column `col`.
fn word_cols(text: &str, col: usize) -> (usize, usize) {
    let c: Vec<char> = text.chars().collect();
    let (mut a, mut z) = (col.min(c.len()), col.min(c.len()));
    while a > 0 && ident(c[a - 1]) {
        a -= 1;
    }
    while z < c.len() && ident(c[z]) {
        z += 1;
    }
    (a, z)
}

/// `runs` with `color` behind the bytes of `sel`.
fn mark_runs(runs: Vec<TextRun>, sel: Range<usize>, color: gpui::Hsla) -> Vec<TextRun> {
    let (mut out, mut at) = (vec![], 0);
    for r in runs {
        let end = at + r.len;
        let (a, z) = (sel.start.clamp(at, end), sel.end.clamp(at, end));
        for (len, on) in [(a - at, false), (z - a, true), (end - z, false)] {
            if len > 0 {
                let background_color = if on { Some(color) } else { r.background_color };
                out.push(TextRun { len, background_color, ..r.clone() });
            }
        }
        at = end;
    }
    out
}

#[cfg(test)]
mod tag_tests {
    use super::*;

    #[test]
    fn open_tags_are_found_before_the_cursor() {
        let t = |s: &str| open_tag(&s.chars().collect::<Vec<_>>());
        assert_eq!(t("  <div>").as_deref(), Some("div"));
        assert_eq!(t("<my-el class=\"a\">").as_deref(), Some("my-el"));
        assert_eq!(t("return (<Foo.Bar x={1}>").as_deref(), Some("Foo.Bar"));
        assert_eq!(t("<br/>"), None);
        assert_eq!(t("</div>"), None);
        assert_eq!(t("let v: Vec<u8>"), None);
        assert_eq!(t("a => b"), None);
    }
}

#[test]
fn selected_text_is_marked_and_names_found() {
    let run = |len| TextRun { len, font: font("x"), color: gpui::black(), background_color: None, underline: None, strikethrough: None };
    let out = mark_runs(vec![run(4), run(6)], 2..7, gpui::white());
    let got: Vec<_> = out.iter().map(|r| (r.len, r.background_color.is_some())).collect();
    assert_eq!(got, [(2, false), (2, true), (3, true), (3, false)]);
    assert_eq!(word_cols("<Button a/>", 3), (1, 7));
    assert_eq!(word_cols("<Button a/>", 7), (1, 7));
    assert_eq!(word_cols("a + b", 3), (3, 3));
}


/// `w` quoted for a shell when it holds anything but plain characters.
fn shell_word(w: &str) -> String {
    if !w.is_empty() && w.chars().all(|c| c.is_alphanumeric() || "-_=./:".contains(c)) {
        w.to_string()
    } else {
        format!("\"{}\"", w.replace('"', "\\\""))
    }
}

#[test]
fn shell_words_are_quoted_only_when_needed() {
    assert_eq!(shell_word("--lib"), "--lib");
    assert_eq!(shell_word("tests::a b"), "\"tests::a b\"");
}
