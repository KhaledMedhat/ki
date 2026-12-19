//! The window's side of VS Code extensions: starts the extension host (`exthost.rs`) for the
//! installed extensions with code, answers what they ask, and shows their messages, status
//! bar items and commands.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, mpsc};

use serde_json::{Value, json};

use super::*;

/// What the extension host side of KI holds.
#[derive(Default)]
pub(crate) struct ExtHostUi {
    pub(crate) host: Option<exthost::Host>,
    /// The host download, under way.
    pub(crate) getting: Option<mpsc::Receiver<Result<PathBuf, String>>>,
    /// Start (again) on the next tick: the folder or the installed extensions changed.
    pub(crate) want: bool,
    /// Commands the installed extensions declare: (id, "Category: Title").
    pub(crate) commands: Vec<(String, String)>,
    /// The extensions the host runs.
    exts: Vec<exthost::Ext>,
    /// Their keyboard shortcuts: KI's stroke sequence ("ctrl-k ctrl-s"), command, `when`.
    pub(crate) keys: Vec<(String, String, Option<String>)>,
    /// Commands the extensions registered while running.
    registered: HashSet<String>,
    /// Context keys extensions set (`setContext`), read by `when` clauses.
    context: HashMap<String, Value>,
    /// Their sidebar panels (view containers), each a dock entry; `Panel::Ext` indexes this.
    pub(crate) containers: Vec<Container>,
    /// Their tree views, in the containers above.
    views: Vec<View>,
    /// What they add to menus (the editor's right-click menu, their own submenus);
    /// `MenuItem::Ext` indexes this.
    pub(crate) menu: Vec<MenuEntry>,
    pub(crate) items: Vec<StatusItem>,
    pub(crate) notes: Vec<ExtNote>,
    /// Files the host has, as last sent.
    docs: HashMap<PathBuf, DocState>,
    /// The editor the host knows as active: its id and file.
    editor: Option<(String, PathBuf)>,
    editors_made: u32,
    /// The selection last sent for that editor.
    sel: Option<(Pos, Pos)>,
    /// Languages whose extensions were started (`onLanguage:`).
    langs: HashSet<String>,
    /// Problems by extension (owner), then file.
    diags: HashMap<String, HashMap<PathBuf, Vec<lsp::Diag>>>,
    /// Completion, hover, quick fix and formatting providers the extensions registered.
    providers: Vec<Provider>,
    /// KI's questions to providers, by request id, until answered.
    pending: HashMap<u32, Pending>,
    /// An extension's quick pick or input box, open in KI's picker until answered.
    asking: Option<Asking>,
    /// The extensions' own quick picks and input boxes (`createQuickPick`), by session: all
    /// they set so far.
    quick: HashMap<u64, Value>,
    /// What the open right-click menu's extension rows run with: `when` keys of the moment
    /// (`view`, `viewItem`) and the command's arguments.
    menu_ctx: Vec<(String, String)>,
    menu_args: Vec<Value>,
    /// Their webviews, by handle: panels (editor tabs) and sidebar views.
    pub(crate) webs: HashMap<String, WebRec>,
    /// Webview views the extensions provide (`registerWebviewViewProvider`): view id → the
    /// extension (`{id, location}`).
    web_providers: HashMap<String, Value>,
    web_next: u32,
    /// Pages from last time still to bring back (`ext_session`'s shape): panels wait for
    /// their extension's serializer, views give their saved state when resolved.
    restore: Value,
    /// The extensions behind those panels were asked to start (`onWebviewPanel:`).
    restore_started: bool,
    /// The theme pages were last given, for the editor and for the sidebar.
    looks: (String, String),
    /// Files shown by an extension's editor (`contributes.customEditors`) instead of KI's.
    custom: HashMap<PathBuf, Custom>,
    /// Open files already offered to those editors (once each, so "Reopen with" sticks).
    pub(crate) custom_seen: HashSet<PathBuf>,
    /// Editors the extensions registered: view type → (text-based, the extension, options).
    custom_providers: HashMap<String, (bool, Value, Value)>,
    /// Extensions' output channels (`createOutputChannel`): id → the log file the host
    /// writes. Revealing one opens it as a read-only tab.
    outputs: HashMap<String, PathBuf>,
    /// The readme on the open extension's page (Extensions): its id and page.
    readme: Option<Readme>,
}

struct Readme {
    id: String,
    web: Arc<web::ExtWeb>,
    page: Option<Rc<web::Page>>,
    making: bool,
}

/// A file in an extension's editor. A text-based one (`CustomTextEditorProvider`) keeps
/// its tab and buffer, which the page edits and KI saves; otherwise the extension keeps the
/// document, the tab is the page's, and KI keeps its undo list (edit ids) and saved point.
struct Custom {
    view_type: String,
    handle: Option<String>,
    text: bool,
    edits: Vec<u64>,
    at: usize,
    saved_at: usize,
}

/// An extension's webview.
pub(crate) struct WebRec {
    web: Arc<web::ExtWeb>,
    pub(crate) page: Option<Rc<web::Page>>,
    making: bool,
    /// The sidebar view it fills; None for a panel, an editor tab (`Doc::Web`, url "kiwv:<handle>").
    view: Option<String>,
    /// Messages for the page, held until it has loaded.
    queue: Vec<String>,
    /// Shown, as last told to the extension.
    visible: bool,
    view_type: String,
    /// What the page saved last (`setState`), kept to bring it back next time.
    state: Value,
    /// Its options, for the same.
    opts: Value,
    panel_opts: Value,
    /// A panel's tab icon.
    icon: Option<PathBuf>,
    /// A view's count on the dock (`badge`).
    badge: u64,
}

/// What an extension's quick pick or input box asks.
struct Asking {
    /// `showQuickPick` / `showInputBox`: the request to answer.
    req: Option<u32>,
    /// `createQuickPick` / `createInputBox`: its session, told what happens.
    session: Option<u64>,
    title: String,
    /// (handle, label) of each item.
    items: Vec<(u64, String)>,
    /// Ticked items of a pick-many list.
    picked: HashSet<u64>,
    many: bool,
    input: bool,
    password: bool,
    /// The typed text the extension last heard of.
    value: String,
}

/// A picker's question from its options (`title`, `placeHolder` / `placeholder`, `prompt`).
fn asking(req: Option<u32>, session: Option<u64>, o: &Value, input: bool) -> Asking {
    let what = if input { remote::Pick::ExtInput } else { remote::Pick::ExtPick };
    let title = ["title", "placeHolder", "placeholder", "prompt"]
        .iter()
        .filter_map(|k| o[*k].as_str())
        .find(|t| !t.is_empty())
        .map_or_else(|| what.title().to_string(), no_icons);
    Asking {
        req,
        session,
        title,
        items: vec![],
        picked: HashSet::new(),
        many: o["canPickMany"] == true || o["canSelectMany"] == true,
        input,
        password: o["password"] == true,
        value: o["value"].as_str().unwrap_or("").to_string(),
    }
}

/// A quick pick's items as (handle, label, description or detail, picked); separators left out.
fn quick_items(v: &Value) -> Vec<(u64, String, String, bool)> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["kind"] != -1 && i["type"] != "separator")
        .map(|i| {
            let text = |k: &str| no_icons(i[k].as_str().unwrap_or(""));
            let more = [text("description"), text("detail")].into_iter().find(|t| !t.is_empty()).unwrap_or_default();
            (i["handle"].as_u64().unwrap_or(0), text("label"), more, i["picked"] == true)
        })
        .collect()
}

/// A row an extension adds to one of VS Code's menus, or to a submenu of its own.
pub(crate) struct MenuEntry {
    /// "editor/context", or a submenu's id.
    menu: String,
    /// The command it runs, or else the submenu it opens.
    cmd: Option<String>,
    sub: Option<String>,
    title: String,
    /// The command's icon: "$(codicon)" or an SVG's path.
    icon: Option<String>,
    when: Option<String>,
    /// "name@order"; "navigation" goes first.
    group: String,
}

/// An extension's sidebar panel.
pub(crate) struct Container {
    pub(crate) id: String,
    pub(crate) title: String,
    /// One of the extension's SVG files, or a codicon as "$(name)".
    icon: Option<String>,
}

/// A tree an extension fills (`window.createTreeView`).
struct View {
    id: String,
    name: String,
    container: String,
    when: Option<String>,
    /// A webview view (`"type": "webview"`), not a tree.
    web: bool,
    /// The extension gave its data provider (else it is started with `onView:`).
    registered: bool,
    started: bool,
    message: Option<String>,
    /// Children by parent handle ("" for the top), as the extension gave them.
    items: HashMap<String, Vec<Value>>,
    /// Expanded items.
    open: HashSet<String>,
    /// Asked for, not answered yet.
    asked: HashSet<String>,
    /// The section is folded shut.
    folded: bool,
    /// Its count on the dock (`TreeView.badge`).
    badge: u64,
    /// Counts refreshes: answers asked for before the last one are dropped.
    generation: u32,
}

/// What a provider gives.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Feature {
    Complete,
    Hover,
    Actions,
    Format,
}

struct Provider {
    handle: u64,
    feature: Feature,
    /// VS Code document filters: language, scheme, pattern.
    selector: Value,
    /// Characters that open completion (".", "<").
    triggers: Vec<String>,
    /// A formatter's extension id and name, for choosing between formatters.
    ext: String,
    label: String,
}

enum Pending {
    /// Suggestions for the word starting here.
    Complete(u64, Pos),
    Hover(Pos),
    Actions(u64),
    /// A quick fix filled in (resolve), then carried out.
    Resolve(u64),
    /// Formatting of a file at this edit count; save after if true.
    Format(PathBuf, u64, bool),
    /// Children of these items (handles; "" for the top) of a tree view.
    Tree(String, Vec<String>, u32),
    /// An extension opened its document for this file: now its editor (with these details).
    CustomDoc(PathBuf, Value),
    /// It saved this file's document, as of this point in its undo list.
    CustomSaved(PathBuf, usize),
}

impl ExtHostUi {
    /// Starts on the first tick.
    pub(crate) fn new() -> Self {
        Self {
            want: true,
            ..Default::default()
        }
    }
}

struct DocState {
    edits: u64,
    lines: usize,
    /// UTF-16 length of the last line, so a change can cover the whole old text.
    last16: usize,
    /// Opened by an extension (`openTextDocument`), not shown in a tab.
    extra: bool,
}

pub(crate) struct StatusItem {
    entry: String,
    pub(crate) text: String,
    pub(crate) tooltip: String,
    pub(crate) command: Option<String>,
    pub(crate) left: bool,
    priority: f64,
}

/// A message from an extension, with its buttons; answered when one is clicked or it closes.
pub(crate) struct ExtNote {
    req: u32,
    pub(crate) from: String,
    pub(crate) text: String,
    pub(crate) error: bool,
    pub(crate) buttons: Vec<(String, i64)>,
}

