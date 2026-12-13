//! The window's side of VS Code extensions: starts the extension host (`exthost.rs`) for the
//! installed extensions with code, answers what they ask, and shows their messages, status
//! bar items and commands.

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
        let x = &mut self.exthost;
        if std::mem::take(&mut x.want) {
            x.host = None;
            x.items.clear();
            let exts = if self.no_folder { vec![] } else { openvsx::code_extensions() };
            x.commands = exts.iter().flat_map(declared_commands).collect();
            if exts.is_empty() {
                x.getting = None;
                return true;
            }
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || tx.send(servers::exthost()));
            x.getting = Some(rx);
            self.status = Some("Getting the extension host (once, about 80 MB)…".into());
        }
        if let Some(rx) = &x.getting {
            match rx.try_recv() {
                Ok(r) => {
                    x.getting = None;
                    let log = settings::data_dir().join("exthost.log");
                    match r.and_then(|dir| exthost::Host::start(&dir, &self.root, &openvsx::code_extensions(), &log)) {
                        Ok(h) => {
                            x.host = Some(h);
                            self.status = None;
                        }
                        Err(e) => self.status = Some(format!("Extensions could not start: {e}").into()),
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
            self.status = Some(format!("The extension host stopped (see {})", settings::data_dir().join("exthost.log").display()).into());
            return true;
        }
        let evs = h.poll();
        let mut changed = false;
        for ev in evs {
            if let exthost::Event::Call { req, service, method, args } = ev {
                changed |= self.exthost_call(req, &service, &method, &args);
            }
        }
        changed
    }

    /// Answers one call from the host. True if anything shows differently.
    fn exthost_call(&mut self, req: u32, service: &str, method: &str, args: &[Value]) -> bool {
        if std::env::var_os("KI_EXTHOST_TRACE").is_some() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(settings::data_dir().join("exthost.log")) {
                let _ = writeln!(f, "<- {service}.{method} {}", Value::Array(args.to_vec()).to_string().chars().take(300).collect::<String>());
            }
        }
        let x = &mut self.exthost;
        let s = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or("").to_string();
        let mut answer = None;
        let mut changed = false;
        match (service, method) {
            ("MainThreadWindow", "$getInitialState") => answer = Some(json!({ "isFocused": true, "isActive": true })),
            ("MainThreadChatSkills", "$getTools") => answer = Some(json!([])),
            ("MainThreadMessageService", "$showMessage") => {
                // Severity: 1 info, 2 warning, 3 error. The answer waits for a click.
                let from = args.get(2).and_then(|o| o.pointer("/source/label")).and_then(Value::as_str).unwrap_or("Extension").to_string();
                let buttons = args
                    .get(3)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|b| Some((b["title"].as_str()?.to_string(), b["handle"].as_i64()?)))
                    .collect();
                x.notes.push(ExtNote { req, from, text: s(1), error: args.first().and_then(Value::as_i64) == Some(3), buttons });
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
            ("MainThreadStatusBar", "$disposeEntry") => {
                x.items.retain(|i| i.entry != s(0));
                changed = true;
            }
            ("MainThreadErrors", "$onUnexpectedError") | ("MainThreadConsole", "$logExtensionHostMessage") => {
                let line = format!("{service}.{method} {}\n", Value::Array(args.to_vec()));
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(settings::data_dir().join("exthost.log")) {
                    let _ = f.write_all(line.as_bytes());
                }
            }
            _ => {}
        }
        if let Some(h) = &mut x.host {
            h.reply(req, answer);
        }
        changed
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
                        pill_button(ElementId::NamedInteger(format!("ext-note-{i}").into(), k as u64), title.clone(), k == 0)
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
                            .child(div().pt(u(1.)).child(icon_sized("info", if n.error { DIAG_ERROR } else { FOCUS }, 16.)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(u(4.))
                                    .child(div().text_color(rgba(TEXT)).child(n.text.clone()))
                                    .child(div().text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3)).child(format!("Source: {}", n.from))),
                            )
                            .child(icon_button(ElementId::NamedInteger("ext-note-x".into(), i as u64), "x").size(u(22.)).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.ext_note_done(i, None);
                                    cx.notify();
                                },
                            ))),
                    )
                    .when(!n.buttons.is_empty(), |d| d.child(row))
                    .into_any_element()
            })
            .collect()
    }

    /// An extension's status bar item: its codicons and text; a click runs its command.
    pub(crate) fn ext_status_item(&self, i: usize, it: &StatusItem, cx: &mut Context<Self>) -> AnyElement {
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
                    svg().path(format!("codicon/{}.svg", icon_name.unwrap_or_default())).size(u(14.)).flex_none().text_color(rgba(TEXT_3)),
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
            d = d.cursor_pointer().hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT))).on_click(cx.listener(move |this, _, _, cx| {
                this.ext_command(&c);
                cx.notify();
            }));
        }
        d.into_any_element()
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
            Some((id.to_string(), match c["category"].as_str() {
                Some(cat) => format!("{cat}: {title}"),
                None => title.to_string(),
            }))
        })
        .collect()
}
