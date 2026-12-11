mod syntax;
mod theme;

use std::{
    borrow::Cow,
    ops::Range,
    path::{Path, PathBuf},
};

use gpui::{
    AnyElement, App, AssetSource, Bounds, Context, ElementId, FontStyle, FontWeight,
    HighlightStyle, SharedString, StyledText, Svg, TitlebarOptions, Window, WindowBounds,
    WindowControlArea, WindowOptions, div, prelude::*, px, rgba, size, svg, uniform_list,
};
use gpui_platform::application;
use syntax::Kind;
use theme::*;

const IGNORED: &[&str] = &[".git", "target", "node_modules"];

// ---------- assets (icons are Lucide, ISC licence: assets/icons/LICENSE) ----------

macro_rules! embed {
    ($($p:literal),* $(,)?) => { &[$(($p, include_bytes!(concat!("../assets/", $p)) as &[u8])),*] };
}
const ASSETS: &[(&str, &[u8])] = embed!(
    "brand/ki.svg",
    "icons/files.svg", "icons/search.svg", "icons/git-branch.svg", "icons/play.svg", "icons/blocks.svg",
    "icons/chevron-right.svg", "icons/chevron-down.svg", "icons/x.svg", "icons/minus.svg", "icons/square.svg",
    "icons/panel-left.svg", "icons/panel-right.svg", "icons/settings.svg", "icons/plus.svg",
    "icons/history.svg", "icons/ellipsis.svg", "icons/arrow-up.svg", "icons/circle-check.svg",
    "icons/triangle-alert.svg", "icons/bell.svg", "icons/sparkles.svg",
);

struct Assets;
impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(ASSETS.iter().find(|(p, _)| *p == path).map(|(_, b)| Cow::Borrowed(*b)))
    }
    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(ASSETS.iter().map(|(p, _)| (*p).into()).collect())
    }
}

fn icon(name: &str, color: u32) -> Svg {
    svg().path(format!("icons/{name}.svg")).size(px(ICON)).flex_none().text_color(rgba(color))
}

/// 28px square icon button with hover.
fn icon_button(id: impl Into<ElementId>, name: &str, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(rgba(HOVER)))
        .child(icon(name, if on { TEXT_STRONG } else { TEXT_CHROME }))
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

struct Ki {
    root: PathBuf,
    branch: Option<String>,
    entries: Vec<Entry>,
    tabs: Vec<Tab>,
    active: Option<usize>,
    show_sidebar: bool,
    show_agent: bool,
}

fn read_dir_sorted(dir: &Path, depth: usize) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut v: Vec<Entry> = rd
        .flatten()
        .filter(|e| !IGNORED.contains(&e.file_name().to_string_lossy().as_ref()))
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
    let plain = |t: String| Line { text: t.into(), highlights: vec![] };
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
                syntax::highlight_rust(&t).into_iter().map(|(r, k)| (r, style_for(k))).collect()
            } else {
                vec![]
            };
            Line { text: t.into(), highlights }
        })
        .collect();
    if lines.is_empty() {
        lines.push(plain(String::new()));
    }
    lines
}

fn git_branch(root: &Path) -> Option<String> {
    let head = std::fs::read_to_string(root.join(".git/HEAD")).ok()?;
    Some(head.trim().strip_prefix("ref: refs/heads/").unwrap_or("detached").to_string())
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
    (len > 0).then(|| active.saturating_sub((closed < active) as usize).min(len - 1))
}

impl Ki {
    fn new(root: PathBuf) -> Self {
        Self {
            entries: read_dir_sorted(&root, 0),
            branch: git_branch(&root),
            root,
            tabs: vec![],
            active: None,
            show_sidebar: true,
            show_agent: true,
        }
    }

    fn click_entry(&mut self, ix: usize) {
        let e = &mut self.entries[ix];
        if !e.is_dir {
            let path = e.path.clone();
            return self.open(path);
        }
        e.expanded = !e.expanded;
        let depth = e.depth;
        if e.expanded {
            let kids = read_dir_sorted(&e.path, depth + 1);
            self.entries.splice(ix + 1..ix + 1, kids);
        } else {
            let end = self.entries[ix + 1..]
                .iter()
                .position(|c| c.depth <= depth)
                .map_or(self.entries.len(), |p| ix + 1 + p);
            self.entries.drain(ix + 1..end);
        }
    }

