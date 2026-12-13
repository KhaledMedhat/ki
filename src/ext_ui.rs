//! The window's side of VS Code extensions: starts the extension host (`exthost.rs`) for the
//! installed extensions with code, answers what they ask, and shows their messages, status
//! bar items and commands.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;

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
            x.registered.clear();
            x.context.clear();
            if exts.is_empty() {
                x.getting = None;
                return true;
            }
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || tx.send(servers::exthost()));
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
                            self.status = Some(format!("Extensions could not start: {e}").into())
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
                    self.open(p);
                    self.exthost_sync();
                    answer = self.exthost.editor.as_ref().map(|e| json!(e.0));
                }
                changed = true;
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
                x.providers.push(Provider {
                    handle: args.first().and_then(Value::as_u64).unwrap_or(0),
                    feature,
                    selector: args.get(1).cloned().unwrap_or(Value::Null),
                    triggers,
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

    /// Runs an extension command picked in the palette or the status bar.
    pub(crate) fn ext_command(&mut self, id: &str) {
        match &mut self.exthost.host {
            Some(h) => h.run_command(id),
            None => self.status = Some("Extensions are still starting".into()),
        }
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
                    return text(&self.when_value(k.trim())) != v.trim().trim_matches('\'');
                }
                if let Some((k, v)) = t.split_once("==") {
                    return text(&self.when_value(k.trim())) == v.trim().trim_matches('\'');
                }
                match t.strip_prefix('!') {
                    Some(k) => !truthy(&self.when_value(k.trim())),
                    None => truthy(&self.when_value(t)),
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

    /// Whether a provider of `f` has yet to answer.
    pub(crate) fn ext_waiting(&self, f: Feature) -> bool {
        self.exthost.pending.values().any(|p| match p {
            Pending::Complete(..) => f == Feature::Complete,
            Pending::Hover(_) => f == Feature::Hover,
            Pending::Actions(_) | Pending::Resolve(_) => f == Feature::Actions,
            Pending::Format(..) => f == Feature::Format,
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

    /// Formats the active file `path` with the first extension that formats it.
    pub(crate) fn ext_format(&mut self, path: &Path, at: u64, save: bool) -> bool {
        if self.active_tab().and_then(Tab::path) != Some(path) {
            return false;
        }
        let Some(&handle) = self.ext_providers(Feature::Format, path).first() else {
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
            self.exthost_sync();
            let mut args = vec![json!(id)];
            args.extend(x["command"]["arguments"].as_array().cloned().unwrap_or_default());
            if let Some(h) = &mut self.exthost.host {
                h.call("ExtHostCommands", "$executeContributedCommand", Value::Array(args));
            }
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

/// The commands an extension lists for the palette.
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
