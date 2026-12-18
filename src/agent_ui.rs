//! The agent panel: threads (one conversation with one agent each, kept between runs),
//! the log of turns, and the composer.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{FontStyle, InteractiveText};
use serde_json::Value;

use super::*;
use agent::{Limit, Step};
use markdown::{Block, Kind, Mark, Rich};

/// A line in the agent conversation.
enum AgentMsg {
    User(String),
    /// Pictures the user attached to the message after it.
    Images(Vec<PathBuf>),
    Text(String),
    Tool(Step),
    Error(String),
    /// The end of a turn.
    End(Turn),
}

/// How a turn went.
#[derive(Clone, Debug, Default, PartialEq)]
struct Turn {
    secs: u64,
    /// When it ended, in unix seconds.
    at: u64,
    /// Stopped by the user (or by KI closing).
    stopped: bool,
    /// Files it changed, relative to the project, with lines added and removed.
    files: Vec<(String, u32, u32)>,
}

/// What can be folded open in the log, each kept by the index of its message.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Fold {
    Steps,
    Earlier,
    Step,
    AllLines,
    Files,
}

/// One thread: a conversation with one agent.
pub(crate) struct Chat {
    /// When it was made (unix milliseconds): its file's name.
    id: u64,
    provider: agent::Provider,
    /// The model name passed to the agent; empty for its own default.
    model: String,
    /// The model that answered last, as the agent names it.
    answering: String,
    /// How free it is (an index into `agent::MODES`).
    mode: usize,
    title: String,
    msgs: Vec<AgentMsg>,
    /// Files as they were before a message (its index): git trees.
    checkpoints: HashMap<usize, String>,
    session: Option<String>,
    run: Option<agent::Run>,
    /// When the turn in progress began, and the seconds last shown for it.
    began: Instant,
    ticked: u64,
    stopped: bool,
    /// The last text is still being written.
    streaming: bool,
    /// Files changed by the turn in progress.
    files: Vec<(String, u32, u32)>,
    /// Sent when the turn in progress ends.
    queued: Option<(String, Vec<PathBuf>)>,
    /// Finished while another thread was showing.
    unread: bool,
    /// Last activity, in unix seconds.
    at: u64,
    /// Tokens held, of the model's context size (0: not known).
    context: (u64, u64),
    open: HashSet<(Fold, usize)>,
    scroll: ScrollHandle,
}

/// The small menus of the agent panel.
#[derive(Clone, Copy, PartialEq)]
enum AgentPick {
    Model,
    Access,
    Info,
}

/// Files offered for the `@name` being typed.
pub(crate) struct At {
    /// Where the @ is.
    start: usize,
    items: Vec<String>,
    sel: usize,
}

/// The agent panel: its threads, the one showing, and the text being typed.
#[derive(Default)]
pub(crate) struct AgentUi {
    chats: Vec<Chat>,
    /// The thread showing; past the end when none is.
    cur: usize,
    /// The list of threads is showing.
    list: bool,
    /// Where this project's threads are kept.
    dir: PathBuf,
    pub(crate) input: String,
    /// The thread being renamed, and its new name.
    renaming: Option<u64>,
    pub(crate) title: String,
    /// The thread whose delete was clicked once.
    deleting: Option<u64>,
    pick: Option<AgentPick>,
    /// When a click outside last shut the menu, so the chip's own click doesn't reopen it.
    pick_shut: Option<(AgentPick, Instant)>,
    /// Pictures waiting to go with the next message.
    attach: Vec<PathBuf>,
    /// Leave the open file out of the next messages.
    no_file: bool,
    pub(crate) at: Option<At>,
    /// What was last copied, shown as a tick for a moment.
    copied: Option<(String, Instant)>,
    /// The plan's limits, as each agent last reported them.
    limits: Vec<(agent::Provider, Vec<Limit>)>,
    /// Answers already read as markdown, by a hash of their text.
    blocks: RefCell<HashMap<u64, Rc<Vec<Block>>>>,
}

fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// "8s", "1m 12s", "2h 5m".
fn span(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

/// The largest unit of `secs`: "5 min", "3 h", "2 days".
fn rough(secs: u64) -> String {
    match secs {
        0..3600 => format!("{} min", (secs / 60).max(1)),
        3600..86_400 => format!("{} h", secs / 3600),
        86_400..172_800 => "1 day".into(),
        _ => format!("{} days", secs / 86_400),
    }
}

fn ago(at: u64) -> String {
    match now().as_secs().saturating_sub(at) {
        0..60 => "just now".into(),
        s => format!("{} ago", rough(s)),
    }
}

/// "49k", "1.2M".
fn count(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{}k", (n + 500) / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// A tool call's icon and what it did, whichever agent's name it goes by.
fn step_look(name: &str) -> (&'static str, String) {
    let n = name.to_ascii_lowercase();
    let has = |w: &[&str]| w.iter().any(|w| n.contains(w));
    if n.starts_with("mcp__") {
        ("plug", name.rsplit("__").next().unwrap_or(name).to_string())
    } else if has(&["todo", "plan"]) {
        ("symbol-enum", "Plan".into())
    } else if has(&["edit", "replace", "patch"]) {
        ("edit", "Edited".into())
    } else if has(&["write"]) {
        ("file-plus", "Wrote".into())
    } else if has(&["fetch", "web", "url"]) {
        ("globe", "Web".into())
    } else if has(&["bash", "shell", "run", "command"]) {
        ("terminal", "Ran".into())
    } else if has(&["read", "view"]) {
        ("file", "Read".into())
    } else if has(&["grep", "glob", "search", "list", "find"]) || n.starts_with("ls") {
        ("search", "Searched".into())
    } else if has(&["agent", "task"]) {
        ("sparkles", "Helper".into())
    } else {
        ("blocks", name.to_string())
    }
}

/// The agent was not allowed to do this step.
fn needs_ok(s: &Step) -> bool {
    let b = s.body.to_ascii_lowercase();
    s.failed && ["require approval", "requires approval", "requested permission", "permission denied by", "denied permission", "run_shell_command\" not found"].iter().any(|w| b.contains(w))
}

impl AgentMsg {
    fn to_json(&self) -> Value {
        match self {
            AgentMsg::User(t) => json!({ "user": t }),
            AgentMsg::Images(p) => json!({ "images": p }),
            AgentMsg::Text(t) => json!({ "text": t }),
            AgentMsg::Error(t) => json!({ "error": t }),
            AgentMsg::Tool(s) => json!({ "tool": [s.name, s.gist, s.body, s.adds, s.dels, s.failed] }),
            AgentMsg::End(t) => json!({ "end": [t.secs, t.at, t.stopped, t.files] }),
        }
    }

    fn from_json(v: &Value) -> Option<Self> {
        let (k, v) = v.as_object()?.iter().next()?;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let num = |v: &Value| v.as_u64().unwrap_or(0);
        Some(match k.as_str() {
            "user" => AgentMsg::User(text(v)),
            "images" => AgentMsg::Images(v.as_array()?.iter().map(|p| PathBuf::from(text(p))).collect()),
            "text" => AgentMsg::Text(text(v)),
            "error" => AgentMsg::Error(text(v)),
            "tool" => AgentMsg::Tool(Step {
                id: String::new(),
                name: text(&v[0]),
                gist: text(&v[1]),
                body: text(&v[2]),
                adds: num(&v[3]) as u32,
                dels: num(&v[4]) as u32,
                failed: v[5] == true,
            }),
            "end" => AgentMsg::End(Turn {
                secs: num(&v[0]),
                at: num(&v[1]),
                stopped: v[2] == true,
                files: v[3].as_array()?.iter().map(|f| (text(&f[0]), num(&f[1]) as u32, num(&f[2]) as u32)).collect(),
            }),
            _ => return None,
        })
    }
}

impl Chat {
    fn new(provider: agent::Provider, model: String, mode: usize) -> Self {
        Self {
            id: now().as_millis() as u64,
            provider,
            model,
            answering: String::new(),
            mode,
            title: String::new(),
            msgs: vec![],
            checkpoints: HashMap::new(),
            session: None,
            run: None,
            began: Instant::now(),
            ticked: 0,
            stopped: false,
            streaming: false,
            files: vec![],
            queued: None,
            unread: false,
            at: now().as_secs(),
            context: (0, 0),
            open: HashSet::new(),
            scroll: ScrollHandle::new(),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "provider": self.provider.id(), "model": self.model, "answering": self.answering, "mode": self.mode,
            "title": self.title, "session": self.session, "at": self.at, "context": self.context,
            "msgs": self.msgs.iter().map(AgentMsg::to_json).collect::<Vec<_>>(),
            "checkpoints": self.checkpoints.iter().map(|(i, t)| json!([i, t])).collect::<Vec<_>>(),
        })
    }

    fn from_json(id: u64, v: &Value) -> Option<Self> {
        let provider = agent::PROVIDERS.into_iter().find(|p| v["provider"] == p.id())?;
        let mut c = Chat::new(provider, v["model"].as_str()?.to_string(), (v["mode"].as_u64()? as usize).min(agent::MODES.len() - 1));
        c.id = id;
        c.answering = v["answering"].as_str().unwrap_or_default().to_string();
        c.title = v["title"].as_str()?.to_string();
        c.session = v["session"].as_str().map(String::from);
        c.at = v["at"].as_u64()?;
        c.context = (v["context"][0].as_u64().unwrap_or(0), v["context"][1].as_u64().unwrap_or(0));
        c.msgs = v["msgs"].as_array()?.iter().filter_map(AgentMsg::from_json).collect();
        c.checkpoints = v["checkpoints"].as_array().into_iter().flatten().filter_map(|x| Some((x[0].as_u64()? as usize, x[1].as_str()?.to_string()))).collect();
        // KI closed in the middle of a turn.
        if !matches!(c.msgs.last()?, AgentMsg::End(_)) {
            c.msgs.push(AgentMsg::End(Turn { at: c.at, stopped: true, ..Default::default() }));
        }
        Some(c)
    }

    /// Writes the thread to `dir`.
    fn save(&self, dir: &Path) -> std::io::Result<()> {
        if self.msgs.is_empty() {
            return Ok(());
        }
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(format!("{}.json", self.id)), self.to_json().to_string())
    }

    /// Where each turn starts: a user message, or the pictures before it.
    fn turns(&self) -> Vec<Range<usize>> {
        let mut starts: Vec<usize> = (0..self.msgs.len())
            .filter(|&i| match &self.msgs[i] {
                AgentMsg::Images(_) => true,
                AgentMsg::User(_) => i == 0 || !matches!(self.msgs[i - 1], AgentMsg::Images(_)),
                _ => false,
            })
            .collect();
        starts.push(self.msgs.len());
        starts.windows(2).map(|w| w[0]..w[1]).collect()
    }

    fn at_bottom(&self) -> bool {
        self.scroll.offset().y - px(40.) <= -self.scroll.max_offset().y
    }

    /// The whole conversation as markdown.
    fn markdown(&self) -> String {
        let parts = self.msgs.iter().filter_map(|m| match m {
            AgentMsg::User(t) => Some(format!("**You:** {t}")),
            AgentMsg::Text(t) => Some(t.clone()),
            AgentMsg::Tool(s) => Some(format!("- {} `{}`", step_look(&s.name).1, s.gist)),
            AgentMsg::Error(e) => Some(format!("> {e}")),
            _ => None,
        });
        format!("# {}\n\n{}\n", self.title, parts.collect::<Vec<_>>().join("\n\n"))
    }

    /// Adds the files this turn's commands changed, which the agent does not report.
    // ponytail: by git and file times, so a file you save yourself while a command runs counts too.
    fn shell_files(&mut self, root: &Path) {
        let ran = self.msgs.iter().rev().take_while(|m| !matches!(m, AgentMsg::User(_)));
        if !ran.into_iter().any(|m| matches!(m, AgentMsg::Tool(s) if step_look(&s.name).0 == "terminal")) {
            return;
        }
        for c in git::status(root).changes.into_iter().take(500) {
            let at = std::fs::metadata(root.join(&c.path)).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
            if at.is_some_and(|t| t.as_secs() >= self.at) && !self.files.iter().any(|f| f.0 == c.path) {
                self.files.push((c.path, 0, 0));
            }
        }
    }

    /// Takes in one event of the turn in progress. `rel` makes a path relative to the project.
    fn take(&mut self, e: agent::Event, rel: &dyn Fn(&str) -> String) {
        use agent::Event;
        let streaming = std::mem::take(&mut self.streaming);
        match e {
            Event::Session(s) => self.session = Some(s),
            Event::Model(m) => self.answering = m,
            Event::Context(used, size) => {
                if used > 0 {
                    self.context.0 = used;
                }
                if size > 0 {
                    self.context.1 = size;
                }
                self.streaming = streaming;
            }
            Event::Delta(t) => {
                match self.msgs.last_mut() {
                    Some(AgentMsg::Text(last)) if streaming => last.push_str(&t),
                    _ => self.msgs.push(AgentMsg::Text(t.trim_start().to_string())),
                }
                self.streaming = true;
            }
            Event::Text(t) => match self.msgs.last_mut() {
                // The whole of what was streamed.
                Some(AgentMsg::Text(last)) if streaming => *last = t.trim().to_string(),
                _ if t.trim().is_empty() => {}
                _ => self.msgs.push(AgentMsg::Text(t.trim().to_string())),
            },
            Event::Tool(mut s) => {
                s.gist = rel(&s.gist);
                // Some agents report a step again as it goes on.
                let same = self.msgs.iter_mut().rev().take_while(|m| !matches!(m, AgentMsg::User(_))).find_map(|m| match m {
                    AgentMsg::Tool(o) if !s.id.is_empty() && o.id == s.id => Some(o),
                    _ => None,
                });
                match same {
                    Some(o) if s.gist.is_empty() => o.name = s.name,
                    Some(o) => (o.name, o.gist) = (s.name, s.gist),
                    None => self.msgs.push(AgentMsg::Tool(s)),
                }
            }
            Event::Output(o) => {
                let step = self.msgs.iter_mut().rev().find_map(|m| match m {
                    AgentMsg::Tool(s) if s.id == o.id => Some(s),
                    _ => None,
                });
                let Some(step) = step else { return };
                (step.body, step.adds, step.dels, step.failed) = (o.body, o.adds, o.dels, o.failed);
                if let Some(i) = self.files.iter().position(|f| f.0 == step.gist) {
                    let f = &mut self.files[i];
                    f.1 += o.adds;
                    f.2 += o.dels;
                    if o.failed && f.1 + f.2 == 0 {
                        self.files.remove(i);
                    }
                }
            }
            Event::File(f) => {
                let f = rel(&f);
                if !self.files.iter().any(|x| x.0 == f) {
                    self.files.push((f, 0, 0));
                }
            }
            Event::Limits(_) => self.streaming = streaming,
            Event::Done(err) => {
                self.run = None;
                if let Some(e) = err.filter(|_| !self.stopped) {
                    self.msgs.push(AgentMsg::Error(e));
                }
                self.at = now().as_secs();
                self.msgs.push(AgentMsg::End(Turn {
                    secs: self.began.elapsed().as_secs(),
                    at: self.at,
                    stopped: self.stopped,
                    files: std::mem::take(&mut self.files),
                }));
            }
        }
    }
}