    fn open(&mut self, path: PathBuf) {
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            self.active = Some(i);
            return;
        }
        let title = path.file_name().unwrap_or_default().to_string_lossy().into_owned().into();
        self.tabs.push(Tab { lines: read_lines(&path), path, title });
        self.active = Some(self.tabs.len() - 1);
    }

    fn close(&mut self, i: usize) {
        self.tabs.remove(i);
        self.active = self.active.and_then(|a| active_after_close(a, i, self.tabs.len()));
    }

    fn active_tab(&self) -> Option<&Tab> {
        self.active.map(|i| &self.tabs[i])
    }

    fn root_name(&self) -> String {
        self.root.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    // ---------- title bar ----------

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let drag = || div().flex_1().h_full().window_control_area(WindowControlArea::Drag);
        let control = |id: &'static str, name: &str, area: WindowControlArea, danger: bool| {
            div()
                .id(id)
                .w(px(46.))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                .hover(move |s| s.bg(rgba(if danger { CLOSE_HOVER } else { HOVER })))
                .child(icon(name, TEXT_CHROME))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(BAR_H))
            .pl_3()
            .bg(rgba(CHROME))
            .border_b_1()
            .border_color(rgba(LINE))
            .text_color(rgba(TEXT_CHROME))
            .child(svg().path("brand/ki.svg").w(px(17.)).h(px(14.)).flex_none().text_color(rgba(TEXT_STRONG)))
            .child(
                div().flex().ml_3().children(["File", "Edit", "Selection", "View", "Go", "Run", "Terminal"].map(
                    |m| div().px_2().py(px(3.)).rounded(px(5.)).child(m),
                )),
            )
            .child(drag())
            .child(
                div()
                    .w(px(480.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .rounded(px(6.))
                    .bg(rgba(INPUT))
                    .border_1()
                    .border_color(rgba(INPUT_LINE))
                    .text_color(rgba(TEXT_DIM))
                    .child(icon("search", TEXT_DIM))
                    .child(self.root_name()),
            )
            .child(drag())
            .child(
                div()
                    .flex()
                    .gap(px(2.))
                    .mr_2()
                    .child(icon_button("toggle-sidebar", "panel-left", self.show_sidebar).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.show_sidebar = !this.show_sidebar;
                            cx.notify();
                        }),
                    ))
                    .child(icon_button("toggle-agent", "panel-right", self.show_agent).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.show_agent = !this.show_agent;
                            cx.notify();
                        }),
                    ))
                    .child(icon_button("settings", "settings", false)),
            )
            .child(control("win-min", "minus", WindowControlArea::Min, false))
            .child(control("win-max", "square", WindowControlArea::Max, false))
            .child(control("win-close", "x", WindowControlArea::Close, true))
    }

    // ---------- sidebar ----------

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(SIDEBAR_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgba(CHROME))
            .border_r_1()
            .border_color(rgba(LINE))
            .child(
                div()
                    .h(px(BAR_H))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .px(px(6.))
                    .children(
                        [("files", true), ("search", false), ("git-branch", false), ("play", false), ("blocks", false)]
                            .map(|(n, on)| icon_button(SharedString::from(format!("act-{n}")), n, on)),
                    ),
            )
            .child(
                div()
                    .h(px(ROW_H))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .text_size(px(LABEL_SIZE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(TEXT_CHROME))
                    .child(icon("chevron-down", TEXT_CHROME))
                    .child(self.root_name().to_uppercase()),
            )
            .child(
                uniform_list(
                    "tree",
                    self.entries.len(),
                    cx.processor(|this, range: Range<usize>, _window, cx| {
                        let open = this.active_tab().map(|t| t.path.clone());
                        range
                            .map(|ix| {
                                let e = &this.entries[ix];
                                let selected = open.as_ref() == Some(&e.path);
                                let chevron = if !e.is_dir {
                                    div().size(px(ICON)).flex_none().into_any_element()
                                } else {
                                    icon(if e.expanded { "chevron-down" } else { "chevron-right" }, TEXT_CHROME)
                                        .into_any_element()
                                };
                                div()
                                    .id(ix)
                                    .w_full()
                                    .h(px(ROW_H))
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .pl(px(8. + e.depth as f32 * 12.))
                                    .cursor_pointer()
                                    .whitespace_nowrap()
                                    .text_color(rgba(if selected { TEXT_STRONG } else { TEXT_CHROME }))
                                    .hover(|s| s.bg(rgba(HOVER)))
                                    .when(selected, |d| d.bg(rgba(SELECT)))
                                    .child(chevron)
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

    // ---------- editor ----------

    fn tabs_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .h(px(BAR_H))
            .bg(rgba(CHROME))
            .border_b_1()
            .border_color(rgba(LINE))
            .children(self.tabs.iter().enumerate().map(|(i, t)| {
                let on = self.active == Some(i);
                div()
                    .id(ElementId::NamedInteger("tab".into(), i as u64))
                    .group("tab")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .pl_3()
                    .pr(px(8.))
                    .h_full()
                    .cursor_pointer()
                    .border_r_1()
                    .border_color(rgba(LINE))
                    .text_color(rgba(if on { TEXT_STRONG } else { TEXT_FAINT }))
                    .when(on, |d| d.bg(rgba(EDITOR)))
                    .child(t.title.clone())
                    .child(
                        div()
                            .id(ElementId::NamedInteger("close".into(), i as u64))
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .when(!on, |d| d.invisible().group_hover("tab", |s| s.visible()))
                            .hover(|s| s.bg(rgba(HOVER)))
                            .child(icon("x", if on { TEXT_STRONG } else { TEXT_FAINT }))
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

    fn empty_editor(&self) -> AnyElement {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .bg(rgba(EDITOR))
            .text_color(rgba(TEXT_FAINT))
            .child(svg().path("brand/ki.svg").w(px(114.)).h(px(96.)).text_color(rgba(0xffffff14)))
            .child("Open a file from the explorer")
            .into_any_element()
    }

    fn editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.active_tab() {
            None => self.empty_editor(),
            Some(tab) => {
                let rel = tab.path.strip_prefix(&self.root).unwrap_or(&tab.path);
                let parts: Vec<String> =
                    rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
                let n = parts.len();
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .bg(rgba(EDITOR))
                    .child(
                        div()
                            .h(px(ROW_H))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(2.))
                            .px_4()
                            .text_size(px(SMALL_SIZE))
                            .text_color(rgba(TEXT_DIM))
                            .children(parts.into_iter().enumerate().flat_map(move |(i, p)| {
                                let mut v = vec![div().child(p).into_any_element()];
                                if i + 1 < n {
                                    v.push(icon("chevron-right", TEXT_DIM).into_any_element());
                                }
                                v
                            })),
                    )
                    .child(
                        uniform_list(
                            "lines",
                            tab.lines.len(),
                            cx.processor(|this, range: Range<usize>, _window, _cx| {
                                let lines = &this.active_tab().unwrap().lines;
                                range
                                    .map(|ix| {
                                        let l = &lines[ix];
                                        div()
                                            .flex()
                                            .h(px(CODE_LINE))
                                            .items_center()
                                            .whitespace_nowrap()
                                            .child(
                                                div()
                                                    .w(px(GUTTER_W))
                                                    .pr(px(20.))
                                                    .flex_none()
                                                    .text_right()
                                                    .text_color(rgba(GUTTER))
                                                    .child((ix + 1).to_string()),
                                            )
                                            .child(StyledText::new(l.text.clone()).with_highlights(l.highlights.clone()))
                                    })
                                    .collect()
                            }),
                        )
                        .flex_1()
                        .pt_1()
                        .font_family(CODE_FONT)
                        .text_size(px(CODE_SIZE))
                        .text_color(rgba(TEXT)),
                    )
                    .into_any_element()
            }
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgba(EDITOR))
            .when(!self.tabs.is_empty(), |d| d.child(self.tabs_row(cx)))
            .child(body)
    }

    // ---------- agent panel (UI only for now) ----------

    fn agent(&self) -> impl IntoElement {
        div()
            .w(px(AGENT_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgba(CHROME))
            .border_l_1()
            .border_color(rgba(LINE))
            .child(
                div()
                    .h(px(BAR_H))
                    .flex()
                    .flex_none()
                    .items_center()
                    .pl(px(14.))
                    .pr_2()
                    .border_b_1()
                    .border_color(rgba(LINE))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_STRONG)).child("Agent"))
                    .child(icon_button("agent-new", "plus", false))
                    .child(icon_button("agent-history", "history", false))
                    .child(icon_button("agent-more", "ellipsis", false)),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .px_6()
                    .text_center()
                    .child(icon("sparkles", TEXT_FAINT))
                    .child(div().text_color(rgba(TEXT)).child("The agent arrives in a later version"))
                    .child(
                        div()
                            .text_size(px(SMALL_SIZE))
                            .text_color(rgba(TEXT_FAINT))
                            .child("It will read your project, propose diffs and run commands, right here."),
                    ),
            )
            .child(
                div()
                    .m(px(10.))
                    .p(px(10.))
                    .rounded(px(10.))
                    .bg(rgba(EDITOR))
                    .border_1()
                    .border_color(rgba(INPUT_LINE))
                    .child(div().h(px(40.)).text_color(rgba(TEXT_FAINT)).child("Ask KI to edit, explain or run…"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .h(px(22.))
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .rounded(px(5.))
                                    .bg(rgba(HOVER))
                                    .text_size(px(SMALL_SIZE))
                                    .text_color(rgba(TEXT_DIM))
                                    .child("Agent"),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .size(px(24.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .bg(rgba(0xffffff33))
                                    .child(icon("arrow-up", EDITOR)),
                            ),
                    ),
            )
    }

    // ---------- status bar ----------

    fn status_bar(&self) -> impl IntoElement {
        let item = || div().flex().items_center().gap_1();
        let right: Vec<String> = match self.active_tab() {
            Some(t) => vec![
                format!("{} lines", t.lines.len()),
                "UTF-8".into(),
                language(&t.path).into(),
            ],
            None => vec![],
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(14.))
            .h(px(ROW_H))
            .px(px(10.))
            .bg(rgba(CHROME))
            .border_t_1()
            .border_color(rgba(LINE))
            .text_size(px(SMALL_SIZE))
            .text_color(rgba(TEXT_DIM))
            .when_some(self.branch.clone(), |d, b| d.child(item().child(icon("git-branch", TEXT_DIM)).child(b)))
            .child(
                item()
                    .child(icon("circle-check", TEXT_DIM))
                    .child("0")
                    .child(icon("triangle-alert", TEXT_DIM))
                    .child("0"),
            )
            .child(div().flex_1())
            .children(right)
            .child(icon("bell", TEXT_DIM))
    }
}

impl Render for Ki {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgba(CHROME))
            .text_color(rgba(TEXT_CHROME))
            .font_family(UI_FONT)
            .text_size(px(UI_SIZE))
            .child(self.title_bar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(self.show_sidebar, |d| d.child(self.sidebar(cx)))
                    .child(self.editor(cx))
                    .when(self.show_agent, |d| d.child(self.agent())),
            )
            .child(self.status_bar())
    }
}

fn main() {
    let root = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().expect("no current dir"));
    let root = std::path::absolute(&root).unwrap_or(root);

    application().with_assets(Assets).run(move |cx: &mut App| {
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
            |_, cx| cx.new(|_| Ki::new(root)),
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
        let mut ki = Ki::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        let src = ki.entries.iter().position(|e| &*e.name == "src").unwrap();
        let before = ki.entries.len();
        ki.click_entry(src);
        assert!(ki.entries.iter().any(|e| &*e.name == "main.rs" && e.depth == 1));
        ki.click_entry(src);
        assert_eq!(ki.entries.len(), before);
    }

    #[test]
    fn every_embedded_asset_is_an_svg() {
        assert!(ASSETS.iter().all(|(_, b)| std::str::from_utf8(b).unwrap().contains("<svg")));
    }
}
