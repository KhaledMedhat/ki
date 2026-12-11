mod theme;

use std::{
    ops::Range,
    path::{Path, PathBuf},
};

use gpui::{
    App, Bounds, Context, ElementId, FontWeight, SharedString, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size, uniform_list,
};
use gpui_platform::application;
use theme::*;

const IGNORED: &[&str] = &[".git", "target", "node_modules"];

struct Entry {
    path: PathBuf,
    name: SharedString,
    depth: usize,
    is_dir: bool,
    expanded: bool,
}

struct Tab {
    path: PathBuf,
    title: SharedString,
    lines: Vec<SharedString>,
}

struct Ki {
    root: PathBuf,
    entries: Vec<Entry>,
    tabs: Vec<Tab>,
    active: Option<usize>,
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

fn read_lines(path: &Path) -> Vec<SharedString> {
    match std::fs::read(path) {
        Ok(bytes) if bytes.contains(&0) => vec!["(binary file)".into()],
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let mut lines: Vec<SharedString> =
                text.lines().map(|l| l.replace('\t', "    ").into()).collect();
            if lines.is_empty() {
                lines.push("".into());
            }
            lines
        }
        Err(e) => vec![format!("(cannot read: {e})").into()],
    }
}

/// Which tab is active after closing `closed`, given `len` tabs remain.
fn active_after_close(active: usize, closed: usize, len: usize) -> Option<usize> {
    (len > 0).then(|| active.saturating_sub((closed < active) as usize).min(len - 1))
}

impl Ki {
    fn new(root: PathBuf) -> Self {
        Self { entries: read_dir_sorted(&root, 0), root, tabs: vec![], active: None }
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

    fn title_bar(&self) -> impl IntoElement {
        let root_name = self.root.file_name().unwrap_or_default().to_string_lossy().into_owned();
        div()
            .flex()
            .items_center()
            .gap_4()
            .h(px(36.))
            .px_3()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(div().text_color(rgb(ACCENT)).font_weight(FontWeight::BOLD).child("気 KI"))
            .child(div().flex().gap_3().text_color(rgb(MUTE)).children(["File", "Edit", "View", "Go"]))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w(px(320.))
                            .py(px(3.))
                            .rounded_md()
                            .bg(rgb(RAISED))
                            .border_1()
                            .border_color(rgb(LINE))
                            .text_color(rgb(MUTE))
                            .text_center()
                            .child(format!("{root_name} — Search · Ctrl P")),
                    ),
            )
            .child(div().w(px(120.)))
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let root_name = self.root.file_name().unwrap_or_default().to_string_lossy().to_uppercase();
        div()
            .w(px(240.))
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(PANEL))
            .border_r_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_size(px(11.))
                    .text_color(rgb(MUTE))
                    .child(format!("EXPLORER · {root_name}")),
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
                                let icon = match (e.is_dir, e.expanded) {
                                    (true, true) => "▾ ",
                                    (true, false) => "▸ ",
                                    _ => "  ",
                                };
                                div()
                                    .id(ix)
                                    .w_full()
                                    .h(px(22.))
                                    .flex()
                                    .items_center()
                                    .pl(px(12. + e.depth as f32 * 14.))
                                    .cursor_pointer()
                                    .whitespace_nowrap()
                                    .text_color(rgb(if selected { INK } else { BODY }))
                                    .hover(|s| s.bg(rgb(SEL)))
                                    .when(selected, |d| d.bg(rgb(SEL)).border_l_2().border_color(rgb(ACCENT)))
                                    .child(format!("{icon}{}", e.name))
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

    fn tabs_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .h(px(34.))
            .flex_none()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(LINE))
            .children(self.tabs.iter().enumerate().map(|(i, t)| {
                let on = self.active == Some(i);
                div()
                    .id(ElementId::NamedInteger("tab".into(), i as u64))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .h_full()
                    .cursor_pointer()
                    .border_r_1()
                    .border_color(rgb(LINE))
                    .text_color(rgb(if on { INK } else { MUTE }))
                    .when(on, |d| d.bg(rgb(BG)).border_b_2().border_color(rgb(ACCENT)))
                    .child(t.title.clone())
                    .child(
                        div()
                            .id(ElementId::NamedInteger("close".into(), i as u64))
                            .px_1()
                            .rounded_sm()
                            .text_color(rgb(MUTE))
                            .hover(|s| s.bg(rgb(RAISED)).text_color(rgb(INK)))
                            .child("×")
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

    fn editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(tab) = self.active_tab() else {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(rgb(MUTE))
                .child(div().text_size(px(72.)).text_color(rgb(LINE)).child("気"))
                .child("Open a file from the explorer")
                .into_any_element();
        };
        let crumbs = tab
            .path
            .strip_prefix(&self.root)
            .unwrap_or(&tab.path)
            .to_string_lossy()
            .replace(['\\', '/'], " › ");
        div()
            .flex_1()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(self.tabs_row(cx))
            .child(div().px_4().py_1().text_size(px(11.)).text_color(rgb(MUTE)).child(crumbs))
            .child(
                uniform_list(
                    "lines",
                    tab.lines.len(),
                    cx.processor(|this, range: Range<usize>, _window, _cx| {
                        let lines = &this.active_tab().unwrap().lines;
                        range
                            .map(|ix| {
                                div()
                                    .flex()
                                    .h(px(20.))
                                    .whitespace_nowrap()
                                    .child(
                                        div()
                                            .w(px(56.))
                                            .pr_4()
                                            .flex_none()
                                            .text_right()
                                            .text_color(rgb(MUTE))
                                            .child((ix + 1).to_string()),
                                    )
                                    .child(lines[ix].clone())
                            })
                            .collect()
                    }),
                )
                .flex_1()
                .font_family(CODE_FONT)
                .text_size(px(13.)),
            )
            .into_any_element()
    }

    fn status_bar(&self) -> impl IntoElement {
        let right = self
            .active_tab()
            .map(|t| format!("{} lines · UTF-8", t.lines.len()))
            .unwrap_or_default();
        div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(24.))
            .px_3()
            .text_size(px(11.))
            .text_color(rgb(MUTE))
            .border_t_1()
            .border_color(rgb(LINE))
            .child(self.root.to_string_lossy().into_owned())
            .child(right)
    }
}

impl Render for Ki {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(INK))
            .font_family(UI_FONT)
            .text_size(px(13.))
            .child(self.title_bar())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .overflow_hidden()
                    .child(self.sidebar(cx))
                    .child(self.editor(cx)),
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

    application().run(move |cx: &mut App| {
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("KI".into()), ..Default::default() }),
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
}