impl Ki {
    /// The agents turned on in Settings, in menu order.
    fn agents_on(&self) -> Vec<agent::Provider> {
        self.agent_states().into_iter().filter(|a| a.2).map(|a| a.0).collect()
    }

    /// Every agent: (which, installed, signed in). A turn that worked counts as signed in,
    /// for agents that keep their sign-in where KI does not look.
    pub(crate) fn agent_states(&self) -> Vec<(agent::Provider, bool, bool)> {
        let mut c = self.agent_cache.borrow_mut();
        if c.as_ref().is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(3)) {
            let v = agent::PROVIDERS
                .into_iter()
                .map(|p| {
                    let found = p.find().is_some();
                    let ok = self.settings.text(&format!("agents.{}.ok", p.id())) == "1";
                    (p, found, found && (ok || p.signed_in()))
                })
                .collect();
            *c = Some((Instant::now(), v));
        }
        c.as_ref().unwrap().1.clone()
    }

    /// Shuts the panel's open menu or card. False when none was open.
    pub(crate) fn agent_pick_shut(&mut self) -> bool {
        self.show_agent && self.agent.pick.take().is_some()
    }

    /// Opens `cmd` (an agent's install or sign-in) in a terminal, and looks again soon.
    pub(crate) fn agent_terminal(&mut self, cmd: &str) {
        open_terminal(&self.root, Some(cmd));
        *self.agent_cache.borrow_mut() = None;
    }

    /// Picks agent `p` with `model` for the thread showing: an empty thread or one with the same
    /// agent just switches; one already talking to another agent gets a new thread.
    fn agent_pick(&mut self, p: agent::Provider, model: String) {
        let reuse = self.chat().is_some_and(|c| c.provider == p || c.msgs.is_empty() && c.run.is_none());
        if !reuse {
            self.agent_new_chat(p);
        }
        if let Some(c) = self.chat_mut() {
            c.provider = p;
            c.model = model;
        }
        self.field = Some(Field::Agent);
    }

    /// Adds pictures to the next message.
    fn agent_attach(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for p in paths {
            if is_image(&p) && !self.agent.attach.contains(&p) {
                self.agent.attach.push(p);
            } else if !is_image(&p) {
                self.status = Some("Only pictures can be attached (png, jpg, gif, webp, bmp)".into());
            }
        }
    }

    /// Ctrl V with a picture on the clipboard: kept as a file the agent can open.
    pub(crate) fn agent_paste_image(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else { return false };
        for e in item.entries() {
            if let gpui::ClipboardEntry::Image(img) = e {
                let dir = std::env::temp_dir().join("ki-attach");
                let _ = std::fs::create_dir_all(&dir);
                let ext = match img.format {
                    gpui::ImageFormat::Jpeg => "jpg",
                    gpui::ImageFormat::Gif => "gif",
                    gpui::ImageFormat::Webp => "webp",
                    gpui::ImageFormat::Bmp => "bmp",
                    _ => "png",
                };
                let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
                let path = dir.join(format!("pasted-{n}.{ext}"));
                if std::fs::write(&path, &img.bytes).is_ok() {
                    self.agent.attach.push(path);
                    return true;
                }
            }
        }
        false
    }

    /// The agent to ask one-off questions (AI commit messages): the open thread's, else
    /// the first one installed and signed in.
    pub(crate) fn ai_agent(&self) -> Option<(agent::Provider, PathBuf, String)> {
        if let Some(c) = self.chat()
            && let Some(exe) = c.provider.find()
        {
            return Some((c.provider, exe, c.model.clone()));
        }
        agent::PROVIDERS.into_iter().find_map(|p| Some((p, p.find().filter(|_| p.signed_in())?, String::new())))
    }

    fn chat(&self) -> Option<&Chat> {
        self.agent.chats.get(self.agent.cur)
    }

    fn chat_mut(&mut self) -> Option<&mut Chat> {
        self.agent.chats.get_mut(self.agent.cur)
    }

    /// Writes thread `i` to disk.
    fn agent_save(&mut self, i: usize) {
        if let Err(e) = self.agent.chats[i].save(&self.agent.dir) {
            self.status = Some(format!("This thread could not be saved: {e}").into());
        }
    }

    /// Reads this project's threads, newest last, and shows none of them yet.
    // ponytail: reads every thread at once; load on demand if someone keeps thousands.
    pub(crate) fn agent_load(&mut self) {
        // Asks ahead, so its models are there when the menu first opens.
        agent::Provider::Antigravity.signed_in();
        for i in 0..self.agent.chats.len() {
            if self.agent.chats[i].run.is_some() {
                self.agent_save(i);
            }
        }
        let dir = settings::config_dir().join("chats").join(session::project_key(&self.root));
        let mut chats: Vec<Chat> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| {
                let id = f.path().file_stem()?.to_str()?.parse().ok()?;
                Chat::from_json(id, &serde_json::from_str(&std::fs::read_to_string(f.path()).ok()?).ok()?)
            })
            .collect();
        chats.sort_by_key(|c| c.at);
        self.agent.cur = chats.len();
        self.agent.chats = chats; // dropping the old ones stops their agents
        self.agent.dir = dir;
        self.agent.list = false;
        self.agent.blocks.borrow_mut().clear(); // their links are this project's files
    }

    /// A new thread with `p`, using its default model and access from Settings.
    fn agent_new_chat(&mut self, p: agent::Provider) {
        self.agent.pick = None;
        self.agent.list = false;
        *self.agent_cache.borrow_mut() = None;
        // An untouched thread is replaced rather than piling up empty ones.
        self.agent.chats.retain(|c| !c.msgs.is_empty());
        let model = self.settings.text(&format!("agents.{}.model", p.id())).to_string();
        self.agent.chats.push(Chat::new(p, model, self.settings.get(settings::Key::AgentAccess) as usize));
        self.agent.cur = self.agent.chats.len() - 1;
        self.field = Some(Field::Agent);
    }

    /// Shows the thread `id`.
    fn agent_show(&mut self, id: u64) {
        if let Some(i) = self.agent.chats.iter().position(|c| c.id == id) {
            self.agent.cur = i;
            self.agent.list = false;
            self.agent.pick = None;
            self.agent.deleting = None;
            let c = &mut self.agent.chats[i];
            c.unread = false;
            c.scroll.scroll_to_bottom();
            self.field = Some(Field::Agent);
        }
    }

    /// Deletes the thread `id`, stopping its agent if it is working.
    fn agent_delete(&mut self, id: u64) {
        let Some(i) = self.agent.chats.iter().position(|c| c.id == id) else { return };
        self.agent.chats.remove(i);
        let _ = std::fs::remove_file(self.agent.dir.join(format!("{id}.json")));
        self.agent.deleting = None;
        if self.agent.cur == i {
            self.agent.cur = self.agent.chats.len();
        } else if self.agent.cur > i {
            self.agent.cur -= 1;
        }
    }

    fn agent_rename_start(&mut self, id: u64) {
        let Some(c) = self.agent.chats.iter().find(|c| c.id == id) else { return };
        self.agent.title = c.title.clone();
        self.agent.renaming = Some(id);
        self.field = Some(Field::AgentTitle);
        let n = self.agent.title.len();
        self.fc_set(n, 0);
    }

    pub(crate) fn agent_rename(&mut self) {
        let title = self.agent.title.trim().to_string();
        let id = self.agent.renaming.take();
        self.field = None;
        if let Some(i) = self.agent.chats.iter().position(|c| Some(c.id) == id)
            && !title.is_empty()
        {
            self.agent.chats[i].title = title;
            self.agent_save(i);
        }
    }

    /// The open file that goes along with a message, and its selected lines.
    fn agent_file(&self) -> Option<(String, Option<(usize, usize)>)> {
        let t = self.active_tab()?;
        let (path, b) = (t.path()?, t.buf()?);
        let rel = path.strip_prefix(&self.root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        Some((rel, b.sel().map(|(a, z)| (a.row + 1, z.row + 1))))
    }

    /// Sends the composer's text to the agent. While the agent works it waits its turn.
    pub(crate) fn agent_send(&mut self) {
        let prompt = self.agent.input.trim().to_string();
        if prompt.is_empty() && self.agent.attach.is_empty() {
            return;
        }
        let prompt = if prompt.is_empty() { "Look at the attached pictures.".to_string() } else { prompt };
        if self.chat().is_none() {
            match self.agents_on().first() {
                Some(&p) => self.agent_new_chat(p),
                None => {
                    self.status = Some("Sign in to an agent first (Settings, Agents)".into());
                    return;
                }
            }
        }
        self.agent.input.clear();
        self.agent.at = None;
        let images = std::mem::take(&mut self.agent.attach);
        let i = self.agent.cur;
        let c = &mut self.agent.chats[i];
        if c.run.is_some() {
            let q = c.queued.get_or_insert_default();
            if !q.0.is_empty() {
                q.0.push_str("\n\n");
            }
            q.0.push_str(&prompt);
            q.1.extend(images);
            return;
        }
        self.agent_start(i, prompt, images);
    }

    /// Starts a turn of thread `i`.
    fn agent_start(&mut self, i: usize, prompt: String, images: Vec<PathBuf>) {
        // A checkpoint, when the agent may change files.
        // ponytail: taken on the UI thread; a copy of the real index keeps it quick.
        let snap = (self.agent.chats[i].mode > 0).then(|| git::snapshot(&self.root)).flatten();
        // The open file and selection go along, so "this function" means something.
        let mut full = prompt.clone();
        if !self.agent.no_file
            && let Some((rel, lines)) = self.agent_file()
        {
            full.push_str(&format!("\n\n(I have {rel} open"));
            if let (Some((a, z)), Some(b)) = (lines, self.active_tab().and_then(Tab::buf)) {
                full.push_str(&format!(", lines {a}-{z} selected:\n```\n{}\n```", b.copy_text()));
            }
            full.push(')');
        }
        let c = &mut self.agent.chats[i];
        if c.title.is_empty() {
            let line = prompt.lines().next().unwrap_or_default();
            let t: String = line.chars().take(60).collect();
            c.title = if line.chars().count() > 60 { format!("{}…", t.trim_end()) } else { t };
        }
        if !images.is_empty() {
            c.msgs.push(AgentMsg::Images(images.clone()));
        }
        if let Some((_, t)) = snap {
            c.checkpoints.insert(c.msgs.len(), t);
        }
        c.msgs.push(AgentMsg::User(prompt));
        (c.began, c.ticked, c.stopped, c.streaming, c.at) = (Instant::now(), 0, false, false, now().as_secs());
        c.files.clear();
        let p = c.provider;
        let run = match p.find() {
            None => Err(format!("{} is not installed. Install it with: {}", p.name(), p.install())),
            Some(exe) => agent::start(p, &exe, &self.root, c.mode, c.session.as_deref(), &c.model, &full, &images),
        };
        match run {
            Ok(r) => c.run = Some(r),
            Err(e) => c.take(agent::Event::Done(Some(e)), &|f| f.to_string()),
        }
        c.scroll.scroll_to_bottom();
        self.agent_save(i);
    }

    /// Sends the thread's last message once more.
    fn agent_retry(&mut self) {
        let i = self.agent.cur;
        let Some(c) = self.chat().filter(|c| c.run.is_none()) else { return };
        let Some(r) = c.turns().pop() else { return };
        let (mut prompt, mut images) = (String::new(), vec![]);
        for m in &c.msgs[r] {
            match m {
                AgentMsg::User(t) => prompt = t.clone(),
                AgentMsg::Images(p) => images = p.clone(),
                _ => {}
            }
        }
        self.agent_start(i, prompt, images);
    }

    /// Stops the turn in progress of the thread showing.
    fn agent_stop(&mut self) {
        let (i, root) = (self.agent.cur, self.root.clone());
        if let Some(c) = self.chat_mut().filter(|c| c.run.is_some()) {
            c.stopped = true;
            c.shell_files(&root);
            c.take(agent::Event::Done(None), &|f| f.to_string());
            self.agent_ended(i);
        }
    }

    /// After a turn of thread `i`: keeps it, and sends what was waiting.
    fn agent_ended(&mut self, i: usize) {
        self.git = git::status(&self.root);
        self.agent_save(i);
        if let Some((prompt, images)) = self.agent.chats[i].queued.take() {
            self.agent_start(i, prompt, images);
        }
    }

    /// Takes in what every thread's agent did since the last look. True if anything changed.
    pub(crate) fn agent_tick(&mut self) -> bool {
        let root = self.root.clone();
        let rel = |f: &str| {
            Path::new(f)
                .strip_prefix(&root)
                .map_or(f.to_string(), |r| r.to_string_lossy().replace('\\', "/"))
        };
        let mut changed = self.agent.copied.take_if(|c| c.1.elapsed() > Duration::from_millis(1500)).is_some();
        let mut worked = vec![];
        let mut ended = vec![];
        let showing = self.show_agent && !self.agent.list;
        for (i, c) in self.agent.chats.iter_mut().enumerate() {
            let Some(run) = &c.run else { continue };
            let events: Vec<agent::Event> = run.events.try_iter().collect();
            let secs = c.began.elapsed().as_secs();
            changed |= std::mem::replace(&mut c.ticked, secs) != secs;
            if events.is_empty() {
                continue;
            }
            changed = true;
            // Scrolled up to read: the new lines wait below.
            let follow = c.at_bottom();
            for e in events {
                if c.run.is_none() {
                    break; // what comes after the end is not part of the turn
                }
                if let agent::Event::Limits(l) = &e {
                    self.agent.limits.retain(|x| x.0 != c.provider);
                    self.agent.limits.push((c.provider, l.clone()));
                }
                if matches!(e, agent::Event::Done(None)) && !c.stopped {
                    worked.push(c.provider);
                }
                if matches!(e, agent::Event::Done(_)) {
                    c.shell_files(&root);
                }
                c.take(e, &rel);
            }
            if c.run.is_none() {
                c.unread = !(showing && i == self.agent.cur);
                ended.push(i);
            }
            if follow {
                c.scroll.scroll_to_bottom();
            }
        }
        for i in ended {
            self.agent_ended(i);
        }
        // An agent that answered is signed in, wherever it keeps that.
        for p in worked {
            let key = format!("agents.{}.ok", p.id());
            if self.settings.text(&key) != "1" {
                self.settings.set_text(&key, "1");
                self.save_settings();
            }
        }
        changed
    }

    // ---------- @file ----------

    /// Looks for files while an `@name` is being typed.
    pub(crate) fn agent_at(&mut self) {
        self.agent.at = None;
        let s = &self.agent.input;
        let c = self.fc_get().0;
        let Some(start) = s[..c].rfind('@') else { return };
        let word = &s[start + 1..c];
        if word.contains(char::is_whitespace) || s[..start].ends_with(|c: char| !c.is_whitespace()) {
            return;
        }
        let word = word.to_string();
        if self.files.is_empty() {
            self.files = self.walk_all();
        }
        let mut hits: Vec<(u32, &String)> = self.files.iter().filter_map(|f| Some((fuzzy::score(&word, f)?.0, f))).collect();
        hits.sort();
        let items: Vec<String> = hits.into_iter().take(8).map(|h| h.1.clone()).collect();
        if !items.is_empty() {
            self.agent.at = Some(At { start, items, sel: 0 });
        }
    }

    /// The keys of the file list. True if the key was for it.
    pub(crate) fn agent_at_key(&mut self, key: &str) -> bool {
        let Some(at) = &mut self.agent.at else { return false };
        let n = at.items.len();
        match key {
            "down" => at.sel = (at.sel + 1) % n,
            "up" => at.sel = (at.sel + n - 1) % n,
            "enter" | "tab" => {
                let i = at.sel;
                self.agent_at_pick(i);
            }
            "escape" => self.agent.at = None,
            _ => return false,
        }
        true
    }

    fn agent_at_pick(&mut self, i: usize) {
        let Some(at) = self.agent.at.take() else { return };
        // A click on the list took the keyboard away, and the caret with it.
        let s = &self.agent.input;
        let end = s[at.start..].find(char::is_whitespace).map_or(s.len(), |n| at.start + n);
        let t = format!("@{} ", at.items[i]);
        self.agent.input.replace_range(at.start..end, &t);
        self.field = Some(Field::Agent);
        self.fc_set(at.start + t.len(), at.start + t.len());
    }

    // ---------- small parts ----------

    /// A quiet icon button for rows and message actions.
    fn mini(id: impl Into<ElementId>, name: &str) -> Stateful<Div> {
        div()
            .id(id)
            .size(u(24.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(u(6.))
            .cursor_pointer()
            .group("ib")
            .hover(|s| s.bg(rgba(ACCENT_SOFT)))
            .child(icon_sized(name, TEXT_3, 14.).group_hover("ib", |s| s.text_color(rgba(FOCUS))))
    }

    /// Copies `text`; its icon turns into a tick for a moment. `key` tells it from the others.
    fn copy_button(&self, key: String, text: impl Fn(&Ki) -> String + 'static, cx: &mut Context<Self>) -> Stateful<Div> {
        let done = self.agent.copied.as_ref().is_some_and(|c| c.0 == key);
        Self::mini(SharedString::from(key.clone()), if done { "check" } else { "copy" })
            .tooltip(tip(if done { "Copied" } else { "Copy" }, None))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(text(this)));
                this.agent.copied = Some((key.clone(), Instant::now()));
                cx.notify();
            }))
    }

    /// Opens or folds a part of the log.
    fn flip(&mut self, key: (Fold, usize)) {
        if let Some(c) = self.chat_mut()
            && !c.open.remove(&key)
        {
            c.open.insert(key);
        }
    }

    /// "+12 −3", in git's colours; nothing for counts not known.
    fn counts(adds: u32, dels: u32) -> Div {
        div()
            .flex()
            .flex_none()
            .gap(u(6.))
            .text_size(u(TINY_SIZE))
            .when(adds > 0, |d| d.child(div().text_color(rgba(GIT_ADDED)).child(format!("+{adds}"))))
            .when(dels > 0, |d| d.child(div().text_color(rgba(GIT_DELETED)).child(format!("−{dels}"))))
    }

    /// What an answer's link or file name opens: a web page, or a file at its line.
    pub(crate) fn agent_follow(&mut self, to: &str, cx: &mut Context<Self>) {
        if to.starts_with("https://") || to.starts_with("http://") {
            cx.open_url(to);
            return;
        }
        let (path, line) = markdown::split_line(to);
        // Antigravity links files as file:///D:/…, the rest by their path in the project.
        let path = lsp::path(path).unwrap_or_else(|| self.root.join(path));
        if path.is_file() {
            self.open_at(path, line.unwrap_or(1).saturating_sub(1), 0);
        } else {
            self.status = Some(format!("{to} is not a file here").into());
        }
    }

    // ---------- answers ----------

    fn agent_blocks(&self, t: &str) -> Rc<Vec<Block>> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        t.hash(&mut h);
        let mut cache = self.agent.blocks.borrow_mut();
        if cache.len() > 400 {
            cache.clear(); // text being streamed leaves one behind per piece
        }
        cache
            .entry(h.finish())
            .or_insert_with(|| {
                // `src/a.rs:12` in an answer opens that file.
                let file = |c: &str| {
                    let (p, _) = markdown::split_line(c);
                    let named = p.contains(['.', '/']) && p.len() < 260 && !p.contains(['*', '\n', '<', '|']);
                    (named && self.root.join(p).is_file()).then(|| c.to_string())
                };
                Rc::new(markdown::parse(t, &file))
            })
            .clone()
    }

    /// Text with its bold, code and links. `id` tells its links from the others.
    fn rich(&self, id: String, r: &Rich, color: u32, bold: bool, cx: &mut Context<Self>) -> AnyElement {
        let runs = rich_runs(r, color, bold);
        let text = StyledText::new(r.text.clone()).with_runs(runs);
        if r.links.is_empty() {
            return text.into_any_element();
        }
        let view = cx.entity().downgrade();
        let (ranges, to): (Vec<_>, Vec<_>) = r.links.iter().cloned().unzip();
        InteractiveText::new(SharedString::from(id), text)
            .on_click(ranges, move |i, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.agent_follow(&to[i], cx);
                    cx.notify();
                });
            })
            .into_any_element()
    }

    /// An agent's answer, `i` being its message.
    pub(crate) fn agent_prose(&self, i: usize, t: &str, cx: &mut Context<Self>) -> AnyElement {
        let blocks = self.agent_blocks(t);
        let mut out = div().flex().flex_col().gap(u(8.)).line_height(u(21.)).text_color(rgba(TEXT));
        for (k, b) in blocks.iter().enumerate() {
            let id = format!("agent-text-{i}-{k}");
            out = out.child(match b {
                // Larger by level: # 1.6x, ## 1.3x, ### 1.1x of the text.
                Block::Text(Kind::Head(level), r) => {
                    let f = match level { 1 => 1.6, 2 => 1.3, 3 => 1.1, _ => 1. };
                    div().pt(u(4. * f)).text_size(u(UI_SIZE * f)).line_height(u(21. * f)).child(self.rich(id, r, TEXT_STRONG, true, cx))
                }
                Block::Text(Kind::Para, r) => div().child(self.rich(id, r, TEXT, false, cx)),
                Block::Text(Kind::Quote, r) => div().pl(u(12.)).border_l_1().border_color(rgba(LINE_STRONG)).child(self.rich(id, r, TEXT_2, false, cx)),
                Block::Text(Kind::Item(depth, marker), r) => div()
                    .flex()
                    .pl(u(*depth as f32 * 18.))
                    .child(match marker.as_deref() {
                        Some("") => div().w(u(18.)).flex_none().pt(u(8.)).pl(u(4.)).child(div().size(u(4.)).rounded_full().bg(rgba(TEXT_3))),
                        Some("[x]") => div().w(u(22.)).flex_none().pt(u(3.)).child(icon_sized("circle-check", FOCUS, 15.)),
                        Some("[ ]") => div().w(u(22.)).flex_none().pt(u(4.)).child(div().size(u(13.)).rounded_full().border_1().border_color(rgba(TEXT_3))),
                        Some(n) => div().min_w(u(22.)).flex_none().pr(u(4.)).text_color(rgba(TEXT_3)).child(n.to_string()),
                        None => div().w(u(18.)).flex_none(),
                    })
                    .child(div().flex_1().min_w_0().child(self.rich(id, r, TEXT, false, cx))),
                Block::Rule => div().h(px(1.)).my(u(4.)).bg(rgba(LINE)),
                Block::Table(rows) => {
                    let mut table = div().flex().flex_col().rounded(u(R_ROW)).border_1().border_color(rgba(LINE)).text_size(u(SMALL_SIZE));
                    for (y, row) in rows.iter().enumerate() {
                        let mut line = div().flex().when(y > 0, |d| d.border_t_1().border_color(rgba(LINE)));
                        for (x, cell) in row.iter().enumerate() {
                            line = line.child(div().flex_1().min_w_0().px(u(8.)).py(u(5.)).child(self.rich(format!("{id}-{y}-{x}"), cell, TEXT, y == 0, cx)));
                        }
                        table = table.child(line);
                    }
                    table
                }
                Block::Code { lang, text, ink } => {
                    let code = text.clone();
                    let ink: Vec<_> = ink.iter().map(|(r, k)| (r.clone(), editor::style_for(*k))).collect();
                    div()
                        .flex()
                        .flex_col()
                        .rounded(u(R_ROW))
                        .bg(rgba(OVERLAY))
                        .border_1()
                        .border_color(rgba(LINE))
                        .child(
                            div()
                                .h(u(30.))
                                .pl(u(12.))
                                .pr(u(4.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(u(TINY_SIZE))
                                .text_color(rgba(TEXT_3))
                                .child(if lang.is_empty() { "Code".to_string() } else { lang.clone() })
                                .child(self.copy_button(format!("{id}-copy"), move |_| code.clone(), cx)),
                        )
                        .child(
                            div()
                                .id(SharedString::from(id))
                                .overflow_x_scroll()
                                .px(u(12.))
                                .pb(u(10.))
                                .whitespace_nowrap()
                                .font_family(code_font())
                                .text_size(u(TINY_SIZE))
                                .line_height(u(18.))
                                .text_color(rgba(CODE))
                                .child(StyledText::new(text.clone()).with_highlights(ink)),
                        )
                }
            });
        }
        out.into_any_element()
    }

    // ---------- the log ----------

    /// One tool call: a quiet line that opens to its output or the lines it changed.
    fn agent_step(&self, c: &Chat, i: usize, s: &Step, cx: &mut Context<Self>) -> Div {
        let (ic, verb) = step_look(&s.name);
        let shell = ic == "terminal";
        let more = !s.body.is_empty() || shell;
        let open = more && c.open.contains(&(Fold::Step, i));
        let first = s.gist.lines().next().unwrap_or_default().to_string();
        let row = div()
            .id(("agent-step", i))
            .group("step")
            .h(u(26.))
            .px(u(6.))
            .mx(-u(6.))
            .flex()
            .items_center()
            .gap(u(8.))
            .rounded(u(6.))
            .text_size(u(SMALL_SIZE))
            .text_color(rgba(TEXT_3))
            .when(more, |d| {
                d.cursor_pointer().hover(|s| s.bg(rgba(ACCENT_HOVER))).on_click(cx.listener(move |this, _, _, cx| {
                    this.flip((Fold::Step, i));
                    cx.notify();
                }))
            })
            .child(icon_sized(if s.failed { "triangle-alert" } else { ic }, if s.failed { DIAG_WARN } else { TEXT_3 }, 14.))
            .child(div().flex_none().text_color(rgba(TEXT_2)).child(verb))
            .child(if shell { clip(first) } else { clip_path(first) }.font_family(code_font()).text_size(u(TINY_SIZE)))
            .child(Self::counts(s.adds, s.dels))
            .when(s.failed, |d| d.child(div().flex_none().text_size(u(TINY_SIZE)).text_color(rgba(DIAG_WARN)).child(if needs_ok(s) { "needs your OK" } else { "failed" })))
            .child(div().flex_1())
            .when(more, |d| {
                d.child(
                    div()
                        .flex_none()
                        .when(!open, |d| d.invisible().group_hover("step", |s| s.visible()))
                        .child(icon_sized(if open { "chevron-down" } else { "chevron-right" }, TEXT_3, 13.)),
                )
            });
        div().flex().flex_col().child(row).when(open, |d| d.child(self.agent_step_body(c, i, s, shell, cx)))
    }

    fn agent_step_body(&self, c: &Chat, i: usize, s: &Step, shell: bool, cx: &mut Context<Self>) -> Div {
        const SHOWN: usize = 16;
        let diff = s.adds + s.dels > 0;
        let lines: Vec<&str> = s.body.lines().collect();
        let all = lines.len() <= SHOWN + 2 || c.open.contains(&(Fold::AllLines, i));
        let shown = if all { lines.len() } else { SHOWN };
        let body = s.body.clone();
        let file = (!shell && !s.gist.is_empty() && self.root.join(&s.gist).is_file()).then(|| s.gist.clone());
        div()
            .mt(u(2.))
            .mb(u(6.))
            .relative()
            .group("step-body")
            .rounded(u(R_ROW))
            .bg(rgba(OVERLAY))
            .border_1()
            .border_color(rgba(LINE))
            .font_family(code_font())
            .text_size(u(TINY_SIZE))
            .line_height(u(18.))
            .when(shell, |d| {
                // The whole command, however long, wraps.
                d.child(div().px(u(12.)).pt(u(8.)).when(lines.is_empty(), |d| d.pb(u(8.))).text_color(rgba(TEXT_STRONG)).child(s.gist.clone()))
            })
            .when(!lines.is_empty(), |d| {
                d.child(
                    div()
                        .id(("agent-step-body", i))
                        .overflow_x_scroll()
                        .py(u(8.))
                        .flex()
                        .flex_col()
                        .children(lines[..shown].iter().map(|l| {
                            let bg = match l.chars().next() {
                                Some('+') if diff => Some(DIFF_ADD),
                                Some('-') if diff => Some(DIFF_DEL),
                                _ => None,
                            };
                            div()
                                .min_h(u(18.))
                                .px(u(12.))
                                .whitespace_nowrap()
                                .text_color(rgba(if bg.is_some() { CODE } else { TEXT_2 }))
                                .when_some(bg, |d, c| d.bg(rgba(c)))
                                .child(l.replace('\t', "    "))
                        })),
                )
            })
            .when(!all, |d| {
                d.child(
                    div()
                        .id(("agent-step-all", i))
                        .h(u(28.))
                        .px(u(12.))
                        .flex()
                        .items_center()
                        .border_t_1()
                        .border_color(rgba(LINE))
                        .cursor_pointer()
                        .font_family(UI_FONT)
                        .text_color(rgba(TEXT_2))
                        .hover(|s| s.text_color(rgba(TEXT_STRONG)))
                        .child(format!("Show all {} lines", lines.len()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.flip((Fold::AllLines, i));
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .absolute()
                    .top(u(4.))
                    .right(u(4.))
                    .flex()
                    .rounded(u(6.))
                    .bg(rgba(OVERLAY))
                    .invisible()
                    .group_hover("step-body", |s| s.visible())
                    .when_some(file, |d, f| {
                        d.child(Self::mini(("agent-step-open", i), "go-to-file").tooltip(tip("Open the file", None)).on_click(cx.listener(move |this, _, _, cx| {
                            this.open(this.root.join(&f));
                            cx.notify();
                        })))
                    })
                    .child(self.copy_button(format!("agent-step-copy-{i}"), move |_| body.clone(), cx)),
            )
    }

    /// What the agent did between the question and its answer: tool calls packed together,
    /// its remarks between them. `live` keeps only the latest calls of the last stretch.
    fn agent_steps(&self, c: &Chat, r: Range<usize>, live: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = vec![];
        let mut i = r.start;
        while i < r.end {
            let AgentMsg::Tool(_) = &c.msgs[i] else {
                if let AgentMsg::Text(t) = &c.msgs[i] {
                    out.push(self.agent_prose(i, t, cx));
                }
                i += 1;
                continue;
            };
            let first = i;
            let mut rows = vec![];
            while let Some(AgentMsg::Tool(s)) = c.msgs.get(i).filter(|_| i < r.end) {
                rows.push((i, s));
                i += 1;
            }
            let fold = live && i == r.end && rows.len() > 6 && !c.open.contains(&(Fold::Earlier, first));
            let hide = if fold { rows.len() - 5 } else { 0 };
            let mut stack = div().flex().flex_col();
            if hide > 0 {
                stack = stack.child(
                    div()
                        .id(("agent-earlier", first))
                        .h(u(26.))
                        .flex()
                        .items_center()
                        .gap(u(8.))
                        .cursor_pointer()
                        .text_size(u(SMALL_SIZE))
                        .text_color(rgba(TEXT_3))
                        .hover(|s| s.text_color(rgba(TEXT)))
                        .child(icon_sized("ellipsis", TEXT_3, 14.))
                        .child(format!("{} before", plural(hide, "step")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.flip((Fold::Earlier, first));
                            cx.notify();
                        })),
                );
            }
            for (k, s) in rows.into_iter().skip(hide) {
                stack = stack.child(self.agent_step(c, k, s, cx));
            }
            out.push(stack.into_any_element());
        }
        out
    }

    /// The files a turn changed, each opening its diff.
    fn agent_files(&self, c: &Chat, i: usize, files: &[(String, u32, u32)], cx: &mut Context<Self>) -> Div {
        const SHOWN: usize = 6;
        let all = files.len() <= SHOWN + 1 || c.open.contains(&(Fold::Files, i));
        let (a, d) = files.iter().fold((0, 0), |s, f| (s.0 + f.1, s.1 + f.2));
        div()
            .flex()
            .flex_col()
            .p(u(4.))
            .rounded(u(10.))
            .border_1()
            .border_color(rgba(LINE))
            .child(
                div()
                    .h(u(28.))
                    .px(u(8.))
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .text_size(u(SMALL_SIZE))
                    .child(div().text_color(rgba(TEXT_2)).child(format!("{} changed", plural(files.len(), "file"))))
                    .child(Self::counts(a, d)),
            )
            .children(files.iter().take(if all { files.len() } else { SHOWN }).enumerate().map(|(k, (f, a, d))| {
                let path = f.clone();
                let (dir, name) = f.rsplit_once('/').unwrap_or(("", f));
                div()
                    .id(SharedString::from(format!("agent-file-{i}-{k}")))
                    .h(u(28.))
                    .px(u(8.))
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .rounded(u(6.))
                    .cursor_pointer()
                    .text_size(u(SMALL_SIZE))
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                    .tooltip(tip("See the changes", None))
                    .child(file_mark(name, TEXT_3))
                    .child(div().flex_none().text_color(rgba(TEXT)).child(name.to_string()))
                    .child(clip_path(dir.to_string()).flex_1().text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3)))
                    .child(Self::counts(*a, *d))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.git.repo {
                            this.open_diff(&path);
                        } else {
                            this.open(this.root.join(&path));
                        }
                        cx.notify();
                    }))
            }))
            .when(!all, |d| {
                d.child(
                    div()
                        .id(("agent-files-all", i))
                        .h(u(28.))
                        .px(u(8.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(u(SMALL_SIZE))
                        .text_color(rgba(TEXT_3))
                        .hover(|s| s.text_color(rgba(TEXT)))
                        .child(format!("{} more", files.len() - SHOWN))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.flip((Fold::Files, i));
                            cx.notify();
                        })),
                )
            })
    }

    /// The user's side of a turn: pictures, then the message, with its actions on hover.
    fn agent_ask(&self, i: usize, m: &AgentMsg, cx: &mut Context<Self>) -> Div {
        match m {
            AgentMsg::Images(list) => div()
                .flex()
                .justify_end()
                .flex_wrap()
                .gap(u(6.))
                .children(list.iter().filter(|a| a.is_file()).map(|a| img(a.clone()).size(u(84.)).rounded(u(10.)).object_fit(gpui::ObjectFit::Cover))),
            AgentMsg::User(t) => {
                let (copy, again) = (t.clone(), t.clone());
                let checkpoint = self.chat().filter(|c| c.run.is_none()).and_then(|c| c.checkpoints.get(&i)).cloned();
                div()
                    .group("ask")
                    .flex()
                    .flex_col()
                    .items_end()
                    .pl(u(36.))
                    .child(
                        div()
                            .max_w_full()
                            .px(u(12.))
                            .py(u(8.))
                            .rounded(u(14.))
                            .bg(rgba(ACCENT_SOFT))
                            .border_1()
                            .border_color(rgba(ACCENT_LINE))
                            .line_height(u(21.))
                            .text_color(rgba(TEXT_STRONG))
                            .child(t.clone()),
                    )
                    .child(
                        div()
                            .h(u(26.))
                            .pt(u(2.))
                            .mb(-u(10.)) // the gap below doubles as its row
                            .flex()
                            .invisible()
                            .group_hover("ask", |s| s.visible())
                            .child(Self::mini(("agent-edit", i), "edit").tooltip(tip("Edit and send again", None)).on_click(cx.listener(move |this, _, _, cx| {
                                this.agent_fill(&again);
                                cx.notify();
                            })))
                            .child(self.copy_button(format!("agent-ask-copy-{i}"), move |_| copy.clone(), cx))
                            .when_some(checkpoint, |d, tree| {
                                d.child(Self::mini(("agent-restore", i), "history").tooltip(tip("Restore files to before this message", None)).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.agent_restore(tree.clone(), cx);
                                        cx.notify();
                                    },
                                )))
                            }),
                    )
            }
            _ => div(),
        }
    }

    /// Puts the project's files back to a checkpoint, once the user agrees.
    fn agent_restore(&mut self, tree: String, cx: &mut Context<Self>) {
        let detail = "Files go back to how they were when you sent it. Changes made since, by the agent or by you, are lost. Files the project ignores are left alone.";
        self.ask("Restore files to before this message?".into(), Some(detail), vec!["Restore", "Cancel"], true, cx, move |this, answer, _, _| {
            if answer != 0 {
                return;
            }
            this.status = Some(match git::restore(&this.root, &tree) {
                Ok(0) => "Nothing changed since then".into(),
                Ok(n) => format!("Restored {n} file{}", if n == 1 { "" } else { "s" }).into(),
                Err(e) => format!("Could not restore: {e}").into(),
            });
            this.git = git::status(&this.root);
        });
    }

    /// Puts `text` in the composer, ready to change and send.
    fn agent_fill(&mut self, text: &str) {
        self.agent.input = text.to_string();
        self.agent.at = None;
        self.field = Some(Field::Agent);
        self.fc_set(text.len(), text.len());
    }

    fn agent_error(&self, i: usize, e: &str, p: agent::Provider, last: bool, cx: &mut Context<Self>) -> Div {
        let installed = p.find().is_some();
        let low = e.to_ascii_lowercase();
        let account = ["log in", "login", "logged", "sign in", "api key", "auth", "credential"].iter().any(|w| low.contains(w));
        div()
            .flex()
            .flex_col()
            .gap(u(8.))
            .p(u(12.))
            .rounded(u(10.))
            .bg(rgba((DIAG_ERROR & !0xff) | 0x14))
            .border_1()
            .border_color(rgba((DIAG_ERROR & !0xff) | 0x59))
            .text_size(u(SMALL_SIZE))
            .text_color(rgba(TEXT))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(6.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(TEXT_STRONG))
                    .child(icon_sized("triangle-alert", DIAG_ERROR, 14.))
                    .child(format!("{} stopped", p.name())),
            )
            .child(e.to_string())
            .when(last, |d| {
                d.child(
                    div()
                        .flex()
                        .gap(u(6.))
                        .when(account || !installed, |d| {
                            d.child(
                                pill_button(("agent-fix", i), if installed { format!("Sign in to {}", p.name()) } else { "Install in a terminal".into() }, true)
                                    .h(u(28.))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.agent_terminal(&if p.find().is_some() { p.login().to_string() } else { p.install() });
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            pill_button(("agent-again", i), "Try again", false)
                                .h(u(28.))
                                .cursor_pointer()
                                .text_color(rgba(TEXT))
                                .hover(|s| s.bg(rgba(ACCENT_SOFT)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.agent_retry();
                                    cx.notify();
                                })),
                        ),
                )
            })
    }

    /// Headless agents cannot ask, so what they were refused is offered here instead.
    fn agent_blocked(&self, n: usize, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(u(8.))
            .p(u(12.))
            .rounded(u(10.))
            .border_1()
            .border_color(rgba(LINE_STRONG))
            .text_size(u(SMALL_SIZE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(6.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(TEXT_STRONG))
                    .child(icon_sized("lock", DIAG_WARN, 14.))
                    .child(format!("{} your OK", if n == 1 { "1 step needs".to_string() } else { format!("{n} steps need") })),
            )
            .child(div().text_color(rgba(TEXT_2)).child("Full access lets this thread edit files and run any command without asking."))
            .child(pill_button("agent-allow", "Give full access and continue", true).h(u(28.)).on_click(cx.listener(|this, _, _, cx| {
                let i = this.agent.cur;
                if let Some(c) = this.chat_mut().filter(|c| c.run.is_none()) {
                    c.mode = 2;
                    this.agent_start(i, "You have full access now. Run what was blocked and finish.".into(), vec![]);
                }
                cx.notify();
            })))
    }

    /// One turn: the question, what was done, the answer, the files changed and a last line
    /// of actions.
    fn agent_turn(&self, c: &Chat, r: Range<usize>, last: bool, cx: &mut Context<Self>) -> Div {
        let asks = r.clone().take_while(|&i| matches!(c.msgs[i], AgentMsg::Images(_) | AgentMsg::User(_))).count();
        let a = r.start + asks;
        let end = match &c.msgs[r.end - 1] {
            AgentMsg::End(t) => Some(t),
            _ => None,
        };
        let z = r.end - end.is_some() as usize;
        let is_step = |i: &usize| matches!(c.msgs[*i], AgentMsg::Tool(_));
        // The answer is what follows the last tool call.
        let cut = (a..z).rev().find(is_step).map_or(a, |i| i + 1);
        let mut d = div().flex().flex_col().gap(u(10.));
        for i in r.start..a {
            d = d.child(self.agent_ask(i, &c.msgs[i], cx));
        }
        let Some(end) = end else {
            return d.children(self.agent_steps(c, a..z, true, cx)).child(
                div()
                    .h(u(26.))
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .text_size(u(SMALL_SIZE))
                    .text_color(rgba(TEXT_3))
                    .child(div().w(u(14.)).flex().justify_center().child(div().size(u(6.)).rounded_full().bg(rgba(FOCUS))))
                    .child(format!("Working for {}", span(c.ticked))),
            );
        };
        let steps = (a..cut).filter(is_step).count();
        let open = c.open.contains(&(Fold::Steps, a));
        if steps > 0 {
            d = d.child(
                div()
                    .id(("agent-worked", a))
                    .h(u(26.))
                    .flex()
                    .items_center()
                    .gap(u(6.))
                    .cursor_pointer()
                    .text_size(u(SMALL_SIZE))
                    .text_color(rgba(TEXT_3))
                    .hover(|s| s.text_color(rgba(TEXT)))
                    .child(icon_sized(if open { "chevron-down" } else { "chevron-right" }, TEXT_3, 14.))
                    .child(format!("{} {} · {}", if end.stopped { "Stopped after" } else { "Worked for" }, span(end.secs), plural(steps, "step")))
                    .child(div().flex_1().h(px(1.)).ml(u(6.)).bg(rgba(LINE)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.flip((Fold::Steps, a));
                        cx.notify();
                    })),
            );
            if open {
                d = d.children(self.agent_steps(c, a..cut, false, cx)).child(div().h(px(1.)).bg(rgba(LINE)));
            }
        }
        for i in cut..z {
            d = match &c.msgs[i] {
                AgentMsg::Text(t) => d.child(self.agent_prose(i, t, cx)),
                AgentMsg::Error(e) => d.child(self.agent_error(i, e, c.provider, last, cx)),
                _ => d,
            };
        }
        if !end.files.is_empty() {
            d = d.child(self.agent_files(c, a, &end.files, cx));
        }
        let blocked = c.msgs[a..cut].iter().filter(|m| matches!(m, AgentMsg::Tool(s) if needs_ok(s))).count();
        if last && blocked > 0 && c.mode < 2 {
            d = d.child(self.agent_blocked(blocked, cx));
        }
        let answer: Vec<String> = c.msgs[cut..z].iter().filter_map(|m| if let AgentMsg::Text(t) = m { Some(t.clone()) } else { None }).collect();
        let when = if steps == 0 && end.stopped { "Stopped".to_string() } else { ago(end.at) };
        d.child(
            div()
                .h(u(26.))
                .ml(-u(5.))
                .flex()
                .items_center()
                .text_size(u(TINY_SIZE))
                .text_color(rgba(TEXT_3))
                .when(!answer.is_empty(), |d| d.child(self.copy_button(format!("agent-copy-{a}"), move |_| answer.join("\n\n"), cx)))
                .when(last, |d| {
                    d.child(Self::mini("agent-retry", "refresh").tooltip(tip("Ask again", None)).on_click(cx.listener(|this, _, _, cx| {
                        this.agent_retry();
                        cx.notify();
                    })))
                })
                .child(div().pl(u(6.)).child(when)),
        )
    }

    /// The open model or access menu, floating over the panel.
    fn agent_menu(&self, pick: AgentPick, cx: &mut Context<Self>) -> impl IntoElement {
        // (label, detail, chosen, what a click does)
        type Do = Box<dyn Fn(&mut Ki)>;
        let mut items: Vec<(String, String, bool, Do)> = vec![];
        // Group headings are rows with no action: (name, "", false, None-like no-op), marked by a leading NUL.
        match pick {
            AgentPick::Model => {
                // With no thread yet, what the first message will start with.
                let cur = self.chat().map(|c| (c.provider, c.model.clone())).or_else(|| {
                    let p = *self.agents_on().first()?;
                    Some((p, self.settings.text(&format!("agents.{}.model", p.id())).to_string()))
                });
                for p in self.agents_on() {
                    items.push((format!("\0{}", p.name()), p.maker().into(), false, Box::new(|_| {})));
                    for (label, name) in p.models() {
                        let chosen = cur.as_ref().is_some_and(|(cp, cm)| *cp == p && *cm == name);
                        items.push((label, String::new(), chosen, Box::new(move |this| this.agent_pick(p, name.clone()))));
                    }
                }
                items.push(("Sign in to another agent…".into(), String::new(), false, Box::new(|this| this.open_settings(Some(settings::Cat::Agents)))));
            }
            AgentPick::Info => {} // a card of its own (`agent_info`)
            AgentPick::Access => {
                let mode = self.chat().map_or(1, |c| c.mode);
                let about = ["Looks and plans; changes nothing", "May edit files in the project", "May edit files and run any command"];
                for (i, m) in agent::MODES.iter().enumerate() {
                    items.push((m.to_string(), about[i].into(), i == mode, Box::new(move |this| {
                        if let Some(c) = this.chat_mut() {
                            c.mode = i;
                        }
                    })));
                }
            }
        }
        let items: Vec<(String, String, bool, std::rc::Rc<Do>)> =
            items.into_iter().map(|(a, b, c, d)| (a, b, c, std::rc::Rc::new(d))).collect();
        // Opens upward from the chip that asked, its left edge on the chip's, 6 px above.
        let card = Self::popover_card()
                .id("agent-menu")
                .occlude()
                .w(u(280.))
                .max_h(u(380.))
                .overflow_y_scroll()
                .p(u(6.))
                .flex()
                .flex_col()
                .gap(u(1.))
                .text_size(u(SMALL_SIZE))
                .whitespace_normal()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.agent.pick_shut = this.agent.pick.map(|p| (p, Instant::now()));
                    this.agent.pick = None;
                    cx.notify();
                }))
                .children(items.into_iter().enumerate().map(|(i, (label, detail, chosen, act))| {
                    if let Some(head) = label.strip_prefix('\0') {
                        return div()
                            .id(("agent-menu-item", i))
                            .px(u(8.))
                            .pt(u(if i == 0 { 4. } else { 12. }))
                            .pb(u(4.))
                            .when(i > 0, |d| d.mt(u(4.)).border_t_1().border_color(rgba(LINE)))
                            .flex()
                            .items_baseline()
                            .gap(u(6.))
                            .child(div().text_size(u(TINY_SIZE)).font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_2)).child(head.to_string()))
                            .child(div().text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3)).child(detail));
                    }
                    div()
                        .id(("agent-menu-item", i))
                        .min_h(u(32.))
                        .px(u(10.))
                        .py(u(6.))
                        .flex()
                        .items_center()
                        .gap(u(8.))
                        .rounded(u(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(ACCENT_SOFT)))
                        .when(chosen, |d| d.bg(rgba(SELECT)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().text_color(rgba(TEXT_STRONG)).child(label))
                                .when(!detail.is_empty(), |d| d.child(div().text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3)).child(detail))),
                        )
                        .when(chosen, |d| d.child(icon_sized("check", FOCUS, 14.)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            act(this);
                            this.agent.pick = None;
                            cx.notify();
                        }))
                }));
        div().absolute().top_0().left_0().child(deferred(
            anchored()
                .anchor(gpui::Anchor::BottomLeft)
                .offset(point(px(0.), -u(6.)))
                .snap_to_window_with_margin(u(8.))
                .child(card),
        ))
    }

    /// Opens or shuts an agent chip's menu.
    fn agent_toggle(&mut self, pick: AgentPick) {
        let just_shut = self.agent.pick_shut.is_some_and(|(p, t)| p == pick && t.elapsed() < Duration::from_millis(250));
        self.agent.pick = (self.agent.pick != Some(pick) && !just_shut).then_some(pick);
        self.agent.pick_shut = None;
    }

    // ---------- header, threads, details ----------

    /// The panel's top row: threads, what is showing, its details, a new thread, close.
    fn agent_header(&self, cx: &mut Context<Self>) -> Div {
        let list = self.agent.list;
        let chat = self.chat().filter(|c| !c.msgs.is_empty());
        let title = match chat {
            _ if list => "Threads".to_string(),
            Some(c) => c.title.clone(),
            None => "New thread".to_string(),
        };
        let id = chat.filter(|_| !list).map(|c| c.id);
        let busy = !list && self.agent.chats.iter().enumerate().any(|(i, c)| i != self.agent.cur && (c.run.is_some() || c.unread));
        let info = self.agent.pick == Some(AgentPick::Info);
        div()
            .relative()
            .h(u(TAB_H + 8.))
            .flex()
            .flex_none()
            .items_center()
            .gap(u(2.))
            .px(u(6.))
            .border_b_1()
            .border_color(rgba(LINE))
            .child(
                icon_button("agent-threads", if list { "arrow-left" } else { "history" })
                    .size(u(28.))
                    .relative()
                    .tooltip(tip(if list { "Back" } else { "Threads" }, None))
                    .when(busy, |d| d.child(div().absolute().top(u(4.)).right(u(4.)).size(u(6.)).rounded_full().bg(rgba(FOCUS))))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.agent.list = !this.agent.list;
                        this.agent.deleting = None;
                        this.agent.pick = None;
                        if !this.agent.list && let Some(c) = this.chat_mut() {
                            c.unread = false;
                        }
                        cx.notify();
                    })),
            )
            .child(match id.filter(|id| self.agent_renaming(*id)) {
                Some(_) => self.agent_title_box(cx).into_any_element(),
                None => div()
                    .id("agent-title")
                    .flex_1()
                    .min_w_0()
                    .h(u(28.))
                    .px(u(6.))
                    .flex()
                    .items_center()
                    .text_size(u(SMALL_SIZE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(TEXT_STRONG))
                    .child(clip(title))
                    .when_some(id, |d, id| {
                        d.tooltip(tip("Double-click to rename", None)).on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                            if ev.click_count() == 2 {
                                this.agent_rename_start(id);
                                cx.notify();
                            }
                        }))
                    })
                    .into_any_element(),
            })
            .when(id.is_some(), |d| {
                d.child(
                    icon_button("agent-info", "info")
                        .size(u(28.))
                        .when(info, |d| d.bg(rgba(SELECT)))
                        .tooltip(tip("Thread details", None))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.agent_toggle(AgentPick::Info);
                            cx.notify();
                        })),
                )
            })
            .child(icon_button("agent-new", "plus").size(u(28.)).tooltip(tip("New thread", None)).on_click(cx.listener(|this, _, _, cx| {
                let p = this.chat().map(|c| c.provider).or_else(|| this.agents_on().first().copied());
                match p {
                    Some(p) => this.agent_new_chat(p),
                    None => this.open_settings(Some(settings::Cat::Agents)),
                }
                cx.notify();
            })))
            .child(icon_button("agent-close", "x").size(u(28.)).tooltip(tip("Close agent", self.keys(Cmd::ToggleAgent))).on_click(cx.listener(
                |this, _, _, cx| {
                    this.show_agent = false;
                    cx.notify();
                },
            )))
            .when(info && !list, |d| d.children(chat.map(|c| deferred(self.agent_info(c, cx)))))
    }

    fn agent_renaming(&self, id: u64) -> bool {
        self.agent.renaming == Some(id) && self.field == Some(Field::AgentTitle)
    }

    /// The box a thread's name is typed in: Enter keeps it, Esc or a click away does not.
    fn agent_title_box(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("agent-title-box")
            .flex_1()
            .min_w_0()
            .h(u(28.))
            .px(u(6.))
            .flex()
            .items_center()
            .rounded(u(6.))
            .bg(rgba(OVERLAY))
            .border_1()
            .border_color(rgba(FOCUS))
            .text_size(u(SMALL_SIZE))
            .cursor_text()
            .child(self.field_view(Field::AgentTitle, "agent-title-text", "Thread name".into(), false))
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.field_click(Field::AgentTitle, ev);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.field_drag(Field::AgentTitle, ev) {
                    cx.notify();
                }
            }))
    }

    /// Threads to list: the working ones, then the latest used.
    fn agent_order(&self) -> Vec<&Chat> {
        let mut v: Vec<&Chat> = self.agent.chats.iter().filter(|c| !c.msgs.is_empty()).collect();
        v.sort_by_key(|c| (c.run.is_none(), std::cmp::Reverse(c.at)));
        v
    }

    /// One thread in a list: its state, name, agent and when it was last used.
    fn agent_thread(&self, c: &Chat, manage: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = c.id;
        let showing = manage && self.chat().is_some_and(|x| x.id == id);
        let (dot, state) = match (c.run.is_some(), c.unread) {
            (true, _) => (Some(FOCUS), format!("Working for {}", span(c.ticked))),
            (_, true) => (Some(GIT_ADDED), format!("Done {}", ago(c.at))),
            _ => (None, ago(c.at)),
        };
        let deleting = self.agent.deleting == Some(id);
        div()
            .id(("agent-thread", id as usize))
            .group("thread")
            .px(u(10.))
            .py(u(6.))
            .flex()
            .items_center()
            .gap(u(8.))
            .rounded(u(R_ROW))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(ACCENT_HOVER)))
            .when(showing, |d| d.bg(rgba(SELECT)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(u(1.))
                    .child(if self.agent_renaming(id) && manage {
                        self.agent_title_box(cx).flex_none().into_any_element()
                    } else {
                        clip(c.title.clone()).text_size(u(SMALL_SIZE)).text_color(rgba(if c.unread { TEXT_STRONG } else { TEXT })).into_any_element()
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(6.))
                            .text_size(u(TINY_SIZE))
                            .text_color(rgba(TEXT_3))
                            .when_some(dot, |d, c| d.child(div().size(u(6.)).flex_none().rounded_full().bg(rgba(c))))
                            .child(clip(format!("{} · {state}", c.provider.name()))),
                    ),
            )
            .when(manage, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .when(!deleting, |d| d.invisible().group_hover("thread", |s| s.visible()))
                        .when(!deleting, |d| {
                            d.child(Self::mini(("agent-thread-edit", id as usize), "edit").tooltip(tip("Rename", None)).on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.agent_rename_start(id);
                                cx.notify();
                            })))
                            .child(Self::mini(("agent-thread-del", id as usize), "trash").tooltip(tip("Delete", None)).on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.agent.deleting = Some(id);
                                cx.notify();
                            })))
                        })
                        .when(deleting, |d| {
                            d.child(
                                div()
                                    .id(("agent-thread-sure", id as usize))
                                    .h(u(24.))
                                    .px(u(8.))
                                    .flex()
                                    .items_center()
                                    .rounded(u(6.))
                                    .bg(rgba((DIAG_ERROR & !0xff) | 0x24))
                                    .text_size(u(TINY_SIZE))
                                    .text_color(rgba(TEXT_STRONG))
                                    .hover(|s| s.bg(rgba((DIAG_ERROR & !0xff) | 0x40)))
                                    .child("Delete thread")
                                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                        this.agent.deleting = None;
                                        cx.notify();
                                    }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.agent_delete(id);
                                        cx.notify();
                                    })),
                            )
                        }),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.agent_show(id);
                cx.notify();
            }))
    }

    fn agent_threads(&self, cx: &mut Context<Self>) -> AnyElement {
        let order = self.agent_order();
        if order.is_empty() {
            return note("message-square", "No threads yet", "Each conversation with an agent is kept here, for this project.").into_any_element();
        }
        let mut rows = div().id("agent-threads-list").flex_1().min_h_0().p(u(6.)).flex().flex_col().gap(u(1.)).overflow_y_scroll();
        for c in order {
            rows = rows.child(self.agent_thread(c, true, cx));
        }
        let h = self.sh("agent-threads");
        self.smooth("agent-threads", h.clone(), rows.track_scroll(&h), cx).into_any_element()
    }

    /// A thread's details: what runs it, how full its context is, and the plan's limits.
    fn agent_info(&self, c: &Chat, cx: &mut Context<Self>) -> impl IntoElement {
        let row = |k: &'static str, v: String| {
            div()
                .flex()
                .gap(u(12.))
                .child(div().w(u(84.)).flex_none().text_color(rgba(TEXT_3)).child(k))
                .child(div().flex_1().min_w_0().text_color(rgba(TEXT)).child(v))
        };
        let meter = |k: String, v: String, pct: u32| {
            let color = match pct {
                95.. => DIAG_ERROR,
                80.. => DIAG_WARN,
                _ => FOCUS,
            };
            div()
                .flex()
                .flex_col()
                .gap(u(5.))
                .child(div().flex().justify_between().child(div().text_color(rgba(TEXT_2)).child(k)).child(div().text_color(rgba(TEXT_3)).child(v)))
                .child(
                    div()
                        .h(u(4.))
                        .rounded_full()
                        .bg(rgba(LINE_STRONG))
                        .child(div().h_full().rounded_full().w(gpui::relative(pct.min(100) as f32 / 100.)).bg(rgba(color))),
                )
        };
        let ends: Vec<&Turn> = c.msgs.iter().filter_map(|m| if let AgentMsg::End(t) = m { Some(t) } else { None }).collect();
        let files: HashSet<&String> = ends.iter().flat_map(|t| &t.files).map(|f| &f.0).collect();
        let asked = c.msgs.iter().filter(|m| matches!(m, AgentMsg::User(_))).count();
        let (used, size) = c.context;
        let t = now().as_secs();
        let limits: Vec<&Limit> = self.agent.limits.iter().filter(|l| l.0 == c.provider).flat_map(|l| &l.1).filter(|l| l.2 > t).collect();
        let model = if c.answering.is_empty() { c.provider.label(&c.model) } else { c.provider.label(&c.answering) };
        let copied = self.agent.copied.as_ref().is_some_and(|c| c.0 == "agent-thread-copy");
        Self::popover_card()
            .id("agent-info-card")
            .top(u(TAB_H + 10.))
            .right(u(8.))
            .w(u(290.))
            .p(u(14.))
            .flex()
            .flex_col()
            .gap(u(7.))
            .text_size(u(SMALL_SIZE))
            .whitespace_normal()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.agent.pick_shut = this.agent.pick.map(|p| (p, Instant::now()));
                this.agent.pick = None;
                cx.notify();
            }))
            .child(row("Agent", c.provider.name().to_string()))
            .child(row("Model", model))
            .child(row("Access", agent::MODES[c.mode].to_string()))
            .child(row("Asked", format!("{}, {} of work", plural(asked, "message"), span(ends.iter().map(|t| t.secs).sum()))))
            .child(row("Changed", if files.is_empty() { "Nothing".into() } else { plural(files.len(), "file") }))
            .when(used > 0, |d| {
                d.child(div().h(px(1.)).my(u(4.)).bg(rgba(LINE))).child(if size > 0 {
                    meter("Context used".into(), format!("{} of {}", count(used), count(size)), (used * 100 / size) as u32)
                } else {
                    row("Context", format!("{} tokens", count(used)))
                })
            })
            .when(!limits.is_empty(), |d| {
                d.child(div().h(px(1.)).my(u(4.)).bg(rgba(LINE)))
                    .children(limits.iter().map(|(k, pct, at)| meter(k.clone(), format!("{pct}%, resets in {}", rough(at - t)), *pct)))
            })
            .child(
                pill_button("agent-thread-copy", if copied { "Copied" } else { "Copy the conversation" }, false)
                    .mt(u(6.))
                    .h(u(28.))
                    .cursor_pointer()
                    .text_color(rgba(TEXT))
                    .hover(|s| s.bg(rgba(ACCENT_SOFT)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(c) = this.chat() {
                            cx.write_to_clipboard(ClipboardItem::new_string(c.markdown()));
                            this.agent.copied = Some(("agent-thread-copy".into(), Instant::now()));
                        }
                        cx.notify();
                    })),
            )
    }

    // ---------- the composer ----------

    /// The files offered for the `@name` being typed, above the composer.
    fn agent_at_menu(&self, at: &At, cx: &mut Context<Self>) -> impl IntoElement {
        let card = Self::popover_card()
            .id("agent-at")
            .w(u(self.agent_w - 18.))
            .p(u(6.))
            .flex()
            .flex_col()
            .text_size(u(SMALL_SIZE))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.agent.at = None;
                cx.notify();
            }))
            .children(at.items.iter().enumerate().map(|(i, f)| {
                let (dir, name) = f.rsplit_once('/').unwrap_or(("", f));
                div()
                    .id(("agent-at-item", i))
                    .h(u(ROW_H))
                    .px(u(8.))
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .rounded(u(R_ROW))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                    .when(i == at.sel, |d| d.bg(rgba(SELECT)))
                    .child(file_mark(name, TEXT_3))
                    .child(div().flex_none().text_color(rgba(TEXT_STRONG)).child(name.to_string()))
                    .child(clip_path(dir.to_string()).text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.agent_at_pick(i);
                        cx.notify();
                    }))
            }));
        div().absolute().top_0().left_0().child(deferred(
            anchored().anchor(gpui::Anchor::BottomLeft).offset(point(px(0.), -u(6.))).snap_to_window_with_margin(u(8.)).child(card),
        ))
    }

    /// What goes with the next message: the open file (a click leaves it out or puts it
    /// back) and pictures, each with a remove button.
    fn agent_extras(&self, cx: &mut Context<Self>) -> Option<Div> {
        let file = self.agent_file();
        if file.is_none() && self.agent.attach.is_empty() {
            return None;
        }
        let off = self.agent.no_file;
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap(u(6.))
                .children(file.map(|(rel, lines)| {
                    let name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
                    let label = match lines {
                        Some((a, z)) if a != z => format!("{name}:{a}-{z}"),
                        Some((a, _)) => format!("{name}:{a}"),
                        None => name.clone(),
                    };
                    div()
                        .id("agent-file-chip")
                        .h(u(24.))
                        .max_w_full()
                        .pl(u(6.))
                        .pr(u(8.))
                        .flex()
                        .items_center()
                        .gap(u(6.))
                        .rounded(u(6.))
                        .border_1()
                        .border_color(rgba(if off { LINE } else { LINE_STRONG }))
                        .text_size(u(TINY_SIZE))
                        .text_color(rgba(if off { TEXT_3 } else { TEXT_2 }))
                        .cursor_pointer()
                        .hover(|s| s.border_color(rgba(ACCENT_LINE)).text_color(rgba(TEXT)))
                        .tooltip(tip(if off { "Not sent. Click to send the open file along" } else { "Sent along. Click to leave it out" }, None))
                        .child(div().flex_none().when(off, |d| d.opacity(0.4)).child(file_mark(&name, TEXT_3)))
                        .child(clip(label).when(off, |d| d.line_through()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.agent.no_file = !this.agent.no_file;
                            this.field = Some(Field::Agent);
                            cx.notify();
                        }))
                }))
                .children(self.agent.attach.iter().enumerate().map(|(i, a)| {
                    div()
                        .id(("agent-attach", i))
                        .group("attach")
                        .relative()
                        .size(u(52.))
                        .rounded(u(8.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(rgba(LINE_STRONG))
                        .bg(rgba(CARD))
                        .tooltip(tip(a.file_name().unwrap_or_default().to_string_lossy().into_owned(), None))
                        .child(img(a.clone()).size_full().object_fit(gpui::ObjectFit::Cover))
                        .child(
                            div()
                                .id(("agent-attach-x", i))
                                .absolute()
                                .top(u(3.))
                                .right(u(3.))
                                .size(u(18.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(rgba(OVERLAY))
                                .invisible()
                                .group_hover("attach", |s| s.visible())
                                .cursor_pointer()
                                .child(icon_sized("x", TEXT_STRONG, 11.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if i < this.agent.attach.len() {
                                        this.agent.attach.remove(i);
                                    }
                                    cx.notify();
                                })),
                        )
                })),
        )
    }

    fn composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chat = self.chat();
        let on = self.agents_on();
        // What this thread uses; with no thread yet, the first signed-in agent.
        let p = chat.map(|c| c.provider).or_else(|| on.first().copied());
        let model = chat.map_or_else(|| p.map_or(String::new(), |p| self.settings.text(&format!("agents.{}.model", p.id())).to_string()), |c| c.model.clone());
        let label = p.map_or(String::new(), |p| p.label(&model));
        let mode = chat.map_or(self.settings.get(settings::Key::AgentAccess) as usize, |c| c.mode);
        let focused = self.field == Some(Field::Agent);
        let running = chat.is_some_and(|c| c.run.is_some());
        let ready = (!self.agent.input.trim().is_empty() || !self.agent.attach.is_empty()) && p.is_some();
        let chip = |id: &'static str, on: bool| {
            div()
                .id(id)
                .h(u(26.))
                .px(u(8.))
                .flex()
                .items_center()
                .gap(u(5.))
                .rounded(u(R_ROW))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT)))
                .when(on, |d| d.bg(rgba(SELECT)))
        };
        let round = |id: &'static str, bg: u32| div().id(id).size(u(30.)).flex().flex_none().items_center().justify_center().rounded_full().bg(rgba(bg));
        let placeholder: SharedString = match p {
            Some(_) if running => "Add a message for when it is done".into(),
            Some(p) => format!("Ask {} anything, @ for a file", p.name()).into(),
            None => "Sign in to an agent to start".into(),
        };
        let queued = chat.and_then(|c| c.queued.as_ref()).map(|q| {
            div()
                .id("agent-queued")
                .h(u(32.))
                .mb(u(6.))
                .pl(u(12.))
                .pr(u(4.))
                .flex()
                .items_center()
                .gap(u(8.))
                .rounded(u(10.))
                .border_1()
                .border_color(rgba(LINE))
                .text_size(u(SMALL_SIZE))
                .text_color(rgba(TEXT_2))
                .child(icon_sized("corner-down-left", TEXT_3, 13.))
                .child(div().flex_none().text_color(rgba(TEXT_3)).child("Next"))
                .child(clip(q.0.lines().next().unwrap_or_default().to_string()).flex_1())
                .child(Self::mini("agent-unqueue", "edit").tooltip(tip("Take it back to edit", None)).on_click(cx.listener(|this, _, _, cx| {
                    if let Some((t, images)) = this.chat_mut().and_then(|c| c.queued.take()) {
                        let typed = std::mem::take(&mut this.agent.input);
                        let text = if typed.trim().is_empty() { t } else { format!("{t}\n\n{typed}") };
                        this.agent.attach.extend(images);
                        this.agent_fill(&text);
                    }
                    cx.notify();
                })))
        });
        div().flex_none().p(u(8.)).children(queued).child(
            div()
                .id("composer")
                .relative()
                .when_some(self.agent.at.as_ref(), |d, at| d.child(self.agent_at_menu(at, cx)))
                .pt(u(10.))
                .pb(u(6.))
                .pl(u(12.))
                .pr(u(8.))
                .flex()
                .flex_col()
                .gap(u(6.))
                .rounded(u(R_COMPOSER))
                .bg(rgba(OVERLAY))
                .border_1()
                .border_color(rgba(if focused { FOCUS } else { LINE_STRONG }))
                .when(!focused, |d| d.hover(|s| s.border_color(rgba(ACCENT_LINE))))
                .drag_over::<ExternalPaths>(|s, _, _, _| s.border_color(rgba(FOCUS)).bg(rgba(ACCENT_SOFT)))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                    this.agent_attach(paths.paths().iter().cloned());
                    this.field = Some(Field::Agent);
                    cx.notify();
                }))
                .children(self.agent_extras(cx))
                .child(
                    div()
                        .id("agent-input")
                        .min_h(u(44.))
                        .max_h(u(180.))
                        .overflow_y_scroll()
                        .cursor_text()
                        .child(self.field_view(Field::Agent, "agent-input", placeholder, true))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                this.field_click(Field::Agent, ev);
                                cx.notify();
                            }),
                        )
                        .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                            if this.field_drag(Field::Agent, ev) {
                                cx.notify();
                            }
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(u(2.))
                        .text_size(u(SMALL_SIZE))
                        .text_color(rgba(TEXT_2))
                        .child(
                            icon_button("agent-attach-add", "attach")
                                .size(u(28.))
                                .tooltip(tip("Attach pictures (or paste, or drop them here)", None))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.stop_propagation();
                                    let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
                                    cx.spawn(async move |this, cx| {
                                        if let Ok(Ok(Some(paths))) = rx.await {
                                            let _ = this.update(cx, |this, cx| {
                                                this.agent_attach(paths);
                                                this.field = Some(Field::Agent);
                                                cx.notify();
                                            });
                                        }
                                    })
                                    .detach();
                                })),
                        )
                        // What this thread runs on; a click lists every signed-in agent and its models.
                        .child(
                            chip("agent-model", self.agent.pick == Some(AgentPick::Model))
                                .min_w_0()
                                .relative()
                                .when(self.agent.pick == Some(AgentPick::Model), |d| d.child(self.agent_menu(AgentPick::Model, cx)))
                                .tooltip(tip("Agent and model", None))
                                .child(icon_sized("sparkles", FOCUS, 13.))
                                // A narrow panel, or a long model name, leaves room for the model only.
                                .when(self.agent_w >= 380. && label.chars().count() < 16 || p.is_none(), |d| d.child(clip(p.map_or("No agent".to_string(), |p| p.name().to_string())).text_color(rgba(TEXT))))
                                .when(p.is_some(), |d| d.child(clip(label.clone()).text_color(rgba(TEXT_3))))
                                .child(icon_sized("chevron-down", TEXT_3, 12.))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.agent_toggle(AgentPick::Model);
                                    cx.notify();
                                })),
                        )
                        .when(p.is_some(), |d| {
                            d.child(
                                chip("agent-access", self.agent.pick == Some(AgentPick::Access))
                                    .flex_none()
                                    .relative()
                                    .when(self.agent.pick == Some(AgentPick::Access), |d| d.child(self.agent_menu(AgentPick::Access, cx)))
                                    .tooltip(tip("What it may do without asking", None))
                                    .child(icon_sized(if mode == 2 { "terminal" } else if mode == 1 { "file-code" } else { "search" }, TEXT_3, 12.))
                                    .child(agent::MODES[mode])
                                    .child(icon_sized("chevron-down", TEXT_3, 12.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.agent_toggle(AgentPick::Access);
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(div().flex_1())
                        // While it works: stop, and send (which waits) once something is typed.
                        .when(running, |d| {
                            d.child(
                                round("agent-stop", if ready { RAISED } else { FOCUS })
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.88))
                                    .tooltip(tip("Stop", None))
                                    .child(icon_sized("square", if ready { TEXT } else { ON_ACCENT }, 12.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.agent_stop();
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(!running || ready, |d| {
                            d.child(
                                round("agent-send", if ready { FOCUS } else { RAISED })
                                    .ml(u(4.))
                                    .when(ready, |d| d.cursor_pointer().hover(|s| s.opacity(0.88)))
                                    .tooltip(tip(if running { "Send when it is done (Enter)" } else { "Send (Enter) · new line: Shift Enter" }, None))
                                    .child(icon_sized("arrow-up", if ready { ON_ACCENT } else { TEXT_3 }, 16.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.agent_send();
                                        this.field = Some(Field::Agent);
                                        cx.notify();
                                    })),
                            )
                        }),
                ),
        )
    }

    // ---------- the panel ----------

    /// No thread showing: ways to begin and the latest threads, or how to get an agent.
    fn agent_start_page(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.agents_on().is_empty() {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(u(10.))
                .px(u(28.))
                .child(icon_sized("sparkles", FOCUS, 26.))
                .child(div().text_size(u(16.)).font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_STRONG)).child("Sign in to an agent"))
                .child(
                    div()
                        .text_center()
                        .text_size(u(SMALL_SIZE))
                        .text_color(rgba(TEXT_3))
                        .child("KI runs the coding agents you already use, on your own sign-in: Claude Code, Codex, Antigravity, Cursor and more."),
                )
                .child(pill_button("agent-settings", "Choose an agent", true).on_click(cx.listener(|this, _, _, cx| {
                    this.open_settings(Some(settings::Cat::Agents));
                    cx.notify();
                })))
                .into_any_element();
        }
        let file = self.agent_file().map(|f| f.0);
        let mut asks: Vec<(&str, &str, String)> = vec![];
        if let Some(f) = &file {
            let name = f.rsplit('/').next().unwrap_or(f);
            asks.push(("file-code", "Explain this file", format!("Explain what {name} does and how it fits into the project.")));
        }
        asks.push(("folder-search", "Show me around the project", "Explain how this project is laid out and where to start reading.".into()));
        if !self.git.changes.is_empty() {
            asks.push(("git-compare", "Review my changes", "Review my uncommitted changes for bugs and anything I missed.".into()));
        }
        let order = self.agent_order();
        let mut page = div()
            .id("agent-start")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .justify_end()
            .px(u(8.))
            .pb(u(8.))
            .gap(u(1.))
            .child(
                div()
                    .px(u(10.))
                    .pb(u(10.))
                    .text_size(u(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(TEXT_STRONG))
                    .child("What are we building?"),
            )
            .children(asks.into_iter().enumerate().map(|(i, (ic, label, text))| {
                div()
                    .id(("agent-ask", i))
                    .h(u(34.))
                    .px(u(10.))
                    .flex()
                    .items_center()
                    .gap(u(10.))
                    .rounded(u(R_ROW))
                    .cursor_pointer()
                    .text_color(rgba(TEXT))
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                    .child(icon_sized(ic, TEXT_3, 15.))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.agent_fill(&text);
                        cx.notify();
                    }))
            }));
        if !order.is_empty() {
            page = page.child(
                div()
                    .mt(u(14.))
                    .px(u(10.))
                    .h(u(28.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(u(SMALL_SIZE))
                    .text_color(rgba(TEXT_2))
                    .child("Recent threads")
                    .when(order.len() > 3, |d| {
                        d.child(
                            div()
                                .id("agent-all")
                                .cursor_pointer()
                                .text_color(rgba(TEXT_3))
                                .hover(|s| s.text_color(rgba(TEXT)))
                                .child(format!("See all {}", order.len()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.agent.list = true;
                                    cx.notify();
                                })),
                        )
                    }),
            );
            for c in order.into_iter().take(3) {
                page = page.child(self.agent_thread(c, false, cx));
            }
        }
        page.into_any_element()
    }

    pub(crate) fn agent_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.agent.list;
        let body = match self.chat().filter(|c| !c.msgs.is_empty()) {
            _ if list => self.agent_threads(cx),
            None => self.agent_start_page(cx),
            Some(c) => {
                let turns = c.turns();
                let n = turns.len();
                // ponytail: lays out every turn each frame; folded turns keep that small. Use a
                // virtual list if very long threads lag.
                let mut log = div()
                    .id("agent-log")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&c.scroll)
                    .px(u(16.))
                    .py(u(12.))
                    .flex()
                    .flex_col()
                    .gap(u(14.));
                for (k, r) in turns.into_iter().enumerate() {
                    log = log.child(self.agent_turn(c, r, k + 1 == n, cx));
                }
                let away = !c.at_bottom();
                self.smooth("agent-log", c.scroll.clone(), log, cx)
                    .when(away, |d| {
                        d.child(
                            div().absolute().bottom(u(8.)).left_0().right_0().flex().justify_center().child(
                                div()
                                    .id("agent-latest")
                                    .size(u(30.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .bg(rgba(OVERLAY))
                                    .border_1()
                                    .border_color(rgba(LINE_STRONG))
                                    .shadow_md()
                                    .cursor_pointer()
                                    .hover(|s| s.border_color(rgba(FOCUS)))
                                    .tooltip(tip("Latest", None))
                                    .child(icon_sized("arrow-down", TEXT, 15.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.smooth.retain(|s| s.0 != "agent-log");
                                        if let Some(c) = this.chat() {
                                            c.scroll.scroll_to_bottom();
                                        }
                                        cx.notify();
                                    })),
                            ),
                        )
                    })
                    .into_any_element()
            }
        };
        div()
            .relative()
            .w(u(self.agent_w))
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(u(R_CARD))
                    .bg(rgba(CARD))
                    .border_1()
                    .border_color(rgba(LINE))
                    .child(self.agent_header(cx))
                    .child(body)
                    .when(!list, |d| d.child(self.composer(cx))),
            )
            // Drag the left edge to resize; double-click puts the width back.
            .child(
                div()
                    .id("agent-resize")
                    .group("agent-resize")
                    .absolute()
                    .top(u(R_CARD))
                    .bottom(u(R_CARD))
                    .left(u(-6.))
                    .w(u(8.))
                    .flex()
                    .justify_center()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .child(
                        div()
                            .w(u(2.))
                            .h_full()
                            .rounded_full()
                            .when(self.agent_drag.is_some(), |d| d.bg(rgba(FOCUS)))
                            .when(self.agent_drag.is_none(), |d| d.group_hover("agent-resize", |s| s.bg(rgba(LINE_STRONG)))),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if ev.click_count >= 2 {
                                this.agent_w = AGENT_W;
                                this.change_setting(settings::Key::AgentWidth, AGENT_W);
                                this.agent_drag = None;
                            } else {
                                this.agent_drag = Some((ev.position.x, this.agent_w));
                            }
                            cx.notify();
                        }),
                    ),
            )
    }
}

