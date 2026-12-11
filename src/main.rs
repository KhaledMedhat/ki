mod fuzzy;
mod syntax;
mod theme;

use std::{
    borrow::Cow,
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
};

use gpui::{
    AnyElement, App, AssetSource, Bounds, Context, Div, ElementId, FocusHandle, FontStyle,
    FontWeight, HighlightStyle, KeyBinding, KeyDownEvent, MouseButton, PathPromptOptions,
    SharedString, Stateful, StyledText, Svg, TitlebarOptions, Window, WindowBounds,
    WindowControlArea, WindowOptions, actions, div, prelude::*, px, rgba, size, svg, uniform_list,
};
use gpui_platform::application;
use syntax::Kind;
use theme::*;

const IGNORED: &[&str] = &[".git", "target", "node_modules"];
const MAX_FILES: usize = 20_000;
const MAX_RESULTS: usize = 12;

actions!(
    ki,
    [
        QuickOpen,
        ToggleSidebar,
        ToggleAgent,
        CloseTab,
        ZoomIn,
        ZoomOut,
        ZoomReset
    ]
);

// ---------- assets (icons are Lucide, ISC licence: assets/icons/LICENSE) ----------

macro_rules! embed {
    ($($p:literal),* $(,)?) => { &[$(($p, include_bytes!(concat!("../assets/", $p)) as &[u8])),*] };
}
const ASSETS: &[(&str, &[u8])] = embed!(
    "brand/ki.svg",
    "icons/search.svg",
    "icons/git-branch.svg",
    "icons/play.svg",
    "icons/chevron-right.svg",
    "icons/chevron-down.svg",
    "icons/x.svg",
    "icons/minus.svg",
    "icons/square.svg",
    "icons/panel-left.svg",
    "icons/arrow-up.svg",
    "icons/at-sign.svg",
    "icons/sparkles.svg",
    "icons/terminal.svg",
    "icons/folder-search.svg",
    "icons/folder-open.svg",
    "icons/file-code.svg",
    "icons/file.svg",
);

struct Assets;
impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(ASSETS
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, b)| Cow::Borrowed(*b)))
    }
    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(ASSETS.iter().map(|(p, _)| (*p).into()).collect())
    }
}

// ---------- small building blocks ----------

fn icon_sized(name: &str, color: u32, s: f32) -> Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(u(s))
        .flex_none()
        .text_color(rgba(color))
}
fn icon(name: &str, color: u32) -> Svg {
    icon_sized(name, color, ICON)
}

fn icon_button(id: impl Into<ElementId>, name: &str) -> Stateful<Div> {
    div()
        .id(id)
        .size(u(BUTTON))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(u(R_ROW))
        .cursor_pointer()
        .hover(|s| s.bg(rgba(HOVER)))
        .child(icon(name, TEXT_2))
}

fn kbd(text: &'static str) -> Div {
    div()
        .flex_none()
        .h(u(20.))
        .px(u(6.))
        .flex()
        .items_center()
        .rounded(u(5.))
        .bg(rgba(RAISED))
        .border_1()
        .border_color(rgba(LINE_STRONG))
        .text_size(u(TINY_SIZE))
        .text_color(rgba(TEXT_2))
        .child(text)
}

fn ki_mark(w: f32, color: u32) -> Svg {
    svg()
        .path("brand/ki.svg")
        .w(u(w))
        .h(u(w * 256. / 304.))
        .flex_none()
        .text_color(rgba(color))
}

fn file_icon(name: &str) -> &'static str {
    const CODE: &[&str] = &[
        "rs", "ts", "tsx", "js", "mjs", "jsx", "py", "go", "c", "h", "cpp", "cs", "java", "html",
        "css", "json", "toml", "yml", "yaml", "sh", "ps1",
    ];
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    if CODE.contains(&ext) {
        "file-code"
    } else {
        "file"
    }
}

// ---------- model ----------

struct Entry {
    path: PathBuf,
    name: SharedString,
    depth: usize,
    is_dir: bool,
    expanded: bool,
}

struct Line {
    text: SharedString,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
}

struct Tab {
    path: PathBuf,
    title: SharedString,
    lines: Vec<Line>,
}

#[derive(PartialEq)]
enum Popover {
    None,
    Project { sel: usize },
    QuickOpen { query: String, sel: usize },
}

#[derive(Clone, Copy)]
enum ProjectAction {
    Terminal,
    CargoRun,
    Reveal,
    OpenFolder,
}

struct Ki {
    focus: FocusHandle,
    root: PathBuf,
    branch: Option<String>,
    entries: Vec<Entry>,
    files: Vec<String>, // relative paths for quick open, filled on first use
    tabs: Vec<Tab>,
    active: Option<usize>,
    show_sidebar: bool,
    show_agent: bool,
    popover: Popover,
}

fn visible(name: &str) -> bool {
    !IGNORED.contains(&name)
}

