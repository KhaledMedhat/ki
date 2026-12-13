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
            let exts = if self.no_folder {
                vec![]
            } else {
                openvsx::code_extensions()
            };
            x.commands = exts.iter().flat_map(declared_commands).collect();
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
                    match r.and_then(|dir| {
                        exthost::Host::start(&dir, &self.root, &openvsx::code_extensions(), &log)
                    }) {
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
            if let exthost::Event::Call {
                req,
                service,
                method,
                args,
            } = ev
            {
                changed |= self.exthost_call(req, &service, &method, &args);
            }
        }
        changed
    }

    /// Answers one call from the host. True if anything shows differently.
    fn exthost_call(&mut self, req: u32, service: &str, method: &str, args: &[Value]) -> bool {
        if std::env::var_os("KI_EXTHOST_TRACE").is_some() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(settings::data_dir().join("exthost.log"))
            {
                let _ = writeln!(
                    f,
                    "<- {service}.{method} {}",
                    Value::Array(args.to_vec())
                        .to_string()
                        .chars()
                        .take(300)
                        .collect::<String>()
                );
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
                // Text edits by file; creating, renaming and deleting files is not done yet.
                let mut by_file: serde_json::Map<String, Value> = serde_json::Map::new();
                for e in args
                    .first()
                    .and_then(|d| d["edits"].as_array())
                    .into_iter()
                    .flatten()
                {
                    if let (Some(p), Some(te)) = (path_of(&e["resource"]), e.get("textEdit")) {
                        let list = by_file.entry(lsp::uri(&p)).or_insert_with(|| json!([]));
                        list.as_array_mut()
                            .unwrap()
                            .push(lsp_edit(&te["range"], &te["text"]));
                    }
                }
                self.apply_workspace_edit(&json!({ "changes": by_file }), None);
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
