//! AI completions from GitHub Copilot's language server, signed in with the user's own
//! GitHub account (Copilot Free works): KI hosts no AI. Grey ghost text after the caret at
//! the end of a line; Tab takes it, Esc or any other key drops it.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

/// A suggestion on screen: for this file at this edit and caret.
pub(crate) struct Ghost {
    pub path: PathBuf,
    pub edits: u64,
    pub at: Pos,
    /// Text that goes in at the caret (the part of the suggestion not typed yet).
    pub text: String,
    /// What it replaces: `start..end` of the line, with the full suggestion.
    start: Pos,
    end: Pos,
    insert: String,
    item: Value,
}

#[derive(Default)]
pub(crate) struct Copilot {
    client: Option<lsp::Client>,
    starting: Option<mpsc::Receiver<Result<servers::Cmd, String>>>,
    /// The server's word on it: "Normal", "Error" (signed out), "Warning", "Inactive".
    pub kind: String,
    pub message: String,
    /// Edits sent per file.
    sent: HashMap<PathBuf, u64>,
    sign_in: Option<u64>,
    sign_out: Option<u64>,
    /// Sign in once the server is up.
    want_sign_in: bool,
    asked: Option<(u64, PathBuf, u64, Pos)>,
    pub ghost: Option<Ghost>,
    /// The caret and edits last seen, and when a suggestion is due for them.
    seen: Option<(PathBuf, u64, Pos)>,
    due: Option<Instant>,
}

/// The marker that the user turned Copilot on (signed in once): it starts with KI then.
fn marker() -> PathBuf {
    settings::config_dir().join("copilot-on")
}

impl Ki {
    pub(crate) fn copilot_running(&self) -> bool {
        self.copilot.client.is_some() || self.copilot.starting.is_some()
    }