impl Ki {
    /// Starts, restarts or stops the host, and takes in what it said. True if anything shows differently.
    pub(crate) fn exthost_tick(&mut self) -> bool {
        if std::mem::take(&mut self.exthost.want) {
            for e in self.intel.diags.values_mut() {
                e.1[2].clear();
            }
            let x = &mut self.exthost;
            x.host = None;
            x.items.clear();
            x.docs.clear();
            x.editor = None;
            x.sel = None;
            x.langs.clear();
            x.diags.clear();
            x.providers.clear();
            x.pending.clear();
            let exts = if self.no_folder {
                vec![]
            } else {
                openvsx::code_extensions()
            };
            x.commands = exts.iter().flat_map(declared_commands).collect();
            x.exts = exts.clone();
            x.keys = exts.iter().flat_map(declared_keys).collect();
            x.menu = exts.iter().flat_map(declared_menus).collect();
            x.registered.clear();
            x.context.clear();
            (x.containers, x.views) = (vec![], vec![]);
            x.webs.clear();
            x.web_providers.clear();
            x.restore_started = false;
            x.custom.clear();
            x.custom_seen.clear();
            x.custom_providers.clear();
            for e in &exts {
                let (c, v) = declared_views(e);
                x.containers.extend(c);
                x.views.extend(v);
            }
            if exts.is_empty() {
                x.getting = None;
                return true;
            }
            let (tx, rx) = mpsc::channel();
            // In WSL or on an SSH host, it runs there (`exthost::server_for`).
            let (root, list) = (self.root.clone(), exts.clone());
            std::thread::spawn(move || tx.send(exthost::server_for(&root, &list)));
            x.getting = Some(rx);
            self.status = Some(
                "Starting extensions (the first time, KI gets the extension host, about 80 MB)…"
                    .into(),
            );
        }
        let x = &mut self.exthost;
        if let Some(rx) = &x.getting {
            match rx.try_recv() {
                Ok(r) => {
                    x.getting = None;
                    let log = settings::data_dir().join("exthost.log");
                    let (user, project) = self.settings.others();
                    let config = exthost::configuration(&x.exts, user, project);
                    match r.and_then(|dir| exthost::Host::start(&dir, &self.root, &x.exts, config, &log)) {
                        Ok(h) => {
                            x.host = Some(h);
                            self.status = None;
                        }
                        Err(e) => {
                            self.status = Some(format!("Extensions could not start: {e}").into());
                            self.ssh_login_failed(&e);
                        }
                    }
                    return true;
                }
                Err(mpsc::TryRecvError::Disconnected) => x.getting = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let Some(h) = &mut x.host else { return false };
        if !h.alive() {
            x.host = None;
            x.items.clear();
            self.status = Some(
                format!(
                    "The extension host stopped (see {})",
                    settings::data_dir().join("exthost.log").display()
                )
                .into(),
            );
            return true;
        }
        self.ext_web_tick();
        // What is typed in an extension's own picker, for it to filter or check.
        let typed = match (&mut self.exthost.asking, &self.popover) {
            (Some(a), Popover::Pick { query, .. }) if a.session.is_some() && *query != a.value => {
                a.value = query.clone();
                a.session.map(|id| (id, query.clone()))
            }
            _ => None,
        };
        if let (Some((id, v)), Some(h)) = (typed, &mut self.exthost.host) {
            h.call("ExtHostQuickOpen", "$onDidChangeValue", json!([id, v]));
        }
        // A quick pick or input box closed without an answer.
        if self.exthost.asking.is_some()
            && !matches!(self.popover, Popover::Pick { what: remote::Pick::ExtPick | remote::Pick::ExtInput, .. })
        {
            self.ext_pick_done(None);
        }
        self.exthost_sync();
        let Some(h) = &mut self.exthost.host else {
            return false;
        };
        let evs = h.poll();
        let mut changed = false;
        for ev in evs {
            match ev {
                exthost::Event::Call {
                    req,
                    service,
                    method,
                    args,
                } => changed |= self.exthost_call(req, &service, &method, &args),
                exthost::Event::Reply { req, value } => {
                    trace(&format!("<- reply {req} {}", value.as_ref().unwrap_or(&Value::Null)));
                    if let Some(p) = self.exthost.pending.remove(&req) {
                        self.ext_answer(p, value.unwrap_or(Value::Null));
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// Answers one call from the host. True if anything shows differently.
    fn exthost_call(&mut self, req: u32, service: &str, method: &str, args: &[Value]) -> bool {
        trace(&format!("<- {service}.{method} {}", Value::Array(args.to_vec())));
        // Quick picks (`$show`, then `$setItems`), input boxes (`$input`) and the extensions'
        // own ones (`$createOrUpdate`, by session): KI's picker.
        // ponytail: item buttons, title buttons and live validation messages are not shown.
        if service.starts_with("MainThreadWebview") || service == "MainThreadCustomEditors" {
            return self.ext_webview_call(req, service, method, args);
        }
        if service == "MainThreadQuickOpen" {
            let done = match method {
                "$show" | "$input" => {
                    let input = method == "$input";
                    let o = args.get(if input { 0 } else { 1 }).cloned().unwrap_or(Value::Null);
                    self.ext_pick_done(None);
                    let a = asking(Some(req), None, &o, input);
                    let value = if input { o["value"].as_str().map(String::from) } else { None };
                    self.ext_ask_show(a, &Value::Null, value);
                    return true; // answered when the picker closes
                }
                "$setItems" => {
                    let list = quick_items(args.get(1).unwrap_or(&Value::Null));
                    if let Some(a) = &mut self.exthost.asking {
                        a.items = list.iter().map(|i| (i.0, i.1.clone())).collect();
                        a.picked.extend(list.iter().filter(|i| i.3).map(|i| i.0));
                    }
                    if let Popover::Pick { what: remote::Pick::ExtPick, items: rows, .. } = &mut self.popover {
                        *rows = list.into_iter().map(|i| (i.1, i.2)).collect();
                    }
                    true
                }
                "$createOrUpdate" => {
                    let p = args.first().and_then(Value::as_object).cloned().unwrap_or_default();
                    if let Some(id) = p.get("id").and_then(Value::as_u64) {
                        let st = self.exthost.quick.entry(id).or_insert_with(|| json!({}));
                        for (k, v) in &p {
                            st[k] = v.clone();
                        }
                        let st = st.clone();
                        let mine = self.exthost.asking.as_ref().is_some_and(|a| a.session == Some(id));
                        let shows = ["visible", "items", "title", "placeholder", "prompt", "value", "type"].iter().any(|k| p.contains_key(*k));
                        if st["visible"] == true && (mine || shows) {
                            if !mine {
                                self.ext_pick_done(None);
                            }
                            let input = st["type"] == "inputBox";
                            let a = asking(None, Some(id), &st, input);
                            let value = (!mine || p.contains_key("value")).then(|| st["value"].as_str().unwrap_or("").to_string());
                            self.ext_ask_show(a, &st["items"], value);
                        } else if p.get("visible") == Some(&json!(false)) {
                            if mine {
                                self.exthost.asking = None;
                                self.popover = Popover::None;
                            }
                            if let Some(h) = &mut self.exthost.host {
                                h.call("ExtHostQuickOpen", "$onDidHide", json!([id]));
                            }
                        }
                    }
                    true
                }
                "$dispose" => {
                    let id = args.first().and_then(Value::as_u64);
                    if let Some(id) = id {
                        self.exthost.quick.remove(&id);
                    }
                    if id.is_some() && self.exthost.asking.as_ref().is_some_and(|a| a.session == id) {
                        self.exthost.asking = None;
                        self.popover = Popover::None;
                    }
                    true
                }
                _ => false,
            };
            if done {
                if let Some(h) = &mut self.exthost.host {
                    h.reply(req, None);
                }
                return true;
            }
        }
        // The host forwards here the commands it doesn't have, the window's own ones among them.
        if (service, method) == ("MainThreadCommands", "$executeCommand") {
            let id = args.first().and_then(Value::as_str).unwrap_or("");
            let rest = args.get(1).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
            if self.window_command(id, rest) {
                if let Some(h) = &mut self.exthost.host {
                    h.reply(req, None);
                }
                return true;
            }
        }
        let x = &mut self.exthost;
        let s = |i: usize| {
            args.get(i)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let mut answer = None;
        let mut changed = false;
        match (service, method) {
            ("MainThreadWindow", "$getInitialState") => {
                answer = Some(json!({ "isFocused": true, "isActive": true }))
            }
            ("MainThreadChatSkills", "$getTools") => answer = Some(json!([])),
            ("MainThreadMessageService", "$showMessage") => {
                // Severity: 1 info, 2 warning, 3 error. The answer waits for a click.
                let from = args
                    .get(2)
                    .and_then(|o| o.pointer("/source/label"))
                    .and_then(Value::as_str)
                    .unwrap_or("Extension")
                    .to_string();
                let buttons = args
                    .get(3)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|b| Some((b["title"].as_str()?.to_string(), b["handle"].as_i64()?)))
                    .collect();
                x.notes.push(ExtNote {
                    req,
                    from,
                    text: s(1),
                    error: args.first().and_then(Value::as_i64) == Some(3),
                    buttons,
                });
                // At most three show; the oldest closes, answered as dismissed.
                while x.notes.len() > 3 {
                    let old = x.notes.remove(0);
                    if let Some(h) = &mut x.host {
                        h.reply(old.req, None);
                    }
                }
                return true;
            }
            ("MainThreadStatusBar", "$setEntry") => {
                let entry = s(0);
                let tooltip = match args.get(5) {
                    Some(Value::String(t)) => t.clone(),
                    Some(o) => o["value"].as_str().unwrap_or("").to_string(),
                    None => String::new(),
                };
                let item = StatusItem {
                    text: s(4),
                    tooltip,
                    command: args.get(7).and_then(|c| c["id"].as_str()).map(String::from),
                    left: args.get(10).and_then(Value::as_bool).unwrap_or(false),
                    priority: args.get(11).and_then(Value::as_f64).unwrap_or(0.),
                    entry: entry.clone(),
                };
                match x.items.iter_mut().find(|i| i.entry == entry) {
                    Some(i) => *i = item,
                    None => x.items.push(item),
                }
                // Higher priority sits further left on the left, further right on the right.
                x.items.sort_by(|a, b| b.priority.total_cmp(&a.priority));
                changed = true;
            }
            ("MainThreadTextEditors", "$tryApplyEdits") => {
                let path = x
                    .editor
                    .as_ref()
                    .filter(|e| Some(e.0.as_str()) == args.first().and_then(Value::as_str))
                    .map(|e| e.1.clone());
                if let Some(p) = path {
                    let edits: Vec<Value> = args
                        .get(2)
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(|e| lsp_edit(&e["range"], &e["text"]))
                        .collect();
                    self.apply_workspace_edit(&json!({ "changes": { lsp::uri(&p): edits } }), None);
                    answer = Some(json!(true));
                } else {
                    answer = Some(json!(false));
                }
                changed = true;
            }
            ("MainThreadBulkEdits", "$tryApplyWorkspaceEdit") => {
                let edit = workspace_edit(args.first().unwrap_or(&Value::Null));
                self.apply_workspace_edit(&edit, None);
                answer = Some(json!(true));
                changed = true;
            }
            ("MainThreadTextEditors", "$trySetSelections") => {
                if let Some(s) = args
                    .get(1)
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    && let Some(b) = self.buf_mut()
                {
                    let at = |l: &Value, c: &Value| {
                        let row = (l.as_u64().unwrap_or(1) as usize)
                            .saturating_sub(1)
                            .min(b.lines.len().saturating_sub(1));
                        let col = lsp::col_from16(
                            &b.lines[row].text,
                            (c.as_u64().unwrap_or(1) as usize).saturating_sub(1),
                        );
                        Pos::new(row, col)
                    };
                    b.anchor = at(&s["selectionStartLineNumber"], &s["selectionStartColumn"]);
                    b.cur = at(&s["positionLineNumber"], &s["positionColumn"]);
                    changed = true;
                }
            }
            ("MainThreadTextEditors", "$tryShowTextDocument") => {
                // Open it, tell the host about its editor, then answer with that editor.
                if let Some(p) = args.first().and_then(path_of) {
                    // A text document: KI's editor, not an extension's.
                    self.exthost.custom_seen.insert(p.clone());
                    self.open(p);
                    self.exthost_sync();
                    answer = self.exthost.editor.as_ref().map(|e| json!(e.0));
                }
                changed = true;
            }
            ("MainThreadOutputService", "$register") => {
                let id = format!("ki.output.{}", x.outputs.len() + 1);
                if let Some(p) = args.get(1).and_then(path_of) {
                    x.outputs.insert(id.clone(), p);
                }
                answer = Some(json!(id));
            }
            ("MainThreadOutputService", "$reveal") => {
                if let Some(p) = x.outputs.get(&s(0)).cloned() {
                    self.open(p.clone());
                    let text = std::fs::read_to_string(&p).unwrap_or_default().replace("\r\n", "\n");
                    if let Some(b) = self.buf_mut() {
                        if b.text_lf() != text {
                            b.set_text(&text);
                            b.mark_saved();
                        }
                        b.readonly = true;
                    }
                    changed = true;
                }
            }
            ("MainThreadDocuments", "$tryOpenDocument") => {
                // The file goes to the host without a tab, as VS Code opens it without an editor.
                let p = args.first().and_then(path_of);
                if let Some(p) = &p
                    && !self.exthost.docs.contains_key(p)
                    && let Ok(text) = std::fs::read_to_string(p)
                {
                    let text = text.replace("\r\n", "\n");
                    let model = model_data(
                        p,
                        &text.split('\n').map(String::from).collect::<Vec<_>>(),
                        1,
                        false,
                    );
                    self.exthost.docs.insert(
                        p.clone(),
                        DocState {
                            edits: 0,
                            lines: text.split('\n').count(),
                            last16: 0,
                            extra: true,
                        },
                    );
                    if let Some(h) = &mut self.exthost.host {
                        h.call(
                            "ExtHostDocumentsAndEditors",
                            "$acceptDocumentsAndEditorsDelta",
                            json!([{ "addedDocuments": [model] }]),
                        );
                    }
                }
                answer = args.first().cloned();
            }
            ("MainThreadDiagnostics", "$changeMany") => {
                let owner = s(0);
                let mut touched = vec![];
                for entry in args.get(1).and_then(Value::as_array).into_iter().flatten() {
                    let Some(p) = entry.get(0).and_then(path_of) else {
                        continue;
                    };
                    let list: Vec<lsp::Diag> = entry
                        .get(1)
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(marker)
                        .collect();
                    self.exthost
                        .diags
                        .entry(owner.clone())
                        .or_default()
                        .insert(p.clone(), list);
                    touched.push(p);
                }
                for p in touched {
                    self.ext_diags_to_intel(p);
                }
                changed = true;
            }
            ("MainThreadDiagnostics", "$clear") => {
                let files: Vec<PathBuf> = self
                    .exthost
                    .diags
                    .remove(&s(0))
                    .map(|m| m.into_keys().collect())
                    .unwrap_or_default();
                for p in files {
                    self.ext_diags_to_intel(p);
                }
                changed = true;
            }
            ("MainThreadLanguageFeatures", m)
                if matches!(
                    m,
                    "$registerCompletionsProvider"
                        | "$registerHoverProvider"
                        | "$registerCodeActionSupport"
                        | "$registerDocumentFormattingSupport"
                ) =>
            {
                let feature = match m {
                    "$registerCompletionsProvider" => Feature::Complete,
                    "$registerHoverProvider" => Feature::Hover,
                    "$registerCodeActionSupport" => Feature::Actions,
                    _ => Feature::Format,
                };
                let triggers = match feature {
                    Feature::Complete => args
                        .get(2)
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|t| t.as_str().map(String::from))
                        .collect(),
                    _ => vec![],
                };
                // A formatter also names its extension (an ExtensionIdentifier) and itself.
                let (ext, label) = match feature {
                    Feature::Format => {
                        let id = args.get(2).map(|v| v.as_str().or(v["value"].as_str()).unwrap_or("").to_string()).unwrap_or_default();
                        let label = args.get(3).and_then(Value::as_str).filter(|l| !l.is_empty()).map(String::from);
                        let label = label.or_else(|| x.exts.iter().find(|e| e.id().eq_ignore_ascii_case(&id)).and_then(|e| e.manifest["displayName"].as_str().map(String::from))).unwrap_or_else(|| id.clone());
                        (id, label)
                    }
                    _ => Default::default(),
                };
                x.providers.push(Provider {
                    handle: args.first().and_then(Value::as_u64).unwrap_or(0),
                    feature,
                    selector: args.get(1).cloned().unwrap_or(Value::Null),
                    triggers,
                    ext,
                    label,
                });
            }
            ("MainThreadLanguageFeatures", "$unregister") => {
                let h = args.first().and_then(Value::as_u64);
                x.providers.retain(|p| Some(p.handle) != h);
            }
            ("MainThreadConfiguration", "$updateConfigurationOption" | "$removeConfigurationOption") => {
                let key = s(1);
                let value = (method == "$updateConfigurationOption").then(|| args.get(2).cloned().unwrap_or(Value::Null));
                // 5, 6: the workspace or its folder (KI's project settings); else the user's.
                let res = match args.first().and_then(Value::as_u64) {
                    Some(5 | 6) => self.settings.set_project(&self.root.clone(), &key, value),
                    _ => {
                        self.settings.set_other(&key, value);
                        self.settings.save()
                    }
                };
                if let Err(e) = res {
                    self.status = Some(format!("Could not save {key}: {e}").into());
                }
                self.ext_settings_changed(vec![key]);
            }
            ("MainThreadTreeViews", "$registerTreeViewDataProvider") => {
                let id = s(0);
                if let Some(v) = x.views.iter_mut().find(|v| v.id == id) {
                    v.registered = true;
                }
                self.ext_tree_fetch(&id, vec![String::new()]);
                changed = true;
            }
            ("MainThreadTreeViews", "$refresh") => {
                let id = s(0);
                if let Some(v) = x.views.iter_mut().find(|v| v.id == id) {
                    v.items.clear();
                    v.asked.clear();
                    v.generation += 1;
                }
                self.ext_tree_fetch(&id, vec![String::new()]);
                changed = true;
            }
            ("MainThreadTreeViews", "$setMessage") => {
                let id = s(0);
                let m = match args.get(1) {
                    Some(Value::String(t)) => t.clone(),
                    Some(o) => o["value"].as_str().unwrap_or("").to_string(),
                    None => String::new(),
                };
                if let Some(v) = x.views.iter_mut().find(|v| v.id == id) {
                    v.message = (!m.is_empty()).then_some(m);
                }
                changed = true;
            }
            ("MainThreadTreeViews", "$setTitle") => {
                let id = s(0);
                if let Some(v) = x.views.iter_mut().find(|v| v.id == id)
                    && let Some(t) = args.get(1).and_then(Value::as_str)
                {
                    v.name = t.to_string();
                }
                changed = true;
            }
            ("MainThreadTreeViews", "$setBadge") => {
                let id = s(0);
                if let Some(v) = x.views.iter_mut().find(|v| v.id == id) {
                    v.badge = args.get(1).and_then(|b| b["value"].as_u64()).unwrap_or(0);
                }
                changed = true;
            }
            ("MainThreadTreeViews", "$disposeTree") => {
                let id = s(0);
                if let Some(v) = x.views.iter_mut().find(|v| v.id == id) {
                    v.registered = false;
                    v.items.clear();
                }
                changed = true;
            }
            ("MainThreadCommands", "$registerCommand") => {
                x.registered.insert(s(0));
            }
            ("MainThreadCommands", "$unregisterCommand") => {
                x.registered.remove(&s(0));
            }
            ("MainThreadCommands", "$executeCommand") if matches!(s(0).as_str(), "setContext" | "_setContext") => {
                let kv = args.get(1).and_then(Value::as_array);
                if let Some(k) = kv.and_then(|a| a.first()).and_then(Value::as_str) {
                    let v = kv.and_then(|a| a.get(1)).cloned().unwrap_or(Value::Null);
                    x.context.insert(k.to_string(), v);
                }
            }
            ("MainThreadStatusBar", "$disposeEntry") => {
                x.items.retain(|i| i.entry != s(0));
                changed = true;
            }
            ("MainThreadErrors", "$onUnexpectedError")
            | ("MainThreadConsole", "$logExtensionHostMessage") => {
                let line = format!("{service}.{method} {}\n", Value::Array(args.to_vec()));
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(settings::data_dir().join("exthost.log"))
                {
                    let _ = f.write_all(line.as_bytes());
                }
            }
            _ => {}
        }
        if let Some(h) = &mut self.exthost.host {
            h.reply(req, answer);
        }
        changed
    }

    /// Every extension's problems for `p`, into the Problems list (source 2).
    fn ext_diags_to_intel(&mut self, p: PathBuf) {
        let all: Vec<lsp::Diag> = self
            .exthost
            .diags
            .values()
            .filter_map(|m| m.get(&p))
            .flatten()
            .cloned()
            .collect();
        self.set_diags(p, 2, all);
    }

    /// Tells the host which files are open and what they hold, the active editor and its
    /// selection; starts extensions waiting for a language that just opened.
    pub(crate) fn exthost_sync(&mut self) {
        let open: Vec<(PathBuf, u64, Vec<String>, bool)> = self
            .tabs
            .iter()
            .filter_map(|t| match &t.doc {
                Doc::File { path, buf } => Some((path.clone(), buf.edits, Vec::new(), buf.dirty())),
                _ => None,
            })
            .collect();
        let active = self
            .active_tab()
            .and_then(|t| t.path().map(Path::to_path_buf));
        let sel = self
            .active_tab()
            .and_then(|t| t.buf())
            .map(|b| (b.anchor, b.cur));
        let x = &mut self.exthost;
        let Some(h) = &mut x.host else { return };
        let mut added = vec![];
        let mut calls = vec![];
        for (path, edits, _, dirty) in &open {
            let buf = self.tabs.iter().find_map(|t| match &t.doc {
                Doc::File { path: p, buf } if p == path => Some(buf),
                _ => None,
            });
            let Some(buf) = buf else { continue };
            let lines: Vec<String> = buf.lines.iter().map(|l| l.text.to_string()).collect();
            let last16 = lines.last().map_or(0, |l| lsp::col16(l, l.chars().count()));
            match x.docs.get(path) {
                None => {
                    added.push(model_data(path, &lines, edits + 1, *dirty));
                    let lang = servers::language_id(path);
                    if x.langs.insert(lang.clone()) {
                        calls.push((
                            "ExtHostExtensionService",
                            "$activateByEvent",
                            json!([format!("onLanguage:{lang}"), 0]),
                        ));
                    }
                }
                Some(st) if st.edits != *edits || st.extra => {
                    calls.push(("ExtHostDocuments", "$acceptModelChanged", json!([exthost::uri(path), {
                        "changes": [{ "range": { "startLineNumber": 1, "startColumn": 1, "endLineNumber": st.lines.max(1), "endColumn": st.last16 + 1 },
                                      "rangeOffset": 0, "rangeLength": 0, "text": lines.join("\n") }],
                        "eol": "\n", "versionId": edits + 1, "isUndoing": false, "isRedoing": false,
                    }, dirty])));
                }
                Some(_) => continue,
            }
            x.docs.insert(
                path.clone(),
                DocState {
                    edits: *edits,
                    lines: lines.len(),
                    last16,
                    extra: false,
                },
            );
        }
        let gone: Vec<PathBuf> = x
            .docs
            .iter()
            .filter(|(p, st)| !st.extra && !open.iter().any(|o| &o.0 == *p))
            .map(|(p, _)| p.clone())
            .collect();
        let mut delta = serde_json::Map::new();
        if !gone.is_empty() {
            for p in &gone {
                x.docs.remove(p);
            }
            delta.insert(
                "removedDocuments".into(),
                json!(gone.iter().map(|p| exthost::uri(p)).collect::<Vec<_>>()),
            );
        }
        if !added.is_empty() {
            delta.insert("addedDocuments".into(), json!(added));
        }
        // One editor: the active file's.
        if x.editor.as_ref().map(|e| &e.1) != active.as_ref() {
            if let Some((id, _)) = x.editor.take() {
                delta.insert("removedEditors".into(), json!([id]));
            }
            x.sel = None;
            if let (Some(p), Some((a, c))) = (&active, sel) {
                x.editors_made += 1;
                let id = format!("ki.editor.{}", x.editors_made);
                delta.insert("addedEditors".into(), json!([{
                    "id": id, "documentUri": exthost::uri(p),
                    "options": { "tabSize": 4, "indentSize": 4, "originalIndentSize": 4, "insertSpaces": true, "cursorStyle": 1, "lineNumbers": 1 },
                    "selections": [selection(&self.tabs, p, a, c)], "visibleRanges": [], "editorPosition": 1,
                }]));
                x.sel = Some((a, c));
                x.editor = Some((id.clone(), p.clone()));
                delta.insert("newActiveEditor".into(), json!(id));
            } else {
                delta.insert("newActiveEditor".into(), Value::Null);
            }
        }
        if !delta.is_empty() {
            h.call(
                "ExtHostDocumentsAndEditors",
                "$acceptDocumentsAndEditorsDelta",
                json!([delta]),
            );
        }
        for (service, method, args) in calls {
            h.call(service, method, args);
        }
        if let (Some((id, p)), Some((a, c))) = (&x.editor, sel)
            && x.sel != Some((a, c))
        {
            x.sel = Some((a, c));
            h.call("ExtHostEditors", "$acceptEditorPropertiesChanged", json!([id, {
                "options": null, "selections": { "selections": [selection(&self.tabs, p, a, c)], "source": "keyboard" }, "visibleRanges": null,
            }]));
        }
    }

    /// Closes an extension's message, answering with the button clicked (None: dismissed).
    pub(crate) fn ext_note_done(&mut self, i: usize, handle: Option<i64>) {
        if i >= self.exthost.notes.len() {
            return;
        }
        let n = self.exthost.notes.remove(i);
        if let Some(h) = &mut self.exthost.host {
            h.reply(n.req, handle.map(Value::from));
        }
    }

    /// What extensions add to `menu` ("editor/context", "view/title", a submenu of theirs…)
    /// that shows now, in the groups `groups` takes: by group, a line between groups,
    /// "navigation" first. `ctx`: `when` keys of the moment (`view`, `viewItem`).
    // ponytail: `enablement` is not read; a row shows when its `when` holds and always runs.
    pub(crate) fn ext_menu(&self, menu: &str, ctx: &[(&str, &str)], groups: &dyn Fn(&str) -> bool) -> Vec<MenuItem> {
        let key = |g: &str| {
            let (name, order) = g.split_once('@').unwrap_or((g, ""));
            (name != "navigation", name.to_string(), order.parse::<u32>().unwrap_or(0))
        };
        let x = &self.exthost;
        let mut rows: Vec<(usize, (bool, String, u32))> = (0..x.menu.len())
            .filter(|&i| x.menu[i].menu == menu)
            .map(|i| (i, key(&x.menu[i].group)))
            .filter(|(_, k)| groups(&k.1))
            .filter(|&(i, _)| {
                let m = &x.menu[i];
                m.when.as_deref().is_none_or(|w| self.when_holds_in(w, ctx))
                    && m.sub.as_deref().is_none_or(|s| !self.ext_menu(s, ctx, &|_| true).is_empty())
            })
            .collect();
        rows.sort_by(|a, b| a.1.cmp(&b.1));
        let mut out = vec![];
        for (n, (i, k)) in rows.iter().enumerate() {
            if n > 0 && rows[n - 1].1.1 != k.1 {
                out.push(MenuItem::Sep);
            }
            out.push(MenuItem::Ext(*i as u16));
        }
        out
    }

    /// A menu row's label and what shows on its right (the shortcut, or › for a submenu).
    pub(crate) fn ext_menu_row(&self, i: u16) -> (String, String) {
        let Some(m) = self.exthost.menu.get(i as usize) else {
            return (String::new(), String::new());
        };
        let right = match &m.cmd {
            Some(id) => self.exthost.keys.iter().rev().find(|k| &k.1 == id).map(|k| keymap::pretty(&k.0)),
            None => Some("›".into()),
        };
        (m.title.clone(), right.unwrap_or_default())
    }

    /// A menu row picked: runs its command, or opens its submenu where the menu was.
    pub(crate) fn ext_menu_pick(&mut self, i: u16, at: Point<Pixels>) {
        let Some(m) = self.exthost.menu.get(i as usize) else {
            return;
        };
        match (m.cmd.clone(), m.sub.clone()) {
            (Some(id), _) => self.ext_run(&id, self.exthost.menu_args.clone()),
            (_, Some(sub)) => {
                let ctx = self.exthost.menu_ctx.clone();
                let ctx: Vec<(&str, &str)> = ctx.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                self.ctx_menu = Some((self.ext_menu(&sub, &ctx, &|_| true), at));
            }
            _ => {}
        }
    }

    /// Sets what the next menu's extension rows run with (see `menu_ctx`).
    pub(crate) fn ext_menu_target(&mut self, ctx: &[(&str, &str)], args: Vec<Value>) {
        self.exthost.menu_ctx = ctx.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        self.exthost.menu_args = args;
    }

    /// A menu's rows as buttons (a view's title bar, a tree item's inline actions): each its
    /// icon, or its title if it has none.
    fn ext_menu_buttons(&self, menu: &str, ctx: &[(&str, &str)], groups: &dyn Fn(&str) -> bool, args: Vec<Value>, key: String, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let owned: Vec<(String, String)> = ctx.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        self.ext_menu(menu, ctx, groups)
            .into_iter()
            .filter_map(|m| match m {
                MenuItem::Ext(i) => Some(i),
                _ => None,
            })
            .map(|i| {
                let e = &self.exthost.menu[i as usize];
                let (args, owned) = (args.clone(), owned.clone());
                div()
                    .id(ElementId::NamedInteger(format!("{key}-{i}").into(), i as u64))
                    .h(u(20.))
                    .min_w(u(20.))
                    .px(u(3.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(u(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                    .text_size(u(TINY_SIZE))
                    .text_color(rgba(TEXT_2))
                    .tooltip(super::tip(e.title.clone(), None))
                    .map(|d| match &e.icon {
                        Some(ic) => d.child(svg().path(icon_path(Some(ic))).size(u(14.)).flex_none().text_color(rgba(TEXT_2))),
                        None => d.child(e.title.clone()),
                    })
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        let ctx: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                        this.ext_menu_target(&ctx, args.clone());
                        this.ext_menu_pick(i, ev.position());
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect()
    }

    /// The picker's prompt: an extension's own for its quick pick or input box.
    pub(crate) fn pick_title(&self, what: remote::Pick) -> String {
        match (&self.exthost.asking, what) {
            (Some(a), remote::Pick::ExtPick | remote::Pick::ExtInput) => a.title.clone(),
            (_, remote::Pick::SshPassword) => match &self.ssh_ask {
                Some((h, _)) => format!("Password for {}", h.replace('!', ":")),
                None => what.title().to_string(),
            },
            _ => what.title().to_string(),
        }
    }

    /// Opens (or, for the same session, refreshes) the picker for what an extension asks.
    fn ext_ask_show(&mut self, mut a: Asking, items: &Value, value: Option<String>) {
        let list = quick_items(items);
        if !list.is_empty() || !items.is_null() {
            a.items = list.iter().map(|i| (i.0, i.1.clone())).collect();
            a.picked = list.iter().filter(|i| i.3).map(|i| i.0).collect();
        }
        let what = if a.input { remote::Pick::ExtInput } else { remote::Pick::ExtPick };
        let same = a.session.is_some() && self.exthost.asking.as_ref().is_some_and(|x| x.session == a.session);
        if same && let Some(old) = &self.exthost.asking {
            if items.is_null() {
                a.items = old.items.clone();
            }
            a.picked.extend(old.picked.iter().copied());
            a.value = old.value.clone();
        }
        if let Some(v) = &value {
            a.value = v.clone();
        }
        let rows: Vec<(String, String)> = list.into_iter().map(|i| (i.1, i.2)).collect();
        match &mut self.popover {
            Popover::Pick { what: w, items: r, query, .. } if same && *w == what => {
                if !items.is_null() {
                    *r = rows;
                }
                if let Some(v) = value {
                    *query = v;
                }
            }
            _ => self.popover = Popover::Pick { what, query: value.unwrap_or_default(), sel: 0, items: rows },
        }
        self.exthost.asking = Some(a);
    }

    /// For a pick-many list: ticks or unticks the row `label`. False for other pickers.
    pub(crate) fn ext_pick_toggle(&mut self, label: &str) -> bool {
        let Some(a) = &mut self.exthost.asking else {
            return false;
        };
        if !a.many || a.input {
            return false;
        }
        if let Some(h) = a.items.iter().find(|i| i.1 == label).map(|i| i.0)
            && !a.picked.remove(&h)
        {
            a.picked.insert(h);
        }
        true
    }

    /// Whether row `label` is ticked, for a pick-many list (None for other pickers).
    pub(crate) fn ext_pick_ticked(&self, label: &str) -> Option<bool> {
        let a = self.exthost.asking.as_ref().filter(|a| a.many && !a.input)?;
        Some(a.items.iter().any(|i| i.1 == label && a.picked.contains(&i.0)))
    }

    /// Whether the open input box is for a password (its text shows as dots).
    pub(crate) fn ext_pick_secret(&self) -> bool {
        self.exthost.asking.as_ref().is_some_and(|a| a.input && a.password)
    }

    /// Answers the open quick pick or input box: the picked row (with a pick-many list, the
    /// ticked rows, or this one if none is) or typed text; None when it closed unanswered.
    pub(crate) fn ext_pick_done(&mut self, choice: Option<String>) {
        let Some(a) = self.exthost.asking.take() else {
            return;
        };
        let handles = |c: &str| -> Vec<u64> {
            if a.many && !a.picked.is_empty() {
                let mut v: Vec<u64> = a.picked.iter().copied().collect();
                v.sort();
                v
            } else {
                a.items.iter().find(|i| i.1 == c).map(|i| i.0).into_iter().collect()
            }
        };
        let Some(h) = &mut self.exthost.host else {
            return;
        };
        if let Some(id) = a.session {
            match choice {
                Some(c) => {
                    if a.input {
                        h.call("ExtHostQuickOpen", "$onDidChangeValue", json!([id, c]));
                    } else {
                        h.call("ExtHostQuickOpen", "$onDidChangeSelection", json!([id, handles(&c)]));
                    }
                    h.call("ExtHostQuickOpen", "$onDidAccept", json!([id]));
                }
                None => {
                    if let Some(st) = self.exthost.quick.get_mut(&id) {
                        st["visible"] = json!(false);
                    }
                    h.call("ExtHostQuickOpen", "$onDidHide", json!([id]));
                }
            }
            return;
        }
        let answer = match choice {
            Some(c) if a.input => json!(c),
            Some(c) => {
                let hs = handles(&c);
                match (a.many, hs.first()) {
                    (true, _) => json!(hs),
                    (false, Some(h)) => json!(h),
                    (false, None) => Value::Null,
                }
            }
            None => Value::Null,
        };
        if let Some(req) = a.req {
            h.reply(req, Some(answer));
        }
    }

    /// Runs an extension command picked in the palette or the status bar.
    pub(crate) fn ext_command(&mut self, id: &str) {
        self.ext_run(id, vec![]);
    }

    /// Extension messages, newest at the bottom, above the status bar.
    pub(crate) fn ext_note_cards(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.exthost
            .notes
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let mut row = div().flex().justify_end().items_center().gap(u(4.));
                for (k, (title, handle)) in n.buttons.iter().enumerate() {
                    let handle = *handle;
                    row = row.child(
                        pill_button(
                            ElementId::NamedInteger(format!("ext-note-{i}").into(), k as u64),
                            title.clone(),
                            k == 0,
                        )
                        .h(u(28.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.ext_note_done(i, Some(handle));
                            cx.notify();
                        })),
                    );
                }
                Self::popover_card()
                    .relative()
                    .p(u(14.))
                    .flex()
                    .flex_col()
                    .gap(u(10.))
                    .text_size(u(SMALL_SIZE))
                    .child(
                        div()
                            .flex()
                            .gap(u(10.))
                            .child(div().pt(u(1.)).child(icon_sized(
                                "info",
                                if n.error { DIAG_ERROR } else { FOCUS },
                                16.,
                            )))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(u(4.))
                                    .child(div().text_color(rgba(TEXT)).child(n.text.clone()))
                                    .child(
                                        div()
                                            .text_size(u(TINY_SIZE))
                                            .text_color(rgba(TEXT_3))
                                            .child(format!("Source: {}", n.from)),
                                    ),
                            )
                            .child(
                                icon_button(
                                    ElementId::NamedInteger("ext-note-x".into(), i as u64),
                                    "x",
                                )
                                .size(u(22.))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.ext_note_done(i, None);
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .when(!n.buttons.is_empty(), |d| d.child(row))
                    .into_any_element()
            })
            .collect()
    }

    /// An extension's status bar item: its codicons and text; a click runs its command.
    pub(crate) fn ext_status_item(
        &self,
        i: usize,
        it: &StatusItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut d = div()
            .id(ElementId::NamedInteger("ext-status".into(), i as u64))
            .flex()
            .flex_none()
            .items_center()
            .gap(u(4.))
            .px(u(4.))
            .rounded(u(R_ROW));
        for (icon_name, text) in exthost::icon_text(&it.text) {
            d = match icon_name.as_deref().map(exthost::codicon) {
                Some(Some(_)) => d.child(
                    svg()
                        .path(format!("codicon/{}.svg", icon_name.unwrap_or_default()))
                        .size(u(14.))
                        .flex_none()
                        .text_color(rgba(TEXT_3)),
                ),
                Some(None) => d,
                None => d.child(text),
            };
        }
        if !it.tooltip.is_empty() {
            let tip = it.tooltip.clone();
            d = d.tooltip(super::tip(tip, None));
        }
        if let Some(c) = it.command.clone() {
            d = d
                .cursor_pointer()
                .hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.ext_command(&c);
                    cx.notify();
                }));
        }
        d.into_any_element()
    }
}

/// A file as the host takes it.
impl Ki {
    /// The handles of extension providers of `f` for `path`.
    fn ext_providers(&self, f: Feature, path: &Path) -> Vec<u64> {
        if self.exthost.host.is_none() {
            return vec![];
        }
        let lang = servers::language_id(path);
        self.exthost
            .providers
            .iter()
            .filter(|p| p.feature == f && selects(&p.selector, &lang))
            .map(|p| p.handle)
            .collect()
    }

    /// Whether an extension gives `f` for the active file.
    pub(crate) fn ext_serves(&self, f: Feature) -> bool {
        self.active_tab()
            .and_then(Tab::path)
            .is_some_and(|p| !self.ext_providers(f, p).is_empty())
    }

    /// An extension's shortcut for this press (or chord so far): Some(true) ran it,
    /// Some(false) the press starts one of theirs; None: not theirs.
    pub(crate) fn ext_key(&mut self, seq: &str) -> Option<bool> {
        let x = &self.exthost;
        x.host.as_ref()?;
        let usable = |cmd: &str| {
            x.registered.contains(cmd)
                || x.exts.iter().any(|e| {
                    e.manifest
                        .pointer("/contributes/commands")
                        .and_then(Value::as_array)
                        .is_some_and(|c| c.iter().any(|c| c["command"] == cmd))
                })
        };
        let hit = x
            .keys
            .iter()
            .rev() // the last one declared wins, as in VS Code
            .find(|(k, cmd, when)| k == seq && usable(cmd) && when.as_deref().is_none_or(|w| self.when_holds(w)))
            .map(|k| k.1.clone());
        if let Some(cmd) = hit {
            self.ext_command(&cmd);
            return Some(true);
        }
        let prefix = format!("{seq} ");
        x.keys.iter().any(|k| k.0.starts_with(&prefix)).then_some(false)
    }

    /// A `when` clause (VS Code's context expression) against KI's state: `a && !b || c`,
    /// `key == value`, `key != value`; keys KI does not know are false.
    // ponytail: no parentheses, `=~`, `in` or `>`; such clauses come out false, so the
    // shortcut stays off rather than taking a key it shouldn't.
    fn when_holds(&self, when: &str) -> bool {
        self.when_holds_in(when, &[])
    }

    /// `when_holds` with keys of the moment on top (a menu's `view`, `viewItem`).
    fn when_holds_in(&self, when: &str, ctx: &[(&str, &str)]) -> bool {
        let val = |k: &str| ctx.iter().find(|c| c.0 == k).map_or_else(|| self.when_value(k), |c| json!(c.1));
        when.split("||").any(|any| {
            any.split("&&").all(|t| {
                let t = t.trim();
                if t.contains('(') || t.contains("=~") || t.contains(" in ") || t.contains('>') || t.contains('<') {
                    return false;
                }
                let truthy = |v: &Value| !matches!(v, Value::Null | Value::Bool(false)) && v != "" && v != 0;
                let text = |v: &Value| match v {
                    Value::String(s) => s.clone(),
                    v => v.to_string(),
                };
                if let Some((k, v)) = t.split_once("!=") {
                    return text(&val(k.trim())) != v.trim().trim_matches('\'');
                }
                if let Some((k, v)) = t.split_once("==") {
                    return text(&val(k.trim())) == v.trim().trim_matches('\'');
                }
                match t.strip_prefix('!') {
                    Some(k) => !truthy(&val(k.trim())),
                    None => truthy(&val(t)),
                }
            })
        })
    }

    /// One context key's value.
    fn when_value(&self, key: &str) -> Value {
        let path = self.active_tab().and_then(Tab::path);
        let editor = self.popover == Popover::None && self.field.is_none() && !self.tree_focus && path.is_some();
        match key {
            "true" => json!(true),
            "false" => json!(false),
            "isWindows" => json!(cfg!(windows)),
            "isLinux" => json!(cfg!(target_os = "linux")),
            "isMac" => json!(cfg!(target_os = "macos")),
            "editorTextFocus" | "editorFocus" | "textInputFocus" | "editorIsOpen" => json!(editor),
            "editorReadonly" => json!(false),
            "editorHasSelection" => json!(self.active_tab().and_then(Tab::buf).is_some_and(|b| b.cur != b.anchor)),
            "editorLangId" | "resourceLangId" => json!(path.map(servers::language_id)),
            "resourceExtname" => json!(path.and_then(|p| p.extension()).map(|e| format!(".{}", e.to_string_lossy()))),
            "resourceFilename" => json!(path.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string())),
            "resourceScheme" => json!(path.map(|_| "file")),
            k if k.starts_with("config.") => {
                let key = &k["config.".len()..];
                let (user, project) = self.settings.others();
                let setting = |key: &str| {
                    project
                        .get(key)
                        .or(user.get(key))
                        .cloned()
                        .or_else(|| exthost::declared(&self.exthost.exts).into_iter().find(|d| d.0 == key).map(|d| d.1))
                };
                // "a.b.c" may be setting "a.b"'s field "c".
                let mut cut = key.len();
                loop {
                    if let Some(v) = setting(&key[..cut]) {
                        let rest = key[cut..].replace('.', "/");
                        break v.pointer(&rest).cloned().unwrap_or(Value::Null);
                    }
                    match key[..cut].rfind('.') {
                        Some(i) => cut = i,
                        None => break Value::Null,
                    }
                }
            }
            k => self.exthost.context.get(k).cloned().unwrap_or(Value::Null),
        }
    }

    /// Tells the host the extensions' settings changed (`keys`; empty: all of them).
    pub(crate) fn ext_settings_changed(&mut self, mut keys: Vec<String>) {
        let x = &mut self.exthost;
        let Some(h) = &mut x.host else { return };
        if keys.is_empty() {
            keys = exthost::declared(&x.exts).into_iter().map(|d| d.0).collect();
        }
        let (user, project) = self.settings.others();
        let config = exthost::configuration(&x.exts, user, project);
        h.call(
            "ExtHostConfiguration",
            "$acceptConfigurationChanged",
            json!([config, { "keys": keys, "overrides": [] }]),
        );
    }

    /// Runs a command an extension gave (a tree item's, a quick fix's) with its arguments:
    /// the window's own ones here, the rest in the host.
    pub(crate) fn ext_run(&mut self, id: &str, args: Vec<Value>) {
        if self.window_command(id, &args) {
            return;
        }
        self.exthost_sync();
        match &mut self.exthost.host {
            Some(h) => h.run_command(id, args),
            None => self.status = Some("Extensions are still starting".into()),
        }
    }

    /// The VS Code window's commands KI carries out itself; false for any other.
    // ponytail: only opening files so far; add others as extensions are found using them.
    fn window_command(&mut self, id: &str, args: &[Value]) -> bool {
        match id {
            // (uri, [column, { selection }] or { selection }, label)
            "_workbench.open" | "vscode.open" => {
                let Some(p) = args.first().and_then(path_of) else {
                    return false;
                };
                let opts = args.get(1).map(|o| match o {
                    Value::Array(a) => a.get(1).cloned().unwrap_or(Value::Null),
                    o => o.clone(),
                });
                let sel = opts.as_ref().map(|o| &o["selection"]).filter(|s| !s.is_null()).cloned();
                match sel {
                    Some(s) => {
                        let n = |k: &str| s[k].as_u64().unwrap_or(1).saturating_sub(1) as usize;
                        self.goto16(p, n("startLineNumber"), n("startColumn"));
                    }
                    None => self.open(p),
                }
                true
            }
            "revealInExplorer" | "revealFileInOS" if args.first().and_then(path_of).is_some() => {
                let p = args.first().and_then(path_of).unwrap();
                if id == "revealFileInOS" {
                    let dir = if p.is_dir() { p } else { p.parent().map_or(p.clone(), Path::to_path_buf) };
                    spawn_free(Command::new(file_manager()).arg(dir));
                } else {
                    self.open(p);
                    self.queued_cmds.push(Cmd::ShowFiles);
                }
                true
            }
            _ => match vscode_cmd(id) {
                Some(c) => {
                    self.queued_cmds.push(c);
                    true
                }
                None => false,
            },
        }
    }

    /// Opens an extension's sidebar panel (by its container id) and asks for its trees.
    pub(crate) fn show_ext_container(&mut self, id: &str) {
        match self.exthost.containers.iter().position(|c| c.id == id) {
            Some(i) => {
                self.show_panel(Panel::Ext(i as u16));
                self.ext_views_load(i);
            }
            None => self.status = Some("That extension is not running".into()),
        }
    }

    /// The views of container `i` that show now (their `when` holds).
    fn ext_views_of(&self, i: usize) -> Vec<usize> {
        let Some(c) = self.exthost.containers.get(i) else {
            return vec![];
        };
        (0..self.exthost.views.len())
            .filter(|&j| {
                let v = &self.exthost.views[j];
                v.container == c.id && v.when.as_deref().is_none_or(|w| self.when_holds(w))
            })
            .collect()
    }

    /// Starts the extensions behind container `i`'s views, or asks for their top items.
    fn ext_views_load(&mut self, i: usize) {
        for j in self.ext_views_of(i) {
            let v = &mut self.exthost.views[j];
            let id = v.id.clone();
            if v.registered && !v.web {
                if !v.items.contains_key("") {
                    self.ext_tree_fetch(&id, vec![String::new()]);
                }
            } else if !std::mem::replace(&mut v.started, true)
                && let Some(h) = &mut self.exthost.host
            {
                h.call("ExtHostExtensionService", "$activateByEvent", json!([format!("onView:{id}"), 0]));
            }
        }
    }

    /// Asks view `id` for the children of `handles` ("" for its top), unless asked already.
    fn ext_tree_fetch(&mut self, id: &str, handles: Vec<String>) {
        let x = &mut self.exthost;
        let Some(v) = x.views.iter_mut().find(|v| v.id == id && v.registered) else {
            return;
        };
        let handles: Vec<String> = handles.into_iter().filter(|h| v.asked.insert(h.clone())).collect();
        let Some(h) = &mut x.host else { return };
        if handles.is_empty() {
            return;
        }
        let req = h.call("ExtHostTreeViews", "$getChildren", json!([id, handles]));
        let generation = v.generation;
        x.pending.insert(req, Pending::Tree(id.to_string(), handles, generation));
    }

    /// A click on a tree item: it opens or closes, and runs its command.
    fn ext_tree_click(&mut self, view: &str, item: &Value) {
        let handle = item["handle"].as_str().unwrap_or("").to_string();
        if item["collapsibleState"].as_u64().unwrap_or(0) > 0
            && let Some(v) = self.exthost.views.iter_mut().find(|v| v.id == view)
        {
            let open = !v.open.remove(&handle);
            if open {
                v.open.insert(handle.clone());
            }
            let load = open && !v.items.contains_key(&handle);
            if let Some(h) = &mut self.exthost.host {
                h.call("ExtHostTreeViews", "$setExpanded", json!([view, handle, open]));
            }
            if load {
                self.ext_tree_fetch(view, vec![handle.clone()]);
            }
        }
        if let Some(id) = item["command"]["id"].as_str() {
            let args = item["command"]["arguments"].as_array().cloned().unwrap_or_default();
            self.ext_run(id, args);
        }
    }

    /// The dock picture of an extension's panel.
    pub(crate) fn ext_container_icon(&self, id: &str, color: u32, size: f32) -> AnyElement {
        let icon = self.exthost.containers.iter().find(|c| c.id == id).and_then(|c| c.icon.clone());
        svg().path(icon_path(icon.as_deref())).size(u(size)).flex_none().text_color(rgba(color)).into_any_element()
    }

    /// The dock entries the running extensions offer ("ext|id|title").
    pub(crate) fn ext_dock_keys(&self) -> Vec<String> {
        // Panels whose views are all off (their `when`) are not offered.
        (0..self.exthost.containers.len())
            .filter(|&i| !self.ext_views_of(i).is_empty())
            .map(|i| format!("ext|{}|{}", self.exthost.containers[i].id, self.exthost.containers[i].title))
            .collect()
    }

    /// Container `i`'s panel: each view a section of its tree.
    pub(crate) fn ext_panel(&self, d: Div, i: usize, cx: &mut Context<Self>) -> Div {
        let Some(c) = self.exthost.containers.get(i) else {
            return d.child(note("blocks", "Not running", "The extension behind this panel is not running."));
        };
        let mut body = vec![];
        let mut n = 0u64;
        for j in self.ext_views_of(i) {
            let v = &self.exthost.views[j];
            let (id, folded) = (v.id.clone(), v.folded);
            let ctx = [("view", v.id.as_str())];
            let buttons = if folded {
                vec![]
            } else {
                self.ext_menu_buttons("view/title", &ctx, &|g| g == "navigation", vec![], format!("ext-vt-{j}"), cx)
            };
            let more = !folded && !self.ext_menu("view/title", &ctx, &|g| g != "navigation").is_empty();
            let more_id = id.clone();
            body.push(
                div()
                    .id(ElementId::NamedInteger("ext-view".into(), j as u64))
                    .h(u(ROW_H))
                    .px(u(6.))
                    .flex()
                    .items_center()
                    .gap(u(4.))
                    .rounded(u(R_ROW))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                    .child(codicon_svg(if folded { "chevron-right" } else { "chevron-down" }, TEXT_3))
                    .child(clip(v.name.to_uppercase()).flex_1().text_size(u(TINY_SIZE)).font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_2)))
                    .children(buttons)
                    .when(more, |d| {
                        d.child(
                            div()
                                .id(ElementId::NamedInteger("ext-vt-more".into(), j as u64))
                                .size(u(20.))
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .rounded(u(4.))
                                .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                                .child(codicon_svg("ellipsis", TEXT_2))
                                .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    let ctx = [("view", more_id.as_str())];
                                    this.ext_menu_target(&ctx, vec![]);
                                    this.ctx_menu = Some((this.ext_menu("view/title", &ctx, &|g| g != "navigation"), ev.position()));
                                    cx.notify();
                                })),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(v) = this.exthost.views.iter_mut().find(|v| v.id == id) {
                            v.folded = !v.folded;
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if folded {
                continue;
            }
            if let Some(m) = &v.message {
                body.push(div().px(u(10.)).py(u(4.)).text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_3)).whitespace_normal().child(m.clone()).into_any_element());
            }
            if v.web {
                let page = self.exthost.webs.values().find(|w| w.view.as_deref() == Some(v.id.as_str())).and_then(|w| w.page.clone());
                body.push(
                    div()
                        .flex_1()
                        .min_h(u(240.))
                        .relative()
                        .when(page.is_none(), |d| d.child(div().px(u(10.)).py(u(4.)).text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_3)).child("Loading…")))
                        .child(web_canvas(page, 0.))
                        .into_any_element(),
                );
                continue;
            }
            if !v.items.contains_key("") {
                body.push(div().px(u(10.)).py(u(4.)).text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_3)).child("Loading…").into_any_element());
                continue;
            }
            // Depth-first, open items' children under them.
            let mut stack: Vec<(usize, &Value)> = v.items[""].iter().rev().map(|it| (0, it)).collect();
            while let Some((depth, it)) = stack.pop() {
                let h = it["handle"].as_str().unwrap_or("");
                let kids = it["collapsibleState"].as_u64().unwrap_or(0) > 0;
                let open = kids && v.open.contains(h);
                if open && let Some(ch) = v.items.get(h) {
                    stack.extend(ch.iter().rev().map(|c| (depth + 1, c)));
                }
                let label = it["label"]["label"]
                    .as_str()
                    .or(it["label"].as_str())
                    .map(String::from)
                    .or_else(|| it["resourceUri"]["path"].as_str().and_then(|p| p.rsplit('/').next()).map(String::from))
                    .unwrap_or_default();
                let desc = it["description"].as_str().unwrap_or("").to_string();
                let tooltip = match &it["tooltip"] {
                    Value::String(t) => t.clone(),
                    o => o["value"].as_str().unwrap_or("").to_string(),
                };
                let (view, item) = (v.id.clone(), it.clone());
                let value = it["contextValue"].as_str().unwrap_or("").to_string();
                let arg = json!({ "$treeViewId": v.id, "$treeItemHandle": h });
                let ctx = [("view", v.id.as_str()), ("viewItem", value.as_str())];
                n += 1;
                let inline = self.ext_menu_buttons("view/item/context", &ctx, &|g| g == "inline", vec![arg.clone()], format!("ext-ii-{j}-{n}"), cx);
                let menu_for = (v.id.clone(), value.clone());
                body.push(
                    div()
                        .id(ElementId::NamedInteger("ext-item".into(), (j as u64) << 32 | n))
                        .h(u(ROW_H))
                        .pl(u(6. + 14. * depth as f32))
                        .pr(u(10.))
                        .flex()
                        .items_center()
                        .gap(u(6.))
                        .rounded(u(R_ROW))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                        .child(div().w(u(14.)).flex_none().when(kids, |d| d.child(codicon_svg(if open { "chevron-down" } else { "chevron-right" }, TEXT_3))))
                        .when_some(it["themeIcon"]["id"].as_str(), |d, i| d.child(codicon_svg(i, TEXT_2)))
                        .child(clip(label).flex_shrink_0().max_w(u(220.)))
                        .when(!desc.is_empty(), |d| d.child(clip(desc).text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3))))
                        .child(div().flex_1())
                        .children(inline)
                        .when(!tooltip.is_empty(), |d| d.tooltip(super::tip(tooltip, None)))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                let ctx = [("view", menu_for.0.as_str()), ("viewItem", menu_for.1.as_str())];
                                let items = this.ext_menu("view/item/context", &ctx, &|g| g != "inline");
                                if !items.is_empty() {
                                    this.ext_menu_target(&ctx, vec![arg.clone()]);
                                    this.ctx_menu = Some((items, ev.position));
                                }
                                cx.notify();
                            }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.ext_tree_click(&view, &item);
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
        }
        if body.is_empty() {
            body.push(note("blocks", "Nothing to show", "This extension's views are hidden right now.").into_any_element());
        }
        d.child(section_head(c.title.clone()))
            .child(div().id("ext-panel").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().gap(u(1.)).children(body))
    }

    /// What extensions ask of their webviews: panels (`MainThreadWebviewPanels`), sidebar
    /// views (`MainThreadWebviewViews`) and both (`MainThreadWebviews`: HTML, options, messages).
    // ponytail: no panel icons, view badges or descriptions; a panel's `viewColumn` is ignored
    // (it opens as a tab in the focused pane); state is kept only while KI runs.
    fn ext_webview_call(&mut self, req: u32, service: &str, method: &str, args: &[Value]) -> bool {
        let s = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or("").to_string();
        let tab = |this: &Self, h: &str| this.tabs.iter().position(|t| this.tab_web(t) == Some(h));
        let mut answer = None;
        match (service, method) {
            ("MainThreadCustomEditors", "$registerTextEditorProvider" | "$registerCustomEditorProvider") => {
                let text = method == "$registerTextEditorProvider";
                let a = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
                self.exthost.custom_providers.insert(s(1), (text, a(0), a(2)));
            }
            ("MainThreadCustomEditors", "$unregisterEditorProvider") => {
                self.exthost.custom_providers.remove(&s(0));
            }
            ("MainThreadCustomEditors", "$onDidEdit" | "$onContentChange") => {
                if let Some(c) = args.first().and_then(path_of).and_then(|p| self.exthost.custom.get_mut(&p)) {
                    match args.get(2).and_then(Value::as_u64).filter(|_| method == "$onDidEdit") {
                        Some(id) => {
                            c.edits.truncate(c.at);
                            c.edits.push(id);
                            c.at += 1;
                            if c.saved_at >= c.at {
                                c.saved_at = usize::MAX; // the saved point was undone and is gone
                            }
                        }
                        None => c.saved_at = usize::MAX,
                    }
                }
            }
            ("MainThreadWebviewPanels", "$createWebviewPanel") => {
                let (handle, o) = (s(1), args.get(3).cloned().unwrap_or(Value::Null));
                self.ext_web_new(&handle, args.first().unwrap_or(&Value::Null), &o["webviewOptions"], None);
                if let Some(w) = self.exthost.webs.get_mut(&handle) {
                    w.view_type = s(2);
                    w.panel_opts = o["panelOptions"].clone();
                }
                let title = o["title"].as_str().unwrap_or("Extension").to_string();
                let show = args.get(4).cloned().unwrap_or(Value::Null);
                self.ext_panel_tab(&handle, title, show["viewColumn"].as_i64().unwrap_or(-1), show["preserveFocus"] == true);
            }
            ("MainThreadWebviewPanels", "$registerSerializer") => {
                // Panels of this type from last time come back.
                let vt = s(0);
                let all = self.exthost.restore["panels"].as_array().cloned().unwrap_or_default();
                let (mine, rest): (Vec<Value>, Vec<Value>) = all.into_iter().partition(|p| p["viewType"] == vt.as_str());
                self.exthost.restore["panels"] = json!(rest);
                for p in mine {
                    self.exthost.web_next += 1;
                    let handle = format!("kiwv-panel-{}", self.exthost.web_next);
                    self.ext_web_new(&handle, &Value::Null, &p["webviewOptions"], None);
                    if let Some(w) = self.exthost.webs.get_mut(&handle) {
                        w.view_type = vt.clone();
                        w.state = p["state"].clone();
                        w.panel_opts = p["panelOptions"].clone();
                        if let Ok(mut st) = w.web.state.lock() {
                            *st = p["state"].to_string();
                        }
                    }
                    let title = p["title"].as_str().unwrap_or("Extension").to_string();
                    self.ext_panel_tab(&handle, title.clone(), -1, true);
                    let state = json!({
                        "title": title,
                        "state": p["state"],
                        "panelOptions": p["panelOptions"],
                        "webviewOptions": p["webviewOptions"],
                        "active": false,
                    });
                    if let Some(h) = &mut self.exthost.host {
                        h.call("ExtHostWebviewPanels", "$deserializeWebviewPanel", json!([handle, vt, state, 0]));
                    }
                }
            }
            ("MainThreadWebviewPanels", "$setIconPath") => {
                let icon = args.get(1).and_then(|i| path_of(&i["dark"]).or_else(|| path_of(&i["light"])));
                if let Some(w) = self.exthost.webs.get_mut(&s(0)) {
                    w.icon = icon;
                }
            }
            ("MainThreadWebviewViews", "$setWebviewViewBadge") => {
                if let Some(w) = self.exthost.webs.get_mut(&s(0)) {
                    w.badge = args.get(1).and_then(|b| b["value"].as_u64()).unwrap_or(0);
                }
            }
            ("MainThreadWebviewPanels", "$setTitle") => {
                // A file in an extension's editor keeps its name.
                if let Some(i) = tab(self, &s(0))
                    && matches!(self.tabs[i].doc, Doc::Web { .. })
                {
                    self.tabs[i].title = s(1).into();
                }
            }
            ("MainThreadWebviewPanels", "$reveal") => {
                if let Some(i) = tab(self, &s(0)) {
                    self.show_tab(i);
                }
            }
            ("MainThreadWebviewPanels", "$disposeWebviewPanel") => {
                self.exthost.webs.remove(&s(0));
                if let Some(i) = tab(self, &s(0)) {
                    self.close(i);
                }
            }
            ("MainThreadWebviews", "$setHtml") => {
                if let Some(w) = self.exthost.webs.get(&s(0)) {
                    if let Ok(mut h) = w.web.html.lock() {
                        *h = web::ext_links(&s(1));
                    }
                    if let Some(p) = &w.page {
                        p.reload();
                    }
                }
            }
            ("MainThreadWebviews", "$setOptions") => {
                if let Some(w) = self.exthost.webs.get_mut(&s(0)) {
                    let o = args.get(1).cloned().unwrap_or(Value::Null);
                    if let (Some(roots), Ok(mut r)) = (o["localResourceRoots"].as_array(), w.web.roots.lock()) {
                        *r = roots.iter().filter_map(path_of).collect();
                    }
                    w.opts = o;
                }
            }
            ("MainThreadWebviews", "$postMessage") => {
                let sent = match self.exthost.webs.get_mut(&s(0)) {
                    Some(w) => {
                        w.queue.push(web::ext_links(&s(1)));
                        true
                    }
                    None => false,
                };
                answer = Some(json!(sent));
            }
            ("MainThreadWebviewViews", "$registerWebviewViewProvider") => {
                self.exthost.web_providers.insert(s(1), args.first().cloned().unwrap_or(Value::Null));
            }
            ("MainThreadWebviewViews", "$unregisterWebviewViewProvider") => {
                let id = s(0);
                self.exthost.web_providers.remove(&id);
                self.exthost.webs.retain(|_, w| w.view.as_deref() != Some(id.as_str()));
            }
            ("MainThreadWebviewViews", "$setWebviewViewTitle") => {
                let view = self.exthost.webs.get(&s(0)).and_then(|w| w.view.clone());
                if let (Some(view), Some(t)) = (view, args.get(1).and_then(Value::as_str))
                    && let Some(v) = self.exthost.views.iter_mut().find(|v| v.id == view)
                {
                    v.name = t.to_string();
                }
            }
            _ => {}
        }
        if let Some(h) = &mut self.exthost.host {
            h.reply(req, answer);
        }
        true
    }

    /// Keeps a new webview: the folders its page may read (`localResourceRoots`, else the
    /// extension's own and the project's) and the look of where it shows.
    fn ext_web_new(&mut self, handle: &str, ext: &Value, opts: &Value, view: Option<String>) {
        let roots: Vec<PathBuf> = match opts["localResourceRoots"].as_array() {
            Some(a) => a.iter().filter_map(path_of).collect(),
            None => path_of(&ext["location"]).into_iter().chain([self.root.clone()]).collect(),
        };
        let web = Arc::new(web::ExtWeb::default());
        if let Ok(mut r) = web.roots.lock() {
            *r = roots;
        }
        if let Ok(mut l) = web.look.lock() {
            *l = ext_look(view.is_some());
        }
        self.exthost.webs.insert(
            handle.to_string(),
            WebRec {
                web,
                page: None,
                making: false,
                view,
                queue: vec![],
                visible: true,
                view_type: String::new(),
                state: Value::Null,
                opts: opts.clone(),
                panel_opts: Value::Null,
                icon: None,
                badge: 0,
            },
        );
    }

    /// Opens panel `handle`'s tab: in the focused pane, or beside it for `column` -2
    /// (ViewColumn.Beside) or 1 and up (VS Code's second group on); `keep` leaves the
    /// current tab in front.
    fn ext_panel_tab(&mut self, handle: &str, title: String, column: i64, keep: bool) {
        let prev = self.active;
        self.web_next += 1;
        let id = self.web_next;
        self.push_tab(title.into(), Doc::Web { id, url: format!("kiwv:{handle}") });
        let new = self.tabs.len() - 1;
        if column == -2 || column >= 1 {
            match self.panes.get(column.max(1) as usize).map(|p| p.id) {
                Some(g) if column >= 1 => {
                    self.tabs[new].group = g;
                    self.show_tab(new);
                }
                _ => {
                    self.active = prev.or(Some(new));
                    self.split_right(Some(new));
                }
            }
        }
        if keep && column != -2 && column < 1 {
            self.active = prev.or(Some(new));
        }
    }

    /// The extension page a tab shows: a panel's, or that of the extension's editor a file
    /// is open in.
    pub(crate) fn tab_web<'a>(&'a self, t: &'a Tab) -> Option<&'a str> {
        match &t.doc {
            Doc::Web { url, .. } => url.strip_prefix("kiwv:"),
            Doc::File { path, .. } => self.exthost.custom.get(path).and_then(|c| c.handle.as_deref()),
            _ => None,
        }
    }

    /// The extensions' editors for this file (`contributes.customEditors`, matched by file
    /// name): view type, name, and whether it opens such files by default.
    fn ext_custom_editors(&self, path: &Path) -> Vec<(String, String, bool)> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.exthost
            .exts
            .iter()
            .flat_map(|e| e.manifest["contributes"]["customEditors"].as_array().cloned().unwrap_or_default())
            .filter(|c| {
                c["selector"].as_array().into_iter().flatten().any(|s| s["filenamePattern"].as_str().is_some_and(|p| editor_glob(p, &name)))
            })
            .filter_map(|c| {
                let vt = c["viewType"].as_str()?.to_string();
                let name = c["displayName"].as_str().unwrap_or(&vt).to_string();
                Some((vt, name, c["priority"] != "option"))
            })
            .collect()
    }

    /// Opens `path` in editor `vt` once the extension (started now) registers it.
    fn ext_custom_use(&mut self, path: &Path, vt: String) {
        if let Some(h) = &mut self.exthost.host {
            h.call("ExtHostExtensionService", "$activateByEvent", json!([format!("onCustomEditor:{vt}"), 0]));
        }
        let c = Custom { view_type: vt, handle: None, text: true, edits: vec![], at: 0, saved_at: 0 };
        self.exthost.custom.insert(path.to_path_buf(), c);
    }

    /// Makes the page of `path`'s editor and asks the extension to fill it (for a document of
    /// its own, after opening that).
    fn ext_custom_resolve(&mut self, path: &Path) {
        let Some(vt) = self.exthost.custom.get(path).map(|c| c.view_type.clone()) else { return };
        let Some((text, ext, opts)) = self.exthost.custom_providers.get(&vt).cloned() else { return };
        self.exthost.web_next += 1;
        let handle = format!("kiwv-editor-{}", self.exthost.web_next);
        self.ext_web_new(&handle, &ext, &Value::Null, None);
        if let Some(c) = self.exthost.custom.get_mut(path) {
            c.handle = Some(handle.clone());
            c.text = text;
        }
        if !text && let Some(i) = self.tabs.iter().position(|t| t.path() == Some(path)) {
            self.web_next += 1;
            self.tabs[i].doc = Doc::Web { id: self.web_next, url: format!("kiwv:{handle}") };
        }
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let init = json!({ "title": title, "contentOptions": {}, "options": opts, "active": true });
        let Some(h) = &mut self.exthost.host else { return };
        if text {
            h.ask("ExtHostCustomEditors", "$resolveCustomEditor", json!([exthost::uri(path), handle, vt, init, 0]));
        } else {
            let req = h.ask("ExtHostCustomEditors", "$createCustomDocument", json!([exthost::uri(path), vt, null, null]));
            self.exthost.pending.insert(req, Pending::CustomDoc(path.to_path_buf(), init));
        }
    }

    /// Tab `i`'s body when its file is in an extension's editor: the page, or a line while
    /// the extension starts.
    pub(crate) fn ext_custom_body(&self, i: usize) -> Option<AnyElement> {
        let c = self.exthost.custom.get(self.tabs.get(i)?.path()?)?;
        if let Some(h) = &c.handle {
            return Some(self.ext_web_tab(h));
        }
        let name = self.tabs[i].path().and_then(|p| self.ext_custom_editors(p).into_iter().find(|e| e.0 == c.view_type)).map(|e| e.1).unwrap_or_default();
        Some(
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(u(13.))
                .text_color(rgba(TEXT_2))
                .child(format!("Opening in {name}… (Reopen editor with picks another)"))
                .into_any_element(),
        )
    }

    /// The file whose extension-kept document tab `i` shows.
    pub(crate) fn ext_custom_doc(&self, i: usize) -> Option<PathBuf> {
        let h = match &self.tabs.get(i)?.doc {
            Doc::Web { url, .. } => url.strip_prefix("kiwv:")?,
            _ => return None,
        };
        self.exthost.custom.iter().find(|(_, c)| !c.text && c.handle.as_deref() == Some(h)).map(|(p, _)| p.clone())
    }

    /// Tab `i` holds an extension's document with unsaved changes.
    pub(crate) fn ext_tab_dirty(&self, i: usize) -> bool {
        self.ext_custom_doc(i).and_then(|p| self.exthost.custom.get(&p)).is_some_and(|c| c.at != c.saved_at)
    }

    /// Saves tab `i` if it holds an extension's document (true), by asking the extension.
    pub(crate) fn ext_custom_save(&mut self, i: usize) -> bool {
        let Some(p) = self.ext_custom_doc(i) else { return false };
        self.ext_custom_act(&p, "save");
        true
    }

    /// Save, undo or redo in an extension's document.
    fn ext_custom_act(&mut self, path: &Path, what: &str) {
        let Some(c) = self.exthost.custom.get_mut(path) else { return };
        let Some(h) = &mut self.exthost.host else { return };
        let uri = exthost::uri(path);
        match what {
            "save" => {
                let req = h.ask("ExtHostCustomEditors", "$onSave", json!([uri, c.view_type]));
                self.exthost.pending.insert(req, Pending::CustomSaved(path.to_path_buf(), c.at));
            }
            "undo" if c.at > 0 => {
                c.at -= 1;
                h.call("ExtHostCustomEditors", "$undo", json!([uri, c.view_type, c.edits[c.at], c.at != c.saved_at]));
            }
            "redo" if c.at < c.edits.len() => {
                c.at += 1;
                h.call("ExtHostCustomEditors", "$redo", json!([uri, c.view_type, c.edits[c.at - 1], c.at != c.saved_at]));
            }
            _ => {}
        }
    }

    /// A key pressed in a page that KI handles (Ctrl S / Z / Y; the page's own text fields
    /// keep undo): for a file in an extension's editor, its save, undo and redo.
    fn ext_page_key(&mut self, handle: &str, what: &str) {
        let Some(i) = self.tabs.iter().position(|t| self.tab_web(t) == Some(handle)) else { return };
        if let Some(p) = self.ext_custom_doc(i) {
            self.ext_custom_act(&p, what);
            return;
        }
        if !matches!(self.tabs[i].doc, Doc::File { .. }) {
            return;
        }
        match what {
            "save" => {
                self.save_tab(i);
            }
            "undo" | "redo" => {
                if let Doc::File { buf, .. } = &mut self.tabs[i].doc {
                    if what == "undo" { buf.undo() } else { buf.redo() }
                }
            }
            _ => {}
        }
    }

    /// The choices for Reopen editor with: KI's text editor and the extensions' editors for
    /// the active file.
    pub(crate) fn ext_reopen_choices(&self) -> Option<Vec<(String, String)>> {
        let i = self.active?;
        let p = self.tabs[i].path().map(Path::to_path_buf).or_else(|| self.ext_custom_doc(i))?;
        let now = self.exthost.custom.get(&p).map(|c| c.view_type.as_str());
        let mark = |on: bool| if on { "In use" } else { "" }.to_string();
        let mut v = vec![("Text editor".to_string(), mark(now.is_none()))];
        v.extend(self.ext_custom_editors(&p).into_iter().map(|(vt, name, _)| (name, mark(now == Some(vt.as_str())))));
        Some(v)
    }

    /// Reopens the active file in the editor picked (by name).
    pub(crate) fn ext_reopen(&mut self, choice: &str) {
        let Some(i) = self.active else { return };
        let Some(p) = self.tabs[i].path().map(Path::to_path_buf).or_else(|| self.ext_custom_doc(i)) else { return };
        let vt = self.ext_custom_editors(&p).into_iter().find(|e| e.1 == choice).map(|e| e.0);
        if vt.is_some() && self.exthost.custom.get(&p).map(|c| &c.view_type) == vt.as_ref() {
            return;
        }
        // Back to text first: the page goes when its tab no longer shows it.
        if let Some(c) = self.exthost.custom.remove(&p)
            && !c.text
        {
            let buf = Buffer::load(&p);
            self.tabs[i].doc = Doc::File { path: p.clone(), buf };
            if let Some(h) = &mut self.exthost.host {
                h.call("ExtHostCustomEditors", "$disposeCustomDocument", json!([exthost::uri(&p), c.view_type]));
            }
        }
        self.exthost.custom_seen.insert(p.clone());
        if let Some(vt) = vt {
            self.ext_custom_use(&p, vt);
        }
    }

    /// Takes what to bring back from the session (see `ext_session`).
    pub(crate) fn ext_restore(&mut self, v: Value) {
        self.exthost.restore = if v.is_object() { v } else { json!({ "panels": [], "views": {} }) };
        self.exthost.restore_started = false;
    }

    /// The extensions' pages to bring back next time: open panels (type, title, saved state,
    /// options) and views' saved states, with any from last time not brought back yet.
    pub(crate) fn ext_session(&self) -> Value {
        let mut panels: Vec<Value> = self
            .tabs
            .iter()
            .filter_map(|t| match &t.doc {
                Doc::Web { url, .. } => url.strip_prefix("kiwv:").and_then(|h| self.exthost.webs.get(h)).map(|w| (t, w)),
                _ => None,
            })
            .filter(|(_, w)| !w.view_type.is_empty())
            .map(|(t, w)| {
                json!({
                    "viewType": w.view_type,
                    "title": t.title.to_string(),
                    "state": w.state,
                    "webviewOptions": w.opts,
                    "panelOptions": w.panel_opts,
                })
            })
            .collect();
        panels.extend(self.exthost.restore["panels"].as_array().cloned().unwrap_or_default());
        let mut views = self.exthost.restore["views"].as_object().cloned().unwrap_or_default();
        for w in self.exthost.webs.values() {
            if let Some(v) = &w.view
                && !w.state.is_null()
            {
                views.insert(v.clone(), w.state.clone());
            }
        }
        if panels.is_empty() && views.is_empty() {
            return Value::Null;
        }
        json!({ "panels": panels, "views": views })
    }

    /// A panel tab's icon (`WebviewPanel.iconPath`).
    pub(crate) fn ext_tab_icon(&self, doc: &Doc) -> Option<AnyElement> {
        let Doc::Web { url, .. } = doc else { return None };
        let p = self.exthost.webs.get(url.strip_prefix("kiwv:")?)?.icon.clone()?;
        Some(if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
            svg().path(format!("extfile/{}", p.display())).size(u(14.)).flex_none().text_color(rgba(TEXT_2)).into_any_element()
        } else {
            img(p).size(u(14.)).flex_none().into_any_element()
        })
    }

    /// The count an extension's sidebar panel shows on the dock: its views' badges.
    pub(crate) fn ext_badge(&self, container: &str) -> usize {
        let Some(i) = self.exthost.containers.iter().position(|c| c.id == container) else {
            return 0;
        };
        self.ext_views_of(i)
            .into_iter()
            .map(|j| {
                let v = &self.exthost.views[j];
                let web = self.exthost.webs.values().filter(|w| w.view.as_deref() == Some(v.id.as_str())).map(|w| w.badge).sum::<u64>();
                (v.badge + web) as usize
            })
            .sum()
    }

    /// Every frame: resolves sidebar webviews coming into view, makes the pages of webviews
    /// in view, shows only those (and nothing over them), and tells the extensions what
    /// shows and which panels were closed.
    pub(crate) fn ext_web_sync(&mut self, window: &Window, cx: &mut Context<Self>) {
        let over = self.popover != Popover::None || self.ctx_menu.is_some() || self.account_menu || self.dock_menu || self.dock_more;
        self.ext_readme_sync(over, window, cx);
        let views: Vec<String> = match self.panel {
            Panel::Ext(i) if self.show_sidebar => self
                .ext_views_of(i as usize)
                .into_iter()
                .map(|j| &self.exthost.views[j])
                .filter(|v| v.web && !v.folded)
                .map(|v| v.id.clone())
                .collect(),
            _ => vec![],
        };
        for id in &views {
            if self.exthost.webs.values().any(|w| w.view.as_deref() == Some(id.as_str())) {
                continue;
            }
            let Some(ext) = self.exthost.web_providers.get(id).cloned() else {
                continue;
            };
            self.exthost.web_next += 1;
            let handle = format!("kiwv-view-{}", self.exthost.web_next);
            self.ext_web_new(&handle, &ext, &Value::Null, Some(id.clone()));
            let state = self.exthost.restore["views"][id.as_str()].clone();
            if let Some(w) = self.exthost.webs.get_mut(&handle) {
                w.view_type = id.clone();
                w.state = state.clone();
                if let Ok(mut st) = w.web.state.lock() {
                    *st = state.to_string();
                }
            }
            let title = self.exthost.views.iter().find(|v| &v.id == id).map(|v| v.name.clone()).unwrap_or_default();
            if let Some(h) = &mut self.exthost.host {
                h.ask("ExtHostWebviewViews", "$resolveWebviewView", json!([handle, id, title, state]));
            }
        }
        // Panels from last time: their extensions start, and bring them back by registering
        // a serializer (`$registerSerializer`).
        if !self.exthost.restore_started
            && let Some(h) = &mut self.exthost.host
        {
            self.exthost.restore_started = true;
            let types: HashSet<String> = self.exthost.restore["panels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p["viewType"].as_str().map(String::from))
                .collect();
            for t in types {
                h.call("ExtHostExtensionService", "$activateByEvent", json!([format!("onWebviewPanel:{t}"), 0]));
            }
        }
        // Open files go to an extension's editor that takes them by default (once each).
        if self.exthost.host.is_some() {
            let open: HashSet<&Path> = self.tabs.iter().filter_map(|t| t.path()).collect();
            let x = &mut self.exthost;
            x.custom.retain(|p, c| c.handle.is_some() || open.contains(p.as_path()));
            x.custom_seen.retain(|p| open.contains(p.as_path()) || x.custom.contains_key(p));
            let fresh: Vec<PathBuf> = self
                .tabs
                .iter()
                .filter_map(|t| t.path())
                .filter(|p| !self.exthost.custom_seen.contains(*p))
                .map(Path::to_path_buf)
                .collect();
            for p in fresh {
                self.exthost.custom_seen.insert(p.clone());
                if let Some((vt, _, _)) = self.ext_custom_editors(&p).into_iter().find(|e| e.2) {
                    self.ext_custom_use(&p, vt);
                }
            }
            // Those whose editor is registered get their page (a text one once the host has
            // the file, since the extension reads it at once).
            let x = &self.exthost;
            let ready: Vec<PathBuf> = x
                .custom
                .iter()
                .filter(|(p, c)| {
                    c.handle.is_none()
                        && x.custom_providers.get(&c.view_type).is_some_and(|pr| !pr.0 || x.docs.contains_key(*p))
                })
                .map(|(p, _)| p.clone())
                .collect();
            for p in ready {
                self.ext_custom_resolve(&p);
            }
        }
        let in_view = if self.panes.is_empty() { self.active.into_iter().collect() } else { self.pane_tabs() };
        let panels: Vec<String> = in_view
            .into_iter()
            .filter_map(|t| self.tabs.get(t).and_then(|t| self.tab_web(t)).map(String::from))
            .collect();
        let live: HashSet<&str> = self.tabs.iter().filter_map(|t| self.tab_web(t)).collect();
        let gone: Vec<String> = self.exthost.webs.iter().filter(|(h, w)| w.view.is_none() && !live.contains(h.as_str())).map(|(h, _)| h.clone()).collect();
        let mut tell = vec![];
        for h in gone {
            self.exthost.webs.remove(&h);
            tell.push(("ExtHostWebviewPanels", "$onDidDisposeWebviewPanel", json!([h])));
            // Its file's editor closed: next time the file opens, the editor takes it again.
            let file = self.exthost.custom.iter().find(|(_, c)| c.handle.as_deref() == Some(h.as_str())).map(|(p, _)| p.clone());
            if let Some(p) = file
                && let Some(c) = self.exthost.custom.remove(&p)
            {
                self.exthost.custom_seen.remove(&p);
                if !c.text {
                    tell.push(("ExtHostCustomEditors", "$disposeCustomDocument", json!([exthost::uri(&p), c.view_type])));
                }
            }
        }
        let win = web::handle(window);
        for (h, w) in self.exthost.webs.iter_mut() {
            let on = match &w.view {
                Some(v) => views.contains(v),
                None => panels.contains(h),
            };
            if on && w.page.is_none() && !w.making && let Some(win) = win {
                w.making = true;
                let (h, web) = (h.clone(), w.web.clone());
                // Made in a task, outside this update: making one runs the message loop.
                cx.spawn(async move |this, cx| {
                    let page = web::Page::new_ext(&win, web).map(Rc::new);
                    let _ = this.update(cx, |this, cx| {
                        if let Some(w) = this.exthost.webs.get_mut(&h) {
                            w.making = false;
                            match page {
                                Ok(p) => w.page = Some(p),
                                Err(e) => this.status = Some(e.into()),
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            if let Some(p) = &w.page {
                p.show(on && !over);
            }
            if on != w.visible {
                w.visible = on;
                tell.push(match w.view {
                    Some(_) => ("ExtHostWebviewViews", "$onDidChangeWebviewViewVisibility", json!([h, on])),
                    None => ("ExtHostWebviewPanels", "$onDidChangeWebviewPanelViewStates", json!([{ h.clone(): { "active": on, "visible": on, "position": 1 } }])),
                });
            }
        }
        if let Some(host) = &mut self.exthost.host {
            for (s, m, a) in tell {
                host.call(s, m, a);
            }
        }
    }

    /// Hands loaded pages their messages, and the extensions what the pages posted.
    fn ext_web_tick(&mut self) {
        // KI's theme changed: pages take the new look.
        let looks = (ext_look(false), ext_look(true));
        let relook = looks != self.exthost.looks;
        if relook {
            self.exthost.looks = looks.clone();
        }
        let (mut out, mut saved, mut keys) = (vec![], false, vec![]);
        for (h, w) in self.exthost.webs.iter_mut() {
            if relook {
                let look = if w.view.is_some() { &looks.1 } else { &looks.0 };
                if let Ok(mut l) = w.web.look.lock() {
                    *l = look.clone();
                }
                if let Some(p) = &w.page {
                    p.run(&format!("window.__kiLook && window.__kiLook({look})"));
                }
            }
            let Some(p) = &w.page else { continue };
            if !p.state.borrow().loading {
                for m in w.queue.drain(..) {
                    p.run(&format!("window.__kiPost({m})"));
                }
            }
            for m in p.inbox.borrow_mut().drain(..) {
                let Ok(v) = serde_json::from_str::<Value>(&m) else { continue };
                match v["t"].as_str() {
                    Some("msg") => out.push(json!([h, v["m"].to_string(), { "value": [] }])),
                    Some("key") => keys.push((h.clone(), v["k"].as_str().unwrap_or("").to_string())),
                    Some("state") => {
                        w.state = v["s"].clone();
                        saved = true;
                        if let Ok(mut st) = w.web.state.lock() {
                            *st = v["s"].to_string();
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(host) = &mut self.exthost.host {
            for a in out {
                host.call("ExtHostWebviews", "$onMessage", a);
            }
        }
        for (h, k) in keys {
            self.ext_page_key(&h, &k);
        }
        // A click inside a page doesn't redraw KI, so its state is saved here.
        if saved {
            self.save_session();
        }
    }

    /// The readme page of the extension whose page is in front: made once its readme has
    /// come, shown while its tab is (and nothing opens over it), kept in KI's theme.
    fn ext_readme_sync(&mut self, over: bool, window: &Window, cx: &mut Context<Self>) {
        let want = self
            .active
            .and_then(|a| match self.tabs.get(a).map(|t| &t.doc) {
                Some(Doc::Extension(Ext::Vsx(i))) => self.vsx.get(*i).map(|it| it.id.clone()),
                _ => None,
            })
            .and_then(|id| Some((self.vsx_details.get(&id).filter(|d| !d.readme_html.is_empty())?.readme_html.clone(), id)));
        if let Some((html, id)) = &want
            && self.exthost.readme.as_ref().is_none_or(|r| &r.id != id)
        {
            let web = Arc::new(web::ExtWeb::default());
            if let Ok(mut h) = web.html.lock() {
                *h = html.clone();
            }
            if let Ok(mut l) = web.look.lock() {
                *l = ext_look(false);
            }
            self.exthost.readme = Some(Readme { id: id.clone(), web, page: None, making: false });
        }
        let Some(r) = &mut self.exthost.readme else { return };
        let on = want.is_some_and(|w| w.1 == r.id) && !over;
        let look = ext_look(false);
        if r.web.look.lock().is_ok_and(|l| *l != look) {
            if let Ok(mut l) = r.web.look.lock() {
                *l = look.clone();
            }
            if let Some(p) = &r.page {
                p.run(&format!("window.__kiLook && window.__kiLook({look})"));
            }
        }
        if on && r.page.is_none() && !r.making && let Some(win) = web::handle(window) {
            r.making = true;
            let (id, web) = (r.id.clone(), r.web.clone());
            cx.spawn(async move |this, cx| {
                let page = web::Page::new_ext(&win, web).map(Rc::new);
                let _ = this.update(cx, |this, cx| {
                    if let Some(r) = this.exthost.readme.as_mut().filter(|r| r.id == id) {
                        r.making = false;
                        r.page = page.ok();
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        if let Some(p) = &r.page {
            p.show(on);
        }
    }

    /// Where extension `id`'s readme page shows on its page, if it has one to show.
    pub(crate) fn ext_readme_view(&self, id: &str) -> Option<AnyElement> {
        let r = self.exthost.readme.as_ref().filter(|r| r.id == id)?;
        let n = self.exthost.notes.len();
        let cut = if n == 0 { 0. } else { n as f32 * 82. + 14. };
        Some(div().flex_1().min_h_0().min_w_0().relative().child(web_canvas(r.page.clone(), cut)).into_any_element())
    }

    /// A panel's tab: its page, or why there is none.
    pub(crate) fn ext_web_tab(&self, handle: &str) -> AnyElement {
        match self.exthost.webs.get(handle) {
            Some(w) => {
                // A page draws over everything in its box: it stops above the extensions'
                // message cards (72 px each, 10 apart), so they can be read and answered.
                let n = self.exthost.notes.len();
                let cut = if n == 0 { 0. } else { n as f32 * 82. + 14. };
                div().flex_1().min_h_0().relative().bg(rgba(CARD)).child(web_canvas(w.page.clone(), cut)).into_any_element()
            }
            None => note("blocks", "This page closed", "The extension that showed it stopped or restarted.").into_any_element(),
        }
    }

    /// Whether a provider of `f` has yet to answer.
    pub(crate) fn ext_waiting(&self, f: Feature) -> bool {
        self.exthost.pending.values().any(|p| match p {
            Pending::Complete(..) => f == Feature::Complete,
            Pending::Hover(_) => f == Feature::Hover,
            Pending::Actions(_) | Pending::Resolve(_) => f == Feature::Actions,
            Pending::Format(..) => f == Feature::Format,
            Pending::Tree(..) | Pending::CustomDoc(..) | Pending::CustomSaved(..) => false,
        })
    }

    /// Whether typing `text` should open completion for an extension.
    pub(crate) fn ext_trigger(&self, text: &str) -> bool {
        let Some(path) = self.active_tab().and_then(Tab::path) else {
            return false;
        };
        let lang = servers::language_id(path);
        self.exthost.providers.iter().any(|p| {
            p.feature == Feature::Complete
                && p.triggers.iter().any(|t| t == text)
                && selects(&p.selector, &lang)
        })
    }

    /// `p` in the active file in VS Code's terms (1-based line and UTF-16 column).
    fn vs_pos(&self, p: Pos) -> (usize, usize) {
        let col = self
            .active_tab()
            .and_then(Tab::buf)
            .and_then(|b| b.lines.get(p.row))
            .map_or(p.col, |l| lsp::col16(&l.text, p.col));
        (p.row + 1, col + 1)
    }

    /// Asks every provider of `f` for the active file; `args` gets the file's URI put first.
    /// False when there is none.
    fn ext_ask(&mut self, f: Feature, method: &str, args: Value, pending: impl Fn(u64) -> Pending) -> bool {
        let Some(path) = self.active_tab().and_then(Tab::path).map(Path::to_path_buf) else {
            return false;
        };
        let handles = self.ext_providers(f, &path);
        if handles.is_empty() {
            return false;
        }
        self.exthost_sync(); // the host reads the text as it is now
        let Some(h) = &mut self.exthost.host else {
            return false;
        };
        for handle in handles {
            let mut a = vec![json!(handle), exthost::uri(&path)];
            a.extend(args.as_array().cloned().unwrap_or_default());
            trace(&format!("-> {method} {}", Value::Array(a.clone())));
            let req = h.ask("ExtHostLanguageFeatures", method, Value::Array(a));
            self.exthost.pending.insert(req, pending(handle));
        }
        true
    }

    /// Suggestions from extensions for the word at `start`, the caret at `cur`.
    pub(crate) fn ext_complete(&mut self, start: Pos, cur: Pos) -> bool {
        let (l, c) = self.vs_pos(cur);
        // Typed a trigger character ("/", "."): say so, as some providers only answer then.
        let before = self
            .active_tab()
            .and_then(Tab::buf)
            .and_then(|b| cur.col.checked_sub(1).and_then(|i| b.lines[cur.row].text.chars().nth(i)))
            .map(String::from)
            .filter(|ch| self.ext_trigger(ch));
        let context = match before {
            Some(ch) => json!({ "triggerKind": 1, "triggerCharacter": ch }),
            None => json!({ "triggerKind": 0 }),
        };
        self.ext_ask(
            Feature::Complete,
            "$provideCompletionItems",
            json!([{ "lineNumber": l, "column": c }, context]),
            |h| Pending::Complete(h, start),
        )
    }

    pub(crate) fn ext_hover(&mut self, p: Pos) -> bool {
        let (l, c) = self.vs_pos(p);
        self.ext_ask(
            Feature::Hover,
            "$provideHover",
            json!([{ "lineNumber": l, "column": c }, null]),
            |_| Pending::Hover(p),
        )
    }

    /// Quick fixes for `a`..`z`; the host passes its own problems there to the providers.
    pub(crate) fn ext_quick_fixes(&mut self, a: Pos, z: Pos) -> bool {
        let ((al, ac), (zl, zc)) = (self.vs_pos(a), self.vs_pos(z));
        self.ext_ask(
            Feature::Actions,
            "$provideCodeActions",
            json!([{ "startLineNumber": al, "startColumn": ac, "endLineNumber": zl, "endColumn": zc },
                   { "trigger": 1 }]),
            Pending::Actions,
        )
    }

    /// The extension formatters for `path`: (extension id, name).
    pub(crate) fn ext_formatters(&self, path: &Path) -> Vec<(String, String)> {
        let handles = self.ext_providers(Feature::Format, path);
        let mut out: Vec<(String, String)> = vec![];
        for p in self.exthost.providers.iter().filter(|p| p.feature == Feature::Format && handles.contains(&p.handle)) {
            if !out.iter().any(|(id, _)| *id == p.ext) {
                out.push((p.ext.clone(), p.label.clone()));
            }
        }
        out
    }

    /// Formats the active file `path` with the first extension that formats it, or with
    /// extension `only`.
    pub(crate) fn ext_format(&mut self, path: &Path, at: u64, save: bool, only: Option<&str>) -> bool {
        if self.active_tab().and_then(Tab::path) != Some(path) {
            return false;
        }
        let handles = self.ext_providers(Feature::Format, path);
        let Some(handle) = handles.into_iter().find(|h| {
            only.is_none_or(|id| self.exthost.providers.iter().any(|p| p.handle == *h && p.ext.eq_ignore_ascii_case(id)))
        }) else {
            return false;
        };
        self.exthost_sync();
        let tab = self.settings.get(settings::Key::TabSize) as u64;
        let Some(h) = &mut self.exthost.host else {
            return false;
        };
        let req = h.ask(
            "ExtHostLanguageFeatures",
            "$provideDocumentFormattingEdits",
            json!([handle, exthost::uri(path), { "tabSize": tab, "insertSpaces": true }]),
        );
        self.exthost
            .pending
            .insert(req, Pending::Format(path.to_path_buf(), at, save));
        true
    }

    /// Carries out an extension's quick fix: its edit, then its command; asks the
    /// extension to fill it in first when it came with neither.
    pub(crate) fn ext_run_action(&mut self, a: &Value) {
        let x = &a["ki_ext"];
        let handle = x["handle"].as_u64().unwrap_or(0);
        if a["edit"].is_null() && x["command"].is_null() && !x["cacheId"].is_null() {
            if let Some(h) = &mut self.exthost.host {
                let req = h.ask(
                    "ExtHostLanguageFeatures",
                    "$resolveCodeAction",
                    json!([handle, x["cacheId"]]),
                );
                self.exthost.pending.insert(req, Pending::Resolve(handle));
            }
            return;
        }
        if !a["edit"].is_null() {
            self.apply_workspace_edit(&a["edit"], None);
        }
        if let Some(id) = x["command"]["id"].as_str() {
            let args = x["command"]["arguments"].as_array().cloned().unwrap_or_default();
            self.ext_run(id, args);
        }
        if let Some(t) = a["title"].as_str() {
            self.status = Some(t.to_string().into());
        }
    }

    /// A provider answered.
    fn ext_answer(&mut self, p: Pending, v: Value) {
        match p {
            Pending::Complete(handle, start) => {
                let default = &v["a"];
                let items: Vec<Value> = v["b"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|i| suggestion(i, default))
                    .collect();
                if let (Some(cache), Some(h)) = (v["x"].as_u64(), &mut self.exthost.host) {
                    // KI keeps what it needs: the host may forget them.
                    h.call("ExtHostLanguageFeatures", "$releaseCompletionItems", json!([handle, cache]));
                }
                self.add_completions(start, Value::Array(items));
            }
            Pending::Hover(p) => self.add_hover(p, &v),
            Pending::Actions(handle) => {
                let list = v["actions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| {
                        json!({ "title": a["title"], "kind": a["kind"], "isPreferred": a["isPreferred"],
                                "disabled": a["disabled"],
                                "edit": if a["edit"].is_null() { Value::Null } else { workspace_edit(&a["edit"]) },
                                "ki_ext": { "handle": handle, "cacheId": a["cacheId"], "command": a["command"] } })
                    })
                    .collect();
                self.offer_actions(list);
            }
            Pending::Resolve(handle) => {
                let a = json!({
                    "edit": if v["edit"].is_null() { Value::Null } else { workspace_edit(&v["edit"]) },
                    "ki_ext": { "handle": handle, "command": v["command"] },
                });
                if !(a["edit"].is_null() && v["command"].is_null()) {
                    self.ext_run_action(&a);
                }
            }
            Pending::CustomDoc(path, init) => {
                if let Some(c) = self.exthost.custom.get(&path)
                    && let Some(handle) = &c.handle
                    && let Some(h) = &mut self.exthost.host
                {
                    h.ask("ExtHostCustomEditors", "$resolveCustomEditor", json!([exthost::uri(&path), handle, c.view_type, init, 0]));
                }
            }
            Pending::CustomSaved(path, at) => {
                if let Some(c) = self.exthost.custom.get_mut(&path) {
                    c.saved_at = at;
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.status = Some(format!("Saved {name}").into());
                }
            }
            Pending::Tree(id, handles, generation) => {
                let Some(view) = self.exthost.views.iter_mut().find(|v| v.id == id && v.generation == generation) else {
                    return;
                };
                for h in &handles {
                    view.asked.remove(h);
                    view.items.entry(h.clone()).or_default();
                }
                let mut more = vec![];
                for part in v.as_array().into_iter().flatten().filter_map(Value::as_array) {
                    let Some(h) = part.first().and_then(Value::as_u64).and_then(|i| handles.get(i as usize)) else {
                        continue;
                    };
                    let kids: Vec<Value> = part[1..].to_vec();
                    for k in &kids {
                        // Open (by the user, or the extension's Expanded state) and not loaded: ask.
                        if let Some(kh) = k["handle"].as_str()
                            && (k["collapsibleState"] == 2 && view.open.insert(kh.to_string()) || view.open.contains(kh))
                            && !view.items.contains_key(kh)
                        {
                            more.push(kh.to_string());
                        }
                    }
                    view.items.insert(h.clone(), kids);
                }
                if !more.is_empty() {
                    self.ext_tree_fetch(&id, more);
                }
            }
            Pending::Format(path, at, save) => {
                let edits: Vec<Value> = v
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| lsp_edit(&e["range"], &e["text"]))
                    .collect();
                self.apply_format(&path, at, save, &Value::Array(edits));
            }
        }
    }
}

/// With `KI_EXTHOST_TRACE` set, notes `line` (cut to 300 chars) in `exthost.log`.
fn trace(line: &str) {
    if std::env::var_os("KI_EXTHOST_TRACE").is_some() {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(settings::data_dir().join("exthost.log"))
        {
            let _ = writeln!(f, "{}", line.chars().take(300).collect::<String>());
        }
    }
}

/// Whether a VS Code document selector takes a file in language `lang`.
// ponytail: glob `pattern`s are taken as matching; check them if an extension's provider
// shows up on files it doesn't serve.
fn selects(sel: &Value, lang: &str) -> bool {
    let one = |f: &Value| {
        let l = f["language"].as_str().or(f.as_str());
        let s = f["scheme"].as_str();
        l.is_none_or(|l| l == "*" || l == lang) && s.is_none_or(|s| s == "*" || s == "file")
    };
    match sel {
        Value::Array(a) => a.iter().any(one),
        v => one(v),
    }
}

/// LSP CompletionItemKind for each of VS Code's (Method, Function, … Snippet).
const KINDS: [u8; 28] = [
    2, 3, 4, 5, 6, 7, 22, 8, 9, 10, 23, 24, 11, 12, 21, 13, 20, 14, 1, 16, 17, 18, 16, 19, 25, 1, 1, 15,
];

/// An extension's suggestion (VS Code's short-keyed form) as an LSP CompletionItem.
fn suggestion(i: &Value, default: &Value) -> Value {
    let label = match &i["a"] {
        Value::String(s) => s.clone(),
        o => o["label"].as_str().unwrap_or("").to_string(),
    };
    let detail = i["c"].as_str().or(i["a"]["description"].as_str()).unwrap_or("");
    let range = match &i["j"] {
        Value::Null => &default["replace"],
        r if !r["replace"].is_null() => &r["replace"],
        r => r,
    };
    let text = i["h"].as_str().map_or_else(|| json!(label), |t| json!(t));
    let extra: Vec<Value> = i["l"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| lsp_edit(&e["range"], &e["text"]))
        .collect();
    json!({
        "label": label, "detail": detail,
        "kind": i["b"].as_u64().and_then(|k| KINDS.get(k as usize)).copied().unwrap_or(1),
        "sortText": i["e"], "filterText": i["f"],
        "insertTextFormat": if i["i"].as_u64().unwrap_or(0) & 4 != 0 { 2 } else { 1 },
        "textEdit": lsp_edit(range, &text),
        "additionalTextEdits": extra,
        "ki_ext": true,
    })
}

/// A VS Code workspace edit as LSP's: text edits by file. Creating, renaming and deleting
/// files is not done yet.
fn workspace_edit(dto: &Value) -> Value {
    let mut by_file = serde_json::Map::new();
    for e in dto["edits"].as_array().into_iter().flatten() {
        if let (Some(p), Some(te)) = (path_of(&e["resource"]), e.get("textEdit")) {
            let list = by_file.entry(lsp::uri(&p)).or_insert_with(|| json!([]));
            list.as_array_mut()
                .unwrap()
                .push(lsp_edit(&te["range"], &te["text"]));
        }
    }
    json!({ "changes": by_file })
}

fn model_data(p: &Path, lines: &[String], version: u64, dirty: bool) -> Value {
    json!({ "uri": exthost::uri(p), "versionId": version, "lines": lines, "EOL": "\n",
            "languageId": servers::language_id(p), "isDirty": dirty, "encoding": "utf8" })
}

/// A selection in VS Code's terms: 1-based lines and UTF-16 columns.
fn selection(tabs: &[Tab], p: &Path, anchor: Pos, cur: Pos) -> Value {
    let line = |r: usize| {
        tabs.iter()
            .find_map(|t| match &t.doc {
                Doc::File { path, buf } if path == p => {
                    buf.lines.get(r).map(|l| l.text.to_string())
                }
                _ => None,
            })
            .unwrap_or_default()
    };
    let col = |q: Pos| lsp::col16(&line(q.row), q.col) + 1;
    json!({ "selectionStartLineNumber": anchor.row + 1, "selectionStartColumn": col(anchor),
            "positionLineNumber": cur.row + 1, "positionColumn": col(cur) })
}

/// A VS Code range and text as an LSP text edit (0-based lines and UTF-16 columns).
fn lsp_edit(range: &Value, text: &Value) -> Value {
    let n = |k: &str| range[k].as_u64().unwrap_or(1).saturating_sub(1);
    json!({ "range": { "start": { "line": n("startLineNumber"), "character": n("startColumn") },
                       "end": { "line": n("endLineNumber"), "character": n("endColumn") } },
            "newText": text.as_str().unwrap_or("") })
}

/// A file URI from the host as a path (`/c:/a/b` on Windows).
fn path_of(u: &Value) -> Option<PathBuf> {
    if u["scheme"].as_str() != Some("file") {
        return None;
    }
    // A remote host's paths are that machine's.
    if let Some(p) = u["path"].as_str().and_then(exthost::local_path) {
        return Some(p);
    }
    if let Some(f) = u["fsPath"].as_str() {
        return Some(PathBuf::from(f));
    }
    let p = u["path"].as_str()?;
    let p = if p.as_bytes().get(2) == Some(&b':') {
        &p[1..]
    } else {
        p
    };
    Some(PathBuf::from(p))
}

/// An extension's problem (VS Code marker) as KI's.
fn marker(m: &Value) -> lsp::Diag {
    let n = |k: &str| m[k].as_u64().unwrap_or(1).saturating_sub(1) as usize;
    lsp::Diag {
        start: (n("startLineNumber"), n("startColumn")),
        end: (n("endLineNumber"), n("endColumn")),
        // VS Code: 8 error, 4 warning, 2 info, 1 hint.
        severity: match m["severity"].as_u64() {
            Some(8) => 1,
            Some(4) => 2,
            Some(2) => 3,
            _ => 4,
        },
        message: match m["source"].as_str() {
            Some(s) => format!("{} ({s})", m["message"].as_str().unwrap_or("")),
            None => m["message"].as_str().unwrap_or("").to_string(),
        },
        faded: m["tags"].as_array().is_some_and(|t| t.contains(&json!(1))),
        raw: Value::Null,
    }
}

/// Lays `page` over the box this fills, less `cut` px at the bottom.
fn web_canvas(page: Option<Rc<web::Page>>, cut: f32) -> impl IntoElement {
    canvas(
        move |mut b, _, _| {
            if let Some(p) = &page {
                b.size.height = (b.size.height - px(cut)).max(px(0.));
                p.place(b);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// KI's theme as a webview's look (see `web::ExtWeb::look`): VS Code's CSS variables, the
/// body class and the background of where it shows (the sidebar, or the editor).
// ponytail: taken when the page is made; a theme change shows in pages made after it.
fn ext_look(sidebar: bool) -> String {
    let css = |c: u32| {
        let r = rgba(c);
        format!("rgba({}, {}, {}, {:.3})", (r.r * 255.).round(), (r.g * 255.).round(), (r.b * 255.).round(), r.a)
    };
    let light = {
        let r = rgba(CARD);
        r.r + r.g + r.b > 1.5
    };
    let bg = if sidebar { CANVAS } else { CARD };
    let code = format!("\"{}\", Consolas, Menlo, monospace", code_font());
    let vars: Vec<(&str, String)> = vec![
        ("--vscode-font-family", format!("\"{UI_FONT}\", system-ui, sans-serif")),
        ("--vscode-font-size", "13px".into()),
        ("--vscode-font-weight", "normal".into()),
        ("--vscode-editor-font-family", code.clone()),
        ("--vscode-editor-font-size", "13px".into()),
        ("--vscode-editor-font-weight", "normal".into()),
        ("--monaco-monospace-font", code),
        ("--vscode-foreground", css(TEXT)),
        ("--vscode-descriptionForeground", css(TEXT_2)),
        ("--vscode-disabledForeground", css(TEXT_3)),
        ("--vscode-errorForeground", css(DIAG_ERROR)),
        ("--vscode-icon-foreground", css(TEXT_2)),
        ("--vscode-focusBorder", css(FOCUS)),
        ("--vscode-widget-border", css(LINE_STRONG)),
        ("--vscode-editor-background", css(bg)),
        ("--vscode-editor-foreground", css(CODE)),
        ("--vscode-sideBar-background", css(CANVAS)),
        ("--vscode-sideBar-foreground", css(TEXT)),
        ("--vscode-sideBarSectionHeader-border", css(LINE)),
        ("--vscode-panel-background", css(CANVAS)),
        ("--vscode-panel-border", css(LINE)),
        ("--vscode-editorWidget-background", css(OVERLAY)),
        ("--vscode-editorWidget-foreground", css(TEXT)),
        ("--vscode-editorError-foreground", css(DIAG_ERROR)),
        ("--vscode-editorWarning-foreground", css(DIAG_WARN)),
        ("--vscode-editorInfo-foreground", css(DIAG_INFO)),
        ("--vscode-button-background", css(FOCUS)),
        ("--vscode-button-foreground", css(ON_ACCENT)),
        ("--vscode-button-hoverBackground", css(FOCUS)),
        ("--vscode-button-border", "transparent".into()),
        ("--vscode-button-secondaryBackground", css(RAISED)),
        ("--vscode-button-secondaryForeground", css(TEXT)),
        ("--vscode-button-secondaryHoverBackground", css(SELECT)),
        ("--vscode-input-background", css(RAISED)),
        ("--vscode-input-foreground", css(TEXT)),
        ("--vscode-input-border", css(LINE_STRONG)),
        ("--vscode-input-placeholderForeground", css(TEXT_3)),
        ("--vscode-inputOption-activeBorder", css(FOCUS)),
        ("--vscode-dropdown-background", css(OVERLAY)),
        ("--vscode-dropdown-foreground", css(TEXT)),
        ("--vscode-dropdown-border", css(LINE_STRONG)),
        ("--vscode-checkbox-background", css(RAISED)),
        ("--vscode-checkbox-foreground", css(TEXT)),
        ("--vscode-checkbox-border", css(LINE_STRONG)),
        ("--vscode-textLink-foreground", css(FOCUS)),
        ("--vscode-textLink-activeForeground", css(FOCUS)),
        ("--vscode-textPreformat-foreground", css(CODE)),
        ("--vscode-textPreformat-background", css(RAISED)),
        ("--vscode-textCodeBlock-background", css(RAISED)),
        ("--vscode-textBlockQuote-background", css(RAISED)),
        ("--vscode-textBlockQuote-border", css(LINE_STRONG)),
        ("--vscode-list-hoverBackground", css(ACCENT_HOVER)),
        ("--vscode-list-activeSelectionBackground", css(SELECT)),
        ("--vscode-list-activeSelectionForeground", css(TEXT_STRONG)),
        ("--vscode-list-inactiveSelectionBackground", css(SELECT)),
        ("--vscode-list-focusOutline", css(FOCUS)),
        ("--vscode-toolbar-hoverBackground", css(ACCENT_HOVER)),
        ("--vscode-badge-background", css(FOCUS)),
        ("--vscode-badge-foreground", css(ON_ACCENT)),
        ("--vscode-progressBar-background", css(FOCUS)),
        ("--vscode-scrollbarSlider-background", css(LINE_STRONG)),
        ("--vscode-scrollbarSlider-hoverBackground", css(SELECT)),
        ("--vscode-scrollbarSlider-activeBackground", css(SELECT)),
        ("--vscode-tab-activeBackground", css(CARD)),
        ("--vscode-tab-inactiveBackground", css(CANVAS)),
        ("--vscode-gitDecoration-addedResourceForeground", css(GIT_ADDED)),
        ("--vscode-gitDecoration-modifiedResourceForeground", css(GIT_MODIFIED)),
        ("--vscode-gitDecoration-deletedResourceForeground", css(GIT_DELETED)),
    ];
    let vars: Vec<Value> = vars.into_iter().map(|(k, v)| json!([k, v])).collect();
    json!([vars, if light { "vscode-light" } else { "vscode-dark" }, css(bg)]).to_string()
}

/// An extension's icon ("$(codicon)" or an SVG's path) as an asset path.
/// A file name matches a custom editor's `filenamePattern`: a leading `**/` is dropped and
/// one `{a,b}` group tried each way.
fn editor_glob(pat: &str, name: &str) -> bool {
    let pat = pat.trim_start_matches("**/");
    match (pat.find('{'), pat.find('}')) {
        (Some(a), Some(b)) if a < b => pat[a + 1..b].split(',').any(|alt| glob(&format!("{}{alt}{}", &pat[..a], &pat[b + 1..]), name)),
        _ => glob(pat, name),
    }
}

#[test]
fn editor_globs_match_file_names() {
    assert!(editor_glob("*.excalidraw", "a.excalidraw"));
    assert!(editor_glob("**/*.{drawio,dio}", "x.dio"));
    assert!(!editor_glob("*.{drawio,dio}", "x.svg"));
}

fn icon_path(icon: Option<&str>) -> String {
    match icon {
        Some(i) if i.starts_with("$(") => format!("codicon/{}.svg", i.trim_start_matches("$(").trim_end_matches(')')),
        Some(i) if i.ends_with(".svg") => format!("extfile/{i}"),
        _ => "icons/blocks.svg".into(),
    }
}

/// Text without its `$(icon)` marks.
fn no_icons(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("$(") {
        let Some(j) = rest[i..].find(')') else {
            break;
        };
        out.push_str(&rest[..i]);
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A codicon as a picture.
fn codicon_svg(name: &str, color: u32) -> Svg {
    svg().path(format!("codicon/{name}.svg")).size(u(14.)).flex_none().text_color(rgba(color))
}

/// An extension's sidebar panels and the tree views in them. Views it puts in VS Code's
/// own panels (Explorer, Source Control…) go into one panel named after the extension.
fn declared_views(e: &exthost::Ext) -> (Vec<Container>, Vec<View>) {
    let c = &e.manifest["contributes"];
    let mut cs = vec![];
    for kind in ["activitybar", "panel"] {
        for k in c["viewsContainers"][kind].as_array().into_iter().flatten() {
            let (Some(id), Some(title)) = (k["id"].as_str(), k["title"].as_str()) else {
                continue;
            };
            let icon = k["icon"].as_str().map(|i| {
                if i.starts_with("$(") { i.to_string() } else { e.dir.join(i).to_string_lossy().to_string() }
            });
            cs.push(Container { id: id.into(), title: title.into(), icon });
        }
    }
    let own = format!("{}.views", e.id());
    let mut vs = vec![];
    for (cid, list) in c["views"].as_object().into_iter().flatten() {
        for v in list.as_array().into_iter().flatten() {
            let (Some(id), Some(name)) = (v["id"].as_str(), v["name"].as_str()) else {
                continue;
            };
            let container = if cs.iter().any(|x| &x.id == cid) { cid.clone() } else { own.clone() };
            vs.push(View {
                id: id.into(),
                name: name.into(),
                container,
                when: v["when"].as_str().map(String::from),
                web: v["type"] == "webview",
                registered: false,
                started: false,
                message: None,
                items: HashMap::new(),
                open: HashSet::new(),
                asked: HashSet::new(),
                folded: false,
                badge: 0,
                generation: 0,
            });
        }
    }
    if vs.iter().any(|v| v.container == own) {
        let title = e.manifest["displayName"].as_str().or(e.manifest["name"].as_str()).unwrap_or("Extension");
        cs.push(Container { id: own, title: title.into(), icon: None });
    }
    cs.retain(|c| vs.iter().any(|v| v.container == c.id));
    (cs, vs)
}

/// An extension's keyboard shortcuts (the Windows one where it gives one) in KI's terms.
fn declared_keys(e: &exthost::Ext) -> Vec<(String, String, Option<String>)> {
    let os = if cfg!(windows) { "win" } else if cfg!(target_os = "macos") { "mac" } else { "linux" };
    e.manifest
        .pointer("/contributes/keybindings")
        .and_then(|k| match k {
            Value::Array(a) => Some(a.clone()),
            v @ Value::Object(_) => Some(vec![v.clone()]),
            _ => None,
        })
        .into_iter()
        .flatten()
        .filter_map(|k| {
            let keys = k[os].as_str().or(k["key"].as_str())?;
            let cmd = k["command"].as_str()?;
            // "-cmd" takes a shortcut away in VS Code; nothing of KI's to take away.
            (!cmd.starts_with('-')).then(|| (vs_keys(keys), cmd.to_string(), k["when"].as_str().map(String::from)))
        })
        .collect()
}

/// VS Code's "ctrl+shift+alt+k ctrl+s" as KI's "ctrl-alt-shift-k ctrl-s".
fn vs_keys(s: &str) -> String {
    s.to_lowercase()
        .split_whitespace()
        .map(|press| {
            let parts: Vec<&str> = press.split('+').collect();
            let (mods, key) = parts.split_at(parts.len() - 1);
            let has = |m: &[&str]| mods.iter().any(|x| m.contains(x));
            let mut out = String::new();
            for (on, p) in [
                (has(&["ctrl"]), "ctrl-"),
                (has(&["alt"]), "alt-"),
                (has(&["shift"]), "shift-"),
                (has(&["cmd", "meta", "win"]), "win-"),
            ] {
                if on {
                    out += p;
                }
            }
            out + key[0]
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What an extension adds to menus: rows that run a command, or open a submenu of its own.
fn declared_menus(e: &exthost::Ext) -> Vec<MenuEntry> {
    let c = &e.manifest["contributes"];
    let named = |list: &str, key: &str, id: &str, field: &str| {
        c[list].as_array().into_iter().flatten().find(|x| x[key] == id).and_then(|x| x[field].as_str()).map(String::from)
    };
    let mut out = vec![];
    for (menu, list) in c["menus"].as_object().into_iter().flatten() {
        if menu == "commandPalette" {
            continue;
        }
        for m in list.as_array().into_iter().flatten() {
            let cmd = m["command"].as_str().map(String::from);
            let sub = m["submenu"].as_str().map(String::from);
            let title = match (&cmd, &sub) {
                (Some(id), _) => named("commands", "command", id, "title"),
                (_, Some(id)) => named("submenus", "id", id, "label"),
                _ => None,
            };
            let Some(title) = title else {
                continue;
            };
            let icon = cmd.as_deref().and_then(|id| {
                let c = c["commands"].as_array()?.iter().find(|x| x["command"] == id)?;
                let i = c["icon"].as_str().or(c["icon"]["dark"].as_str())?;
                Some(if i.starts_with("$(") { i.to_string() } else { e.dir.join(i).to_string_lossy().to_string() })
            });
            out.push(MenuEntry {
                menu: menu.clone(),
                cmd,
                sub,
                title,
                icon,
                when: m["when"].as_str().map(String::from),
                group: m["group"].as_str().unwrap_or("").into(),
            });
        }
    }
    out
}

/// The commands an extension lists for the palette.
fn declared_commands(e: &exthost::Ext) -> Vec<(String, String)> {
    let hidden: Vec<&str> = e
        .manifest
        .pointer("/contributes/menus/commandPalette")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m["when"] == "false")
        .filter_map(|m| m["command"].as_str())
        .collect();
    e.manifest
        .pointer("/contributes/commands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let id = c["command"].as_str()?;
            if hidden.contains(&id) {
                return None;
            }
            let title = c["title"].as_str()?;
            Some((
                id.to_string(),
                match c["category"].as_str() {
                    Some(cat) => format!("{cat}: {title}"),
                    None => title.to_string(),
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_providers() {
        // A Path Intellisense answer: a file suggestion replacing nothing at line 6, col 8.
        let i = json!({ "a": "readme.md", "b": 20, "e": "b_readme.md", "h": "readme.md",
                        "j": { "startLineNumber": 6, "startColumn": 8, "endLineNumber": 6, "endColumn": 8 } });
        let item = &lsp::completion_items(&json!([suggestion(&i, &Value::Null)]))[0];
        assert_eq!((item.label.as_str(), item.insert.as_str()), ("readme.md", "readme.md"));
        assert_eq!((item.kind, item.edit_start), (17, Some((5, 7)))); // File, 0-based
        // Snippets keep their syntax; a label object gives its label.
        let s = suggestion(&json!({ "a": { "label": "fn" }, "h": "fn $1()", "i": 4 }), &json!({}));
        assert_eq!((s["label"].as_str(), s["insertTextFormat"].as_u64()), (Some("fn"), Some(2)));
        let sel = json!([{ "$serialized": true, "language": "css" }, { "language": "*", "scheme": "untitled" }]);
        assert!(selects(&sel, "css"));
        assert!(!selects(&sel, "markdown"));
        assert!(selects(&json!([{ "pattern": "**" }]), "markdown"));
        assert_eq!(vs_keys("Ctrl+Shift+Alt+K Ctrl+S"), "ctrl-alt-shift-k ctrl-s");
        assert_eq!(vs_keys("cmd+enter"), "win-enter");
    }
}

/// VS Code's window commands extensions call, as KI's own.
fn vscode_cmd(id: &str) -> Option<Cmd> {
    Some(match id {
        "workbench.action.files.save" => Cmd::Save,
        "workbench.action.files.saveAll" => Cmd::SaveAll,
        "workbench.action.files.saveAs" => Cmd::SaveAs,
        "workbench.action.files.revert" => Cmd::RevertFile,
        "workbench.action.files.newUntitledFile" => Cmd::NewFile,
        "workbench.action.files.openFile" => Cmd::OpenFile,
        "workbench.action.files.openFolder" | "vscode.openFolder" => Cmd::OpenFolder,
        "workbench.action.closeActiveEditor" => Cmd::CloseTab,
        "workbench.action.closeAllEditors" => Cmd::CloseAll,
        "workbench.action.nextEditor" => Cmd::NextTab,
        "workbench.action.previousEditor" => Cmd::PrevTab,
        "workbench.action.splitEditor" => Cmd::SplitEditor,
        "workbench.action.quickOpen" => Cmd::QuickOpen,
        "workbench.action.showCommands" => Cmd::Palette,
        "workbench.action.openSettings" | "workbench.action.openGlobalSettings" => Cmd::Settings,
        "workbench.action.openSettingsJson" => Cmd::SettingsJson,
        "workbench.action.openGlobalKeybindings" => Cmd::Shortcuts,
        "workbench.action.toggleSidebarVisibility" => Cmd::ToggleSidebar,
        "workbench.action.newWindow" => Cmd::NewWindow,
        "workbench.action.gotoLine" => Cmd::GoToLine,
        "workbench.action.gotoSymbol" => Cmd::GoToSymbol,
        "workbench.action.showAllSymbols" => Cmd::ProjectSymbol,
        "workbench.action.terminal.new" => Cmd::NewTerminal,
        "workbench.action.terminal.toggleTerminal" | "workbench.action.terminal.focus" => Cmd::Terminal,
        "workbench.action.terminal.split" => Cmd::SplitTerminal,
        "workbench.action.terminal.kill" => Cmd::CloseTerminal,
        "workbench.action.zoomIn" => Cmd::ZoomIn,
        "workbench.action.zoomOut" => Cmd::ZoomOut,
        "workbench.action.zoomReset" => Cmd::ZoomReset,
        "workbench.action.navigateBack" => Cmd::NavBack,
        "workbench.action.navigateForward" => Cmd::NavForward,
        "workbench.action.problems.focus" | "workbench.actions.view.problems" => Cmd::Problems,
        "workbench.view.explorer" => Cmd::ShowFiles,
        "workbench.view.search" | "workbench.action.findInFiles" => Cmd::ShowSearch,
        "workbench.view.scm" => Cmd::ShowGit,
        "workbench.view.extensions" => Cmd::ShowExtensions,
        "workbench.view.debug" => Cmd::ShowDebug,
        "workbench.action.debug.start" => Cmd::StartDebug,
        "workbench.action.debug.stop" => Cmd::StopDebug,
        "editor.action.formatDocument" => Cmd::Format,
        "editor.action.rename" => Cmd::Rename,
        "editor.action.quickFix" => Cmd::QuickFix,
        "editor.action.revealDefinition" | "editor.action.goToDefinition" => Cmd::GoToDefinition,
        "editor.action.goToReferences" | "references-view.findReferences" => Cmd::FindReferences,
        "editor.action.triggerSuggest" => Cmd::Complete,
        "editor.action.triggerParameterHints" => Cmd::SignatureHelp,
        "editor.action.commentLine" => Cmd::ToggleComment,
        "editor.action.marker.next" => Cmd::NextProblem,
        "editor.action.marker.prev" => Cmd::PrevProblem,
        "editor.action.toggleWordWrap" => Cmd::ToggleWordWrap,
        "editor.fold" => Cmd::Fold,
        "editor.unfold" => Cmd::Unfold,
        "editor.foldAll" => Cmd::FoldAll,
        "editor.unfoldAll" => Cmd::UnfoldAll,
        "undo" => Cmd::Undo,
        "redo" => Cmd::Redo,
        "markdown.showPreview" | "markdown.showPreviewToSide" => Cmd::MarkdownPreview,
        "git.checkout" => Cmd::SwitchBranch,
        _ => return None,
    })
}

#[test]
fn vscode_window_commands_map_to_ki() {
    assert_eq!(vscode_cmd("workbench.action.files.save"), Some(Cmd::Save));
    assert_eq!(vscode_cmd("editor.action.formatDocument"), Some(Cmd::Format));
    assert_eq!(vscode_cmd("nope"), None);
}