fn read_dir_sorted(dir: &Path, depth: usize) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut v: Vec<Entry> = rd
        .flatten()
        .filter(|e| visible(&e.file_name().to_string_lossy()))
        .map(|e| {
            let path = e.path();
            Entry {
                name: e.file_name().to_string_lossy().into_owned().into(),
                is_dir: path.is_dir(),
                path,
                depth,
                expanded: false,
            }
        })
        .collect();
    v.sort_by_key(|e| (!e.is_dir, e.name.to_lowercase()));
    v
}

/// Expands or collapses the folder at `ix` in the flat tree.
fn toggle_dir(entries: &mut Vec<Entry>, ix: usize) {
    let e = &mut entries[ix];
    e.expanded = !e.expanded;
    let depth = e.depth;
    if e.expanded {
        let kids = read_dir_sorted(&e.path, depth + 1);
        entries.splice(ix + 1..ix + 1, kids);
    } else {
        let end = entries[ix + 1..]
            .iter()
            .position(|c| c.depth <= depth)
            .map_or(entries.len(), |p| ix + 1 + p);
        entries.drain(ix + 1..end);
    }
}

/// All files under `root` (relative, '/'-separated), skipping ignored and hidden folders.
fn walk(root: &Path) -> Vec<String> {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            if path.is_dir() {
                if visible(&name) && !name.starts_with('.') {
                    stack.push(path);
                }
            } else if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= MAX_FILES {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

fn style_for(kind: Kind) -> HighlightStyle {
    let color = match kind {
        Kind::Keyword => SYN_KEYWORD,
        Kind::String => SYN_STRING,
        Kind::Function => SYN_FUNCTION,
        Kind::Number => SYN_NUMBER,
        Kind::SelfKw => SYN_SELF,
        Kind::Comment => SYN_COMMENT,
    };
    HighlightStyle {
        color: Some(rgba(color).into()),
        font_style: (kind == Kind::Comment).then_some(FontStyle::Italic),
        ..Default::default()
    }
}

fn read_lines(path: &Path) -> Vec<Line> {
    let plain = |t: String| Line {
        text: t.into(),
        highlights: vec![],
    };
    let text = match std::fs::read(path) {
        Ok(bytes) if bytes.contains(&0) => return vec![plain("(binary file)".into())],
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => return vec![plain(format!("(cannot read: {e})"))],
    };
    let rust = path.extension().is_some_and(|e| e == "rs");
    let mut lines: Vec<Line> = text
        .lines()
        .map(|l| {
            let t = l.replace('\t', "    ");
            let highlights = if rust {
                syntax::highlight_rust(&t)
                    .into_iter()
                    .map(|(r, k)| (r, style_for(k)))
                    .collect()
            } else {
                vec![]
            };
            Line {
                text: t.into(),
                highlights,
            }
        })
        .collect();
    if lines.is_empty() {
        lines.push(plain(String::new()));
    }
    lines
}

fn git_branch(root: &Path) -> Option<String> {
    let head = std::fs::read_to_string(root.join(".git/HEAD")).ok()?;
    Some(
        head.trim()
            .strip_prefix("ref: refs/heads/")
            .unwrap_or("detached")
            .to_string(),
    )
}

fn language(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "rs" => "Rust",
        "toml" => "TOML",
        "md" => "Markdown",
        "json" => "JSON",
        "html" => "HTML",
        "css" => "CSS",
        "js" | "mjs" => "JavaScript",
        "ts" => "TypeScript",
        "svg" => "SVG",
        _ => "Plain Text",
    }
}

/// Which tab is active after closing `closed`, given `len` tabs remain.
fn active_after_close(active: usize, closed: usize, len: usize) -> Option<usize> {
    (len > 0).then(|| {
        active
            .saturating_sub((closed < active) as usize)
            .min(len - 1)
    })
}

/// Opens a PowerShell window in `dir`, optionally running a command.
fn open_terminal(dir: &Path, run: Option<&str>) {
    let mut ps = format!(
        "Set-Location -LiteralPath '{}'",
        dir.display().to_string().replace('\'', "''")
    );
    if let Some(cmd) = run {
        ps = format!("{ps}; {cmd}");
    }
    let _ = Command::new("cmd")
        .args(["/C", "start", "", "powershell", "-NoExit", "-Command", &ps])
        .spawn();
}

impl Ki {
    fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            entries: read_dir_sorted(&root, 0),
            branch: git_branch(&root),
            root,
            files: vec![],
            tabs: vec![],
            active: None,
            show_sidebar: true,
            show_agent: false,
            popover: Popover::None,
        }
    }

    fn set_root(&mut self, root: PathBuf) {
        self.entries = read_dir_sorted(&root, 0);
        self.branch = git_branch(&root);
        self.files.clear();
        self.tabs.clear();
        self.active = None;
        self.root = root;
    }

    fn click_entry(&mut self, ix: usize) {
        if self.entries[ix].is_dir {
            toggle_dir(&mut self.entries, ix);
        } else {
            self.open(self.entries[ix].path.clone());
        }
    }

    fn open(&mut self, path: PathBuf) {
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            self.active = Some(i);
            return;
        }
        let title = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
            .into();
        self.tabs.push(Tab {
            lines: read_lines(&path),
            path,
            title,
        });
        self.active = Some(self.tabs.len() - 1);
    }

    fn close(&mut self, i: usize) {
        self.tabs.remove(i);
        self.active = self
            .active
            .and_then(|a| active_after_close(a, i, self.tabs.len()));
    }

    fn active_tab(&self) -> Option<&Tab> {
        self.active.map(|i| &self.tabs[i])
    }

    fn root_name(&self) -> String {
        self.root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    // ---------- popovers ----------

    fn project_items(
        &self,
    ) -> Vec<(
        ProjectAction,
        &'static str,
        &'static str,
        Option<&'static str>,
    )> {
        let mut v = vec![(
            ProjectAction::Terminal,
            "terminal",
            "Open terminal here",
            None,
        )];
        if self.root.join("Cargo.toml").exists() {
            v.push((ProjectAction::CargoRun, "play", "Run cargo run", None));
        }
        v.push((
            ProjectAction::Reveal,
            "folder-search",
            "Reveal in File Explorer",
            None,
        ));
        v.push((
            ProjectAction::OpenFolder,
            "folder-open",
            "Open another folder…",
            Some("Ctrl O"),
        ));
        v
    }

    fn run_project_action(&mut self, a: ProjectAction, cx: &mut Context<Self>) {
        self.popover = Popover::None;
        match a {
            ProjectAction::Terminal => open_terminal(&self.root, None),
            ProjectAction::CargoRun => open_terminal(&self.root, Some("cargo run")),
            ProjectAction::Reveal => {
                let _ = Command::new("explorer").arg(&self.root).spawn();
            }
            ProjectAction::OpenFolder => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Open folder".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(mut paths))) = rx.await {
                        if let Some(p) = paths.pop() {
                            let _ = this.update(cx, |this, cx| {
                                this.set_root(p);
                                cx.notify();
                            });
                        }
                    }
                })
                .detach();
            }
        }
    }

    fn quick_open_results(&self, query: &str) -> Vec<(String, Vec<usize>)> {
        let mut hits: Vec<(u32, &String, Vec<usize>)> = self
            .files
            .iter()
            .filter_map(|f| fuzzy::score(query, f).map(|(s, p)| (s, f, p)))
            .collect();
        hits.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.len().cmp(&b.1.len())));
        hits.into_iter()
            .take(MAX_RESULTS)
            .map(|(_, f, p)| (f.clone(), p))
            .collect()
    }

    fn open_quick_open(&mut self) {
        if self.files.is_empty() {
            self.files = walk(&self.root);
        }
        self.popover = Popover::QuickOpen {
            query: String::new(),
            sel: 0,
        };
    }

    fn on_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let plain = !ev.keystroke.modifiers.control && !ev.keystroke.modifiers.alt;
        if key == "escape" && self.popover != Popover::None {
            self.popover = Popover::None;
            return cx.notify();
        }
        let len = match &self.popover {
            Popover::None => return,
            Popover::Project { .. } => self.project_items().len(),
            Popover::QuickOpen { query, .. } => self.quick_open_results(query).len(),
        };
        let mut chosen = None;
        match &mut self.popover {
            Popover::Project { sel } | Popover::QuickOpen { sel, .. } if key == "down" => {
                *sel = (*sel + 1).min(len.saturating_sub(1))
            }
            Popover::Project { sel } | Popover::QuickOpen { sel, .. } if key == "up" => {
                *sel = sel.saturating_sub(1)
            }
            Popover::Project { sel } | Popover::QuickOpen { sel, .. } if key == "enter" => {
                chosen = Some(*sel)
            }
            Popover::QuickOpen { query, sel } if key == "backspace" => {
                query.pop();
                *sel = 0;
            }
            Popover::QuickOpen { query, sel } if plain => {
                if let Some(ch) = ev
                    .keystroke
                    .key_char
                    .as_deref()
                    .filter(|c| !c.chars().any(char::is_control))
                {
                    query.push_str(ch);
                    *sel = 0;
                }
            }
            _ => return,
        }
        if let Some(i) = chosen {
            match &self.popover {
                Popover::Project { .. } => {
                    if let Some(a) = self.project_items().get(i).map(|x| x.0) {
                        self.run_project_action(a, cx);
                    }
                }
                Popover::QuickOpen { query, .. } => {
                    if let Some((rel, _)) = self.quick_open_results(query).into_iter().nth(i) {
                        let path = self.root.join(rel);
                        self.popover = Popover::None;
                        self.open(path);
                    }
                }
                Popover::None => {}
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    // ---------- sidebar ----------

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let section = |title: &'static str, right: AnyElement| {
            div()
                .h(u(32.))
                .mt(u(8.))
                .px(u(10.))
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .text_size(u(SMALL_SIZE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgba(TEXT_2))
                .child(title)
                .child(right)
        };
        let row = |id: ElementId, selected: bool| {
            div()
                .id(id)
                .w_full()
                .h(u(ROW_H))
                .flex()
                .flex_none()
                .items_center()
                .gap(u(6.))
                .px(u(10.))
                .rounded(u(R_ROW))
                .cursor_pointer()
                .whitespace_nowrap()
                .text_color(rgba(if selected { TEXT_STRONG } else { TEXT }))
                .hover(|s| s.bg(rgba(HOVER)))
                .when(selected, |d| d.bg(rgba(SELECT)))
        };
        let project_open = matches!(self.popover, Popover::Project { .. });

        div()
            .w(u(SIDEBAR_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .pt(u(8.))
            .px(u(10.))
            .pb(u(10.))
            .gap(u(2.))
            // top row
            .child(
                div()
                    .h(u(BAR_H))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(6.))
                    .px(u(4.))
                    .child(
                        icon_button("toggle-sidebar", "panel-left").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.show_sidebar = false;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(TEXT_STRONG))
                            .child("KI"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .window_control_area(WindowControlArea::Drag),
                    ),
            )
            // project card -> project popover
            .child(
                div()
                    .id("project")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(10.))
                    .p(u(8.))
                    .my(u(4.))
                    .rounded(u(R_CARD))
                    .cursor_pointer()
                    .bg(rgba(if project_open { SELECT } else { HOVER }))
                    .hover(|s| s.bg(rgba(SELECT)))
                    .child(
                        div()
                            .size(u(BUTTON))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .rounded(u(R_ROW))
                            .bg(rgba(RAISED))
                            .child(ki_mark(18., TEXT_STRONG)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgba(TEXT_STRONG))
                                    .child(self.root_name()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(u(4.))
                                    .text_size(u(TINY_SIZE))
                                    .text_color(rgba(TEXT_2))
                                    .whitespace_nowrap()
                                    .when_some(self.branch.clone(), |d, b| {
                                        d.child(icon_sized("git-branch", TEXT_2, 13.))
                                            .child(format!("{b} ·"))
                                    })
                                    .child(self.root.display().to_string()),
                            ),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.popover = match this.popover {
                            Popover::Project { .. } => Popover::None,
                            _ => Popover::Project { sel: 0 },
                        };
                        cx.notify();
                    })),
            )
            // search
            .child(
                div()
                    .id("search-files")
                    .h(u(36.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(10.))
                    .px(u(10.))
                    .rounded(u(R_ROW))
                    .cursor_pointer()
                    .text_color(rgba(TEXT_2))
                    .hover(|s| s.bg(rgba(HOVER)))
                    .child(icon("search", TEXT_2))
                    .child(div().flex_1().child("Search files"))
                    .child(kbd("Ctrl P"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_quick_open();
                        cx.notify();
                    })),
            )
            // open editors
            .when(!self.tabs.is_empty(), |d| {
                d.child(section(
                    "Open editors",
                    div().child(self.tabs.len().to_string()).into_any_element(),
                ))
                .children(self.tabs.iter().enumerate().map(|(i, t)| {
                    row(
                        ElementId::NamedInteger("open".into(), i as u64),
                        self.active == Some(i),
                    )
                    .child(icon(file_icon(&t.title), TEXT_3))
                    .child(t.title.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active = Some(i);
                        cx.notify();
                    }))
                }))
            })
            // files
            .child(section(
                "Files",
                icon_sized("chevron-down", TEXT_2, ICON_SM).into_any_element(),
            ))
            .child(
                uniform_list(
                    "tree",
                    self.entries.len(),
                    cx.processor(move |this, range: Range<usize>, _window, cx| {
                        let open = this.active_tab().map(|t| t.path.clone());
                        range
                            .map(|ix| {
                                let e = &this.entries[ix];
                                let lead = if e.is_dir {
                                    icon(
                                        if e.expanded {
                                            "chevron-down"
                                        } else {
                                            "chevron-right"
                                        },
                                        TEXT_2,
                                    )
                                } else {
                                    icon(file_icon(&e.name), TEXT_3)
                                };
                                div()
                                    .id(ix)
                                    .w_full()
                                    .h(u(ROW_H))
                                    .flex()
                                    .items_center()
                                    .gap(u(6.))
                                    .pl(u(10. + e.depth as f32 * 14.))
                                    .pr(u(10.))
                                    .rounded(u(R_ROW))
                                    .cursor_pointer()
                                    .whitespace_nowrap()
                                    .text_color(rgba(if open.as_ref() == Some(&e.path) {
                                        TEXT_STRONG
                                    } else {
                                        TEXT
                                    }))
                                    .hover(|s| s.bg(rgba(HOVER)))
                                    .when(open.as_ref() == Some(&e.path), |d| d.bg(rgba(SELECT)))
                                    .child(lead)
                                    .child(e.name.clone())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.click_entry(ix);
                                        cx.notify();
                                    }))
                            })
                            .collect()
                    }),
                )
                .flex_1(),
            )
    }

    // ---------- main area ----------

    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let control = |id: &'static str, name: &str, area: WindowControlArea, danger: bool| {
            div()
                .id(id)
                .size(u(BUTTON))
                .flex()
                .items_center()
                .justify_center()
                .rounded(u(R_ROW))
                .window_control_area(area)
                .hover(move |s| s.bg(rgba(if danger { CLOSE_HOVER } else { HOVER })))
                .child(icon(name, TEXT_2))
        };
        let crumbs: Vec<String> = match self.active_tab() {
            Some(t) => std::iter::once(self.root_name())
                .chain(
                    t.path
                        .strip_prefix(&self.root)
                        .unwrap_or(&t.path)
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned()),
                )
                .collect(),
            None => vec![self.root_name()],
        };
        let n = crumbs.len();
        div()
            .h(u(BAR_H))
            .flex()
            .flex_none()
            .items_center()
            .gap(u(6.))
            .pl(u(8.))
            .pr(u(6.))
            .when(!self.show_sidebar, |d| {
                d.child(
                    icon_button("show-sidebar", "panel-left").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.show_sidebar = true;
                            cx.notify();
                        },
                    )),
                )
            })
            .children(crumbs.into_iter().enumerate().flat_map(move |(i, c)| {
                let last = i + 1 == n;
                let mut v = vec![
                    div()
                        .text_color(rgba(if last { TEXT_STRONG } else { TEXT_2 }))
                        .when(last, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(c)
                        .into_any_element(),
                ];
                if !last {
                    v.push(icon_sized("chevron-right", TEXT_3, 14.).into_any_element());
                }
                v
            }))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(
                icon_button("top-search", "search").on_click(cx.listener(|this, _, _, cx| {
                    this.open_quick_open();
                    cx.notify();
                })),
            )
            .child(
                icon_button("top-agent", "sparkles")
                    .when(self.show_agent, |d| d.bg(rgba(SELECT)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_agent = !this.show_agent;
                        cx.notify();
                    })),
            )
            .child(
                icon_button("top-terminal", "terminal").on_click(cx.listener(|this, _, _, _| {
                    open_terminal(&this.root, None);
                })),
            )
            .child(div().w(u(8.)))
            .child(control("win-min", "minus", WindowControlArea::Min, false))
            .child(control("win-max", "square", WindowControlArea::Max, false))
            .child(control("win-close", "x", WindowControlArea::Close, true))
    }

    fn tabs_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .gap(u(4.))
            .px(u(8.))
            .pt(u(8.))
            .children(self.tabs.iter().enumerate().map(|(i, t)| {
                let on = self.active == Some(i);
                div()
                    .id(ElementId::NamedInteger("tab".into(), i as u64))
                    .group("tab")
                    .h(u(TAB_H))
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .pl(u(12.))
                    .pr(u(6.))
                    .rounded(u(R_ROW))
                    .cursor_pointer()
                    .text_color(rgba(if on { TEXT_STRONG } else { TEXT_2 }))
                    .hover(|s| s.bg(rgba(HOVER)))
                    .when(on, |d| d.bg(rgba(RAISED)))
                    .child(t.title.clone())
                    .child(
                        div()
                            .id(ElementId::NamedInteger("close".into(), i as u64))
                            .size(u(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(u(6.))
                            .when(!on, |d| d.invisible().group_hover("tab", |s| s.visible()))
                            .hover(|s| s.bg(rgba(HOVER)))
                            .child(icon_sized("x", if on { TEXT_STRONG } else { TEXT_2 }, 14.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close(i);
                                cx.notify();
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if i < this.tabs.len() {
                            this.active = Some(i);
                            cx.notify();
                        }
                    }))
            }))
    }

    fn empty_state(&self) -> AnyElement {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(u(14.))
            .pb(u(120.))
            .child(ki_mark(96., 0xffffff17))
            .child(div().text_color(rgba(TEXT_2)).child("Open a file to start"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .text_size(u(SMALL_SIZE))
                    .text_color(rgba(TEXT_3))
                    .child(kbd("Ctrl P"))
                    .child("Search files")
                    .child(div().w(u(12.)))
                    .child(kbd("Ctrl B"))
                    .child("Toggle sidebar")
                    .child(div().w(u(12.)))
                    .child(kbd("Ctrl L"))
                    .child("Agent"),
            )
            .into_any_element()
    }

    fn code_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let len = self.active_tab().map_or(0, |t| t.lines.len());
        uniform_list(
            "lines",
            len,
            cx.processor(|this, range: Range<usize>, _window, _cx| {
                let lines = &this.active_tab().unwrap().lines;
                range
                    .map(|ix| {
                        let row = div()
                            .flex()
                            .h(u(CODE_LINE))
                            .items_center()
                            .whitespace_nowrap();
                        let l = &lines[ix];
                        row.child(
                            div()
                                .w(u(GUTTER_W))
                                .pr(u(22.))
                                .flex_none()
                                .text_right()
                                .text_color(rgba(GUTTER))
                                .child((ix + 1).to_string()),
                        )
                        .child(
                            StyledText::new(l.text.clone()).with_highlights(l.highlights.clone()),
                        )
                    })
                    .collect()
            }),
        )
        .flex_1()
        .pt(u(10.))
        .font_family(CODE_FONT)
        .text_size(u(CODE_SIZE))
        .text_color(rgba(CODE))
        .into_any_element()
    }

    fn composer(&self) -> impl IntoElement {
        div().flex_none().p(u(8.)).child(
            div()
                .pt(u(12.))
                .pb(u(10.))
                .pl(u(16.))
                .pr(u(12.))
                .rounded(u(R_COMPOSER))
                .bg(rgba(OVERLAY))
                .border_1()
                .border_color(rgba(LINE_STRONG))
                .child(
                    div()
                        .h(u(26.))
                        .text_color(rgba(TEXT_3))
                        .child("Ask KI anything"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(u(6.))
                        .text_size(u(SMALL_SIZE))
                        .text_color(rgba(TEXT_2))
                        .when_some(self.active_tab(), |d, t| {
                            d.child(
                                div()
                                    .h(u(28.))
                                    .px(u(10.))
                                    .flex()
                                    .items_center()
                                    .gap(u(6.))
                                    .rounded(u(R_ROW))
                                    .bg(rgba(RAISED))
                                    .child(icon_sized("at-sign", TEXT_2, ICON_SM))
                                    .child(t.title.clone()),
                            )
                        })
                        .child(
                            div()
                                .h(u(28.))
                                .px(u(10.))
                                .flex()
                                .items_center()
                                .gap(u(6.))
                                .child(icon_sized("sparkles", TEXT_2, ICON_SM))
                                .child("Agent"),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .size(u(BUTTON))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(rgba(0xffffff40))
                                .child(icon("arrow-up", CARD)),
                        ),
                ),
        )
    }

    fn agent_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(u(AGENT_W))
            .flex_none()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(u(R_CARD))
            .bg(rgba(CARD))
            .border_1()
            .border_color(rgba(LINE))
            .child(
                div()
                    .h(u(TAB_H + 8.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(8.))
                    .pl(u(14.))
                    .pr(u(6.))
                    .pt(u(4.))
                    .child(icon_sized("sparkles", TEXT_2, ICON_SM))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_STRONG)).child("Agent"))
                    .child(div().flex_1())
                    .child(kbd("Ctrl L"))
                    .child(icon_button("agent-close", "x").on_click(cx.listener(|this, _, _, cx| {
                        this.show_agent = false;
                        cx.notify();
                    }))),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(u(8.))
                    .px(u(32.))
                    .child(icon_sized("sparkles", TEXT_3, 28.))
                    .child(div().text_color(rgba(TEXT_2)).child("The agent arrives in a later version"))
                    .child(
                        div()
                            .text_center()
                            .text_size(u(SMALL_SIZE))
                            .text_color(rgba(TEXT_3))
                            .child("It will read your open file and project, and propose edits you can accept or reject."),
                    ),
            )
            .child(self.composer())
    }

    fn status_bar(&self) -> impl IntoElement {
        let item = || div().flex().items_center().gap(u(5.));
        div()
            .h(u(STATUS_H))
            .flex()
            .flex_none()
            .items_center()
            .gap(u(16.))
            .px(u(8.))
            .text_size(u(TINY_SIZE))
            .text_color(rgba(TEXT_3))
            .when_some(self.branch.clone(), |d, b| {
                d.child(item().child(icon_sized("git-branch", TEXT_3, 14.)).child(b))
            })
            .child(div().flex_1())
            .when(zoom() != 100, |d| d.child(format!("Zoom {}%", zoom())))
            .when_some(self.active_tab(), |d, t| {
                d.child(format!("{} lines", t.lines.len()))
                    .child("UTF-8")
                    .child(language(&t.path))
            })
    }

    fn main_area(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.active_tab().is_some() {
            self.code_view(cx)
        } else {
            self.empty_state()
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .pt(u(8.))
            .pr(u(8.))
            .pb(u(0.))
            .when(!self.show_sidebar, |d| d.pl(u(8.)))
            .child(self.top_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(u(8.))
                    .child(self.editor_card(body, cx))
                    .when(self.show_agent, |d| d.child(self.agent_panel(cx))),
            )
            .child(self.status_bar())
    }

    fn editor_card(&self, body: AnyElement, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(u(R_CARD))
            .bg(rgba(CARD))
            .border_1()
            .border_color(rgba(LINE))
            .when(!self.tabs.is_empty(), |d| d.child(self.tabs_row(cx)))
            .child(body)
    }

    // ---------- popover layers ----------

    fn popover_item(id: ElementId, ic: &str, label: SharedString, selected: bool) -> Stateful<Div> {
        div()
            .id(id)
            .h(u(ITEM_H))
            .flex()
            .items_center()
            .gap(u(12.))
            .px(u(10.))
            .rounded(u(R_ROW))
            .cursor_pointer()
            .border_2()
            .border_color(rgba(if selected { FOCUS } else { 0 }))
            .text_color(rgba(if selected { TEXT_STRONG } else { TEXT }))
            .hover(|s| s.bg(rgba(HOVER)))
            .when(selected, |d| d.bg(rgba(SELECT)))
            .child(icon(ic, TEXT_2))
            .child(div().flex_1().child(label))
    }

    fn popover_card() -> Div {
        div()
            .absolute()
            .occlude()
            .rounded(u(R_POP))
            .bg(rgba(OVERLAY))
            .border_1()
            .border_color(rgba(LINE_STRONG))
            .shadow_lg()
    }

    fn popover_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dim = matches!(self.popover, Popover::QuickOpen { .. });
        let card: AnyElement = match &self.popover {
            Popover::None => return None,
            Popover::Project { sel } => {
                let sel = *sel;
                Self::popover_card()
                    .left(u(18.))
                    .top(u(112.))
                    .w(u(300.))
                    .p(u(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(10.))
                            .px(u(10.))
                            .pt(u(8.))
                            .pb(u(10.))
                            .child(
                                div()
                                    .size(u(BUTTON))
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .rounded(u(R_ROW))
                                    .bg(rgba(RAISED))
                                    .child(ki_mark(18., TEXT_STRONG)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgba(TEXT_STRONG))
                                            .child(self.root_name()),
                                    )
                                    .child(
                                        div()
                                            .text_size(u(TINY_SIZE))
                                            .text_color(rgba(TEXT_2))
                                            .child(self.root.display().to_string()),
                                    ),
                            ),
                    )
                    .children(self.project_items().into_iter().enumerate().map(
                        |(i, (a, ic, label, key))| {
                            let item = Self::popover_item(
                                ElementId::NamedInteger("proj".into(), i as u64),
                                ic,
                                label.into(),
                                i == sel,
                            )
                            .when_some(key, |d, k| d.child(kbd(k)))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.run_project_action(a, cx);
                                    cx.notify();
                                },
                            ));
                            if matches!(a, ProjectAction::OpenFolder) {
                                div()
                                    .child(div().h_px().mx(u(4.)).my(u(6.)).bg(rgba(LINE)))
                                    .child(item)
                                    .into_any_element()
                            } else {
                                item.into_any_element()
                            }
                        },
                    ))
                    .into_any_element()
            }
            Popover::QuickOpen { query, sel } => {
                let sel = *sel;
                let results = self.quick_open_results(query);
                let empty = results.is_empty();
                div()
                    .absolute()
                    .top(u(56.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        Self::popover_card()
                            .relative()
                            .w(u(640.))
                            .child(
                                div()
                                    .h(u(52.))
                                    .flex()
                                    .items_center()
                                    .gap(u(12.))
                                    .px(u(16.))
                                    .border_b_1()
                                    .border_color(rgba(LINE))
                                    .text_size(u(15.))
                                    .child(icon("search", TEXT_2))
                                    .child(if query.is_empty() {
                                        div()
                                            .flex()
                                            .items_center()
                                            .text_color(rgba(TEXT_3))
                                            .child(div().w(u(2.)).h(u(20.)).bg(rgba(TEXT_STRONG)))
                                            .child("Type a file name")
                                    } else {
                                        div()
                                            .flex()
                                            .items_center()
                                            .text_color(rgba(TEXT_STRONG))
                                            .child(query.clone())
                                            .child(div().w(u(2.)).h(u(20.)).bg(rgba(TEXT_STRONG)))
                                    }),
                            )
                            .child(
                                div()
                                    .p(u(6.))
                                    .when(empty, |d| {
                                        d.child(
                                            div()
                                                .h(u(ITEM_H))
                                                .px(u(10.))
                                                .flex()
                                                .items_center()
                                                .text_color(rgba(TEXT_3))
                                                .child("No matching files"),
                                        )
                                    })
                                    .children(results.into_iter().enumerate().map(
                                        |(i, (rel, pos))| {
                                            let name_start = rel.rfind('/').map_or(0, |p| p + 1);
                                            let name = rel[name_start..].to_string();
                                            let dir = if name_start > 0 {
                                                rel[..name_start - 1].to_string()
                                            } else {
                                                String::new()
                                            };
                                            let hl: Vec<(Range<usize>, HighlightStyle)> = pos
                                                .iter()
                                                .filter(|&&p| p >= name_start)
                                                .map(|&p| {
                                                    let len = rel[p..]
                                                        .chars()
                                                        .next()
                                                        .map_or(1, char::len_utf8);
                                                    (
                                                        p - name_start..p - name_start + len,
                                                        HighlightStyle {
                                                            color: Some(rgba(FOCUS).into()),
                                                            font_weight: Some(FontWeight::BOLD),
                                                            ..Default::default()
                                                        },
                                                    )
                                                })
                                                .collect();
                                            let full = self.root.join(&rel);
                                            div()
                                                .id(ElementId::NamedInteger("qo".into(), i as u64))
                                                .h(u(ITEM_H))
                                                .flex()
                                                .items_center()
                                                .gap(u(12.))
                                                .px(u(10.))
                                                .rounded(u(R_ROW))
                                                .cursor_pointer()
                                                .text_color(rgba(if i == sel {
                                                    TEXT_STRONG
                                                } else {
                                                    TEXT
                                                }))
                                                .hover(|s| s.bg(rgba(HOVER)))
                                                .when(i == sel, |d| d.bg(rgba(SELECT)))
                                                .child(icon(file_icon(&name), TEXT_2))
                                                .child(StyledText::new(name).with_highlights(hl))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .text_size(u(SMALL_SIZE))
                                                        .text_color(rgba(TEXT_3))
                                                        .child(dir),
                                                )
                                                .when(i == sel, |d| d.child(kbd("Enter")))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.popover = Popover::None;
                                                    this.open(full.clone());
                                                    cx.notify();
                                                }))
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(u(16.))
                                    .px(u(16.))
                                    .py(u(10.))
                                    .border_t_1()
                                    .border_color(rgba(LINE))
                                    .text_size(u(TINY_SIZE))
                                    .text_color(rgba(TEXT_3))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(u(6.))
                                            .child(kbd("↑"))
                                            .child(kbd("↓"))
                                            .child("move"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(u(6.))
                                            .child(kbd("Enter"))
                                            .child("open"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(u(6.))
                                            .child(kbd("Esc"))
                                            .child("close"),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .when(dim, |d| d.bg(rgba(SCRIM)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.popover = Popover::None;
                                cx.notify();
                            }),
                        ),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

impl Render for Ki {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus)
            .key_context("Ki")
            .on_action(cx.listener(|this, _: &QuickOpen, _, cx| {
                this.open_quick_open();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.show_sidebar = !this.show_sidebar;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleAgent, _, cx| {
                this.show_agent = !this.show_agent;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CloseTab, _, cx| {
                if let Some(i) = this.active {
                    this.close(i);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|_, _: &ZoomIn, _, cx| {
                set_zoom(zoom() + 10);
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &ZoomOut, _, cx| {
                set_zoom(zoom().saturating_sub(10));
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &ZoomReset, _, cx| {
                set_zoom(100);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_key(ev, cx)))
            .relative()
            .size_full()
            .flex()
            .bg(rgba(CANVAS))
            .text_color(rgba(TEXT))
            .font_family(UI_FONT)
            .text_size(u(UI_SIZE))
            .when(self.show_sidebar, |d| d.child(self.sidebar(cx)))
            .child(self.main_area(cx))
            .children(self.popover_layer(cx))
    }
}

fn main() {
    let root = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().expect("no current dir"));
    let root = std::path::absolute(&root).unwrap_or(root);

    application().with_assets(Assets).run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("ctrl-p", QuickOpen, None),
            KeyBinding::new("ctrl-b", ToggleSidebar, None),
            KeyBinding::new("ctrl-l", ToggleAgent, None),
            KeyBinding::new("ctrl-w", CloseTab, None),
            KeyBinding::new("ctrl-=", ZoomIn, None),
            KeyBinding::new("ctrl-+", ZoomIn, None),
            KeyBinding::new("ctrl--", ZoomOut, None),
            KeyBinding::new("ctrl-0", ZoomReset, None),
        ]);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("KI".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(|cx| Ki::new(root, cx));
                view.read(cx).focus.clone().focus(window, cx);
                view
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_tabs_keeps_active_in_range() {
        assert_eq!(active_after_close(2, 0, 2), Some(1)); // closed left of active: shift
        assert_eq!(active_after_close(0, 1, 1), Some(0)); // closed right: stay
        assert_eq!(active_after_close(1, 1, 1), Some(0)); // closed active (last): clamp
        assert_eq!(active_after_close(0, 0, 0), None); // nothing left
    }

    #[test]
    fn tree_expands_and_collapses() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut entries = read_dir_sorted(&root, 0);
        let before = entries.len();
        let src = entries.iter().position(|e| &*e.name == "src").unwrap();
        toggle_dir(&mut entries, src);
        assert!(
            entries
                .iter()
                .any(|e| &*e.name == "main.rs" && e.depth == 1)
        );
        toggle_dir(&mut entries, src);
        assert_eq!(entries.len(), before);
    }

    #[test]
    fn walk_finds_sources_and_skips_ignored() {
        let files = walk(Path::new(env!("CARGO_MANIFEST_DIR")));
        assert!(files.iter().any(|f| f == "src/main.rs"));
        assert!(
            !files
                .iter()
                .any(|f| f.starts_with("target/") || f.starts_with(".git/"))
        );
    }

    #[test]
    fn every_embedded_asset_is_an_svg() {
        assert!(
            ASSETS
                .iter()
                .all(|(_, b)| std::str::from_utf8(b).unwrap().contains("<svg"))
        );
    }
}