    /// Starts the server (downloading it once) if the user has turned it on.
    pub(crate) fn copilot_start(&mut self) {
        if self.copilot_running() || !self.settings.on(settings::Key::AiComplete) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(servers::copilot());
        });
        self.copilot.starting = Some(rx);
        if !servers::copilot_ready() {
            self.status = Some("Getting GitHub Copilot (once)…".into());
        }
    }

    pub(crate) fn copilot_sign_in(&mut self) {
        if !self.settings.on(settings::Key::AiComplete) {
            self.change_setting(settings::Key::AiComplete, 1.);
        }
        let _ = std::fs::write(marker(), "1");
        self.copilot.want_sign_in = true;
        self.copilot_start();
        self.copilot_ask_sign_in();
    }

    fn copilot_ask_sign_in(&mut self) {
        if let Some(c) = self.copilot.client.as_mut().filter(|c| c.ready)
            && std::mem::take(&mut self.copilot.want_sign_in)
        {
            self.copilot.sign_in = Some(c.request("signIn", json!({})));
        }
    }

    pub(crate) fn copilot_sign_out(&mut self) {
        let _ = std::fs::remove_file(marker());
        if let Some(c) = &mut self.copilot.client {
            self.copilot.sign_out = Some(c.request("signOut", json!({})));
        }
        self.copilot.ghost = None;
    }

    /// Turns AI completions off (stopping the server) or back on.
    pub(crate) fn copilot_toggle(&mut self) {
        let on = !self.settings.on(settings::Key::AiComplete);
        self.change_setting(settings::Key::AiComplete, if on { 1. } else { 0. });
        if on {
            self.copilot_start();
        } else {
            self.copilot = Copilot::default();
        }
        self.status = Some(if on { "AI completions are on" } else { "AI completions are off" }.into());
    }

    /// The ghost text, if it still fits the caret and the text.
    pub(crate) fn ghost(&self) -> Option<&Ghost> {
        let g = self.copilot.ghost.as_ref()?;
        let t = self.active_tab()?;
        let b = t.buf()?;
        (t.path() == Some(&g.path) && b.edits == g.edits && b.cur == g.at && b.sel().is_none()).then_some(g)
    }

    /// Tab with a suggestion showing: puts it in (one undo step). True if it did.
    pub(crate) fn copilot_accept(&mut self) -> bool {
        if self.ghost().is_none() {
            return false;
        }
        let Some(g) = self.copilot.ghost.take() else { return false };
        let Some(b) = self.buf_mut() else { return false };
        let insert = if b.crlf { g.insert.replace("\r\n", "\n") } else { g.insert.clone() };
        b.replace_text(g.start, g.end, &insert);
        if let Some(c) = &mut self.copilot.client
            && let Some(cmd) = g.item.get("command").filter(|c| c.is_object())
        {
            c.request("workspace/executeCommand", json!({ "command": cmd["command"], "arguments": cmd["arguments"] }));
        }
        self.reveal_cursor();
        true
    }

    /// Esc with a suggestion showing drops it. True if one was showing.
    pub(crate) fn copilot_dismiss(&mut self) -> bool {
        self.ghost().is_some() && self.copilot.ghost.take().is_some()
    }

    pub(crate) fn copilot_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        if self.copilot.client.is_none() && self.copilot.starting.is_none() && marker().is_file() && self.settings.on(settings::Key::AiComplete) {
            self.copilot_start();
        }
        if let Some(r) = self.copilot.starting.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.copilot.starting = None;
            changed = true;
            let started = r.and_then(|cmd| {
                let init = json!({
                    "editorInfo": { "name": "KI", "version": env!("CARGO_PKG_VERSION") },
                    "editorPluginInfo": { "name": "KI Copilot", "version": env!("CARGO_PKG_VERSION") },
                });
                lsp::Client::start_with(&cmd.program, &cmd.args, &self.root, init)
            });
            match started {
                Ok(c) => {
                    self.copilot.client = Some(c);
                    if self.status.as_ref().is_some_and(|s| s.contains("Copilot")) {
                        self.status = None;
                    }
                }
                Err(e) => self.status = Some(format!("GitHub Copilot could not start: {e}").into()),
            }
        }
        let Some(c) = self.copilot.client.as_mut() else { return changed };
        if !c.alive() {
            self.copilot.client = None;
            self.copilot.kind = "Error".into();
            self.copilot.message = "GitHub Copilot stopped".into();
            return true;
        }
        let msgs = c.poll();
        for m in msgs {
            changed = true;
            match m {
                lsp::Msg::Note { method, params } => match method.as_str() {
                    "initialized" => {
                        if let Some(c) = &mut self.copilot.client {
                            c.notify("workspace/didChangeConfiguration", json!({ "settings": {} }));
                        }
                        self.copilot_ask_sign_in();
                    }
                    "didChangeStatus" => {
                        let was = std::mem::take(&mut self.copilot.kind);
                        self.copilot.kind = params["kind"].as_str().unwrap_or("Normal").to_string();
                        self.copilot.message = params["message"].as_str().unwrap_or_default().to_string();
                        if was == "Error" && self.copilot.kind == "Normal" {
                            self.status = Some("GitHub Copilot is on: suggestions show as you type, Tab takes one".into());
                        }
                    }
                    "window/showDocument" => {
                        if let Some(u) = params["uri"].as_str().filter(|u| u.starts_with("https://")) {
                            cx.open_url(u);
                        }
                    }
                    "window/showMessageRequest" | "window/showMessage" => {
                        if let Some(t) = params["message"].as_str() {
                            self.status = Some(format!("Copilot: {t}").into());
                        }
                    }
                    _ => {}
                },
                lsp::Msg::Reply { id, result } => {
                    if Some(id) == self.copilot.sign_in {
                        self.copilot.sign_in = None;
                        self.copilot_signed_in(result, cx);
                    } else if Some(id) == self.copilot.sign_out {
                        self.copilot.sign_out = None;
                        self.copilot.kind = "Error".into();
                        self.status = Some("Signed out of GitHub Copilot".into());
                    } else if let Some((want, path, edits, at)) = self.copilot.asked.clone()
                        && want == id
                    {
                        self.copilot.asked = None;
                        self.copilot_got(path, edits, at, &result);
                    }
                }
            }
        }
        // A pause in typing at the end of a line asks for a suggestion.
        let now = self.active_tab().and_then(|t| Some((t.path()?.to_path_buf(), t.buf()?.edits, t.buf()?.cur)));
        if now != self.copilot.seen {
            self.copilot.seen = now.clone();
            let typed = now.as_ref().is_some_and(|(p, e, _)| self.copilot.sent.get(p).is_some_and(|s| s != e) || !self.copilot.sent.contains_key(p));
            self.copilot.due = typed.then(|| Instant::now() + Duration::from_millis(300));
        }
        if self.copilot.due.is_some_and(|d| Instant::now() >= d) {
            self.copilot.due = None;
            self.copilot_ask();
        }
        changed
    }

    fn copilot_signed_in(&mut self, result: Value, cx: &mut Context<Self>) {
        let Some(code) = result["userCode"].as_str().map(str::to_string) else {
            // Already signed in.
            self.status = Some(match result["user"].as_str() {
                Some(u) => format!("GitHub Copilot is on, signed in as {u}"),
                None => "GitHub Copilot is on".into(),
            }.into());
            return;
        };
        let cmd = result["command"].clone();
        let detail = format!("Your one-time code is {code}. Continue copies it and opens GitHub in your browser: paste it there and approve. Copilot Free works.");
        self.ask("Sign in to GitHub Copilot".into(), Some(&detail), vec!["Continue", "Cancel"], false, cx, move |this, i, _, cx| {
            if i != 0 {
                return;
            }
            cx.write_to_clipboard(ClipboardItem::new_string(code));
            if let Some(c) = &mut this.copilot.client {
                c.request("workspace/executeCommand", json!({ "command": cmd["command"], "arguments": cmd["arguments"] }));
            }
            this.status = Some("Waiting for GitHub: approve the code in your browser…".into());
        });
    }

    /// Asks for a suggestion at the caret, when it sits at the end of its line.
    fn copilot_ask(&mut self) {
        if self.copilot.kind == "Error" || self.intel_completion_open() {
            return;
        }
        let tab_size = self.settings.get(settings::Key::TabSize) as usize;
        let Some(t) = self.active_tab() else { return };
        let (Some(path), Some(b)) = (t.path().map(Path::to_path_buf), t.buf()) else { return };
        if b.readonly || b.sel().is_some() || !b.extra.is_empty() {
            return;
        }
        let line = &b.lines[b.cur.row].text;
        let rest: String = line.chars().skip(b.cur.col).collect();
        if !rest.trim().is_empty() {
            return;
        }
        let (edits, at, text) = (b.edits, b.cur, b.text_lf());
        let c16 = lsp::col16(line, at.col);
        let uri = lsp::uri(&path);
        let Some(c) = self.copilot.client.as_mut().filter(|c| c.ready) else { return };
        match self.copilot.sent.get(&path) {
            Some(&e) if e == edits => {}
            Some(_) => c.notify("textDocument/didChange", json!({ "textDocument": { "uri": uri, "version": edits }, "contentChanges": [{ "text": text }] })),
            None => c.notify("textDocument/didOpen", json!({ "textDocument": { "uri": uri, "languageId": servers::language_id(&path), "version": edits, "text": text } })),
        }
        self.copilot.sent.insert(path.clone(), edits);
        c.notify("textDocument/didFocus", json!({ "textDocument": { "uri": uri } }));
        let id = c.request(
            "textDocument/inlineCompletion",
            json!({
                "textDocument": { "uri": uri, "version": edits },
                "position": { "line": at.row, "character": c16 },
                "context": { "triggerKind": 2 },
                "formattingOptions": { "tabSize": tab_size, "insertSpaces": true },
            }),
        );
        self.copilot.asked = Some((id, path, edits, at));
    }

    fn copilot_got(&mut self, path: PathBuf, edits: u64, at: Pos, result: &Value) {
        let Some(item) = result["items"].as_array().and_then(|v| v.first()).cloned() else { return };
        let Some(b) = self.active_tab().filter(|t| t.path() == Some(&path)).and_then(Tab::buf) else { return };
        if b.edits != edits || b.cur != at {
            return;
        }
        let insert = item["insertText"].as_str().unwrap_or_default().replace("\r\n", "\n");
        let line = &b.lines[at.row].text;
        let (sl, sc) = lsp::pos(&item["range"]["start"]);
        let (el, ec) = lsp::pos(&item["range"]["end"]);
        if sl != at.row || el != at.row {
            return;
        }
        let (s, e) = (lsp::col_from16(line, sc), lsp::col_from16(line, ec));
        // What is already typed of it, from the range's start to the caret.
        let typed: String = line.chars().skip(s).take(at.col.saturating_sub(s)).collect();
        let Some(text) = insert.strip_prefix(&typed).map(str::to_string).filter(|t| !t.trim().is_empty()) else { return };
        if let Some(c) = &mut self.copilot.client {
            c.notify("textDocument/didShowCompletion", json!({ "item": item }));
        }
        self.copilot.ghost = Some(Ghost { path, edits, at, text, start: Pos::new(at.row, s), end: Pos::new(at.row, e.max(at.col)), insert, item });
    }

    /// The status bar's Copilot item: its state, and a menu on click.
    pub(crate) fn copilot_item(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.copilot_running() && !marker().is_file() {
            return None;
        }
        let (colour, tip_text) = match self.copilot.kind.as_str() {
            _ if self.copilot.starting.is_some() => (TEXT_3, "GitHub Copilot is starting".to_string()),
            "Error" => (DIAG_WARN, "GitHub Copilot: not signed in".to_string()),
            "Warning" => (DIAG_WARN, format!("GitHub Copilot: {}", self.copilot.message)),
            "Inactive" => (TEXT_3, "GitHub Copilot is off for this file".to_string()),
            _ => (TEXT_2, "GitHub Copilot: suggestions as you type, Tab takes one".to_string()),
        };
        Some(
            div()
                .id("copilot-item")
                .flex()
                .flex_none()
                .items_center()
                .gap(u(5.))
                .cursor_pointer()
                .hover(|s| s.text_color(rgba(TEXT_STRONG)))
                .tooltip(tip(tip_text, None))
                .child(icon_sized("sparkles", colour, 13.))
                .child("Copilot")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                        let signed_out = this.copilot.kind == "Error" || this.copilot.client.is_none();
                        let first = if signed_out { MenuItem::Cmd(Cmd::CopilotSignIn) } else { MenuItem::Cmd(Cmd::CopilotSignOut) };
                        this.ctx_menu = Some((vec![first, MenuItem::Cmd(Cmd::CopilotToggle)], ev.position - point(px(0.), u(70.))));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .into_any_element(),
        )
    }
}