/// The fonts and colours of `r`'s text.
pub(crate) fn rich_runs(r: &Rich, color: u32, bold: bool) -> Vec<TextRun> {
    let run = |len: usize, m: Mark| TextRun {
        len,
        font: Font {
            weight: if bold || m.bold { FontWeight::SEMIBOLD } else { FontWeight::NORMAL },
            style: if m.italic { FontStyle::Italic } else { FontStyle::Normal },
            ..font(if m.code { code_font() } else { UI_FONT })
        },
        color: rgba(if m.link { FOCUS } else if m.bold { TEXT_STRONG } else { color }).into(),
        background_color: (m.code && !m.link).then(|| rgba(HOVER).into()),
        underline: None,
        strikethrough: m.strike.then(|| gpui::StrikethroughStyle { thickness: px(1.), color: None }),
    };
    let (mut runs, mut at) = (vec![], 0);
    for (range, m) in &r.marks {
        if range.start > at {
            runs.push(run(range.start - at, Mark::default()));
        }
        runs.push(run(range.len(), *m));
        at = range.end;
    }
    if at < r.text.len() {
        runs.push(run(r.text.len() - at, Mark::default()));
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent::Event;

    #[test]
    fn a_turn_is_kept_and_read_back() {
        let mut c = Chat::new(agent::Provider::Claude, "opus".into(), 1);
        c.title = "Fix it".into();
        c.msgs.push(AgentMsg::User("Fix it".into()));
        let step = |id: &str, name: &str, gist: &str| Event::Tool(Step { id: id.into(), name: name.into(), gist: gist.into(), ..Default::default() });
        let out = |id: &str, adds, failed| Event::Output(Step { id: id.into(), body: "x".into(), adds, failed, ..Default::default() });
        for e in [
            Event::Session("s".into()),
            Event::Delta("Loo".into()),
            Event::Delta("king".into()),
            Event::Text("Looking.".into()),
            Event::File("a.rs".into()),
            step("1", "Edit", "a.rs"),
            Event::File("b.rs".into()),
            step("2", "Edit", "b.rs"),
            out("1", 2, false),
            out("2", 0, true),
            Event::Delta("Do".into()),
            Event::Context(50, 0),
            Event::Delta("ne".into()),
            Event::Context(0, 200),
            Event::Done(None),
        ] {
            c.take(e, &|f| f.to_string());
        }
        let texts: Vec<_> = c.msgs.iter().filter_map(|m| if let AgentMsg::Text(t) = m { Some(t.as_str()) } else { None }).collect();
        assert_eq!(texts, ["Looking.", "Done"]);
        let Some(AgentMsg::End(t)) = c.msgs.last() else { panic!() };
        assert_eq!(t.files, [("a.rs".to_string(), 2, 0)], "an edit that failed changed nothing");
        assert_eq!((c.context, c.turns()), ((50, 200), vec![0..6]));

        let back = Chat::from_json(c.id, &serde_json::from_str(&c.to_json().to_string()).unwrap()).unwrap();
        assert_eq!(back.to_json(), c.to_json());
        assert!(back.markdown().contains("- Edited `a.rs`"));

        // KI closed while the agent worked: the turn reads as stopped.
        c.msgs.pop();
        let back = Chat::from_json(c.id, &c.to_json()).unwrap();
        assert!(matches!(back.msgs.last(), Some(AgentMsg::End(t)) if t.stopped));
    }

    #[test]
    fn steps_read_the_same_for_every_agent() {
        for (name, verb) in [("Edit", "Edited"), ("write_file", "Wrote"), ("readToolCall", "Read"), ("view_file", "Read"), ("run_shell_command", "Ran"), ("WebFetch", "Web"), ("TodoWrite", "Plan"), ("mcp__git__log", "log")] {
            assert_eq!(step_look(name).1, verb, "{name}");
        }
        assert_eq!((span(72), rough(7300), count(48_900)), ("1m 12s".into(), "2 h".into(), "49k".into()));
    }
}
