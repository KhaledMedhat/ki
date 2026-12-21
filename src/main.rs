// Release builds are a window app: no console window opens with KI.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![allow(linker_messages)] // tree-sitter grammars make the MSVC linker chatty
mod caret;
mod editor;
mod exthost;
mod ext_ui;
mod files;
mod fuzzy;
mod git;
mod intel;
mod copilot;
mod snippets;
mod testing;
mod keymap;
mod lsp;
mod agent;
mod dap;
mod update;
mod servers;
mod session;
mod settings;
mod settings_view;
mod agent_ui;
mod markdown;
mod syntax;
mod terminal;
mod theme;
mod openvsx;
mod tm;
mod remote;
mod github;
mod web;

use std::cell::RefCell;
use std::time::Instant;
use serde_json::json;
use std::{
    borrow::Cow,
    cell::Cell,
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::mpsc,
    time::Duration,
};

use agent_ui::AgentUi;
use caret::Caret;
use editor::{Buffer, Pos};
use gpui::{AnimationExt, 
    AnyElement, AnyView, App, AssetSource, Bounds, ClipboardItem, Context, CursorStyle, Div,
    ElementId, ExternalPaths, ElementInputHandler, EntityInputHandler, FocusHandle, Font, FontWeight,
    HighlightStyle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathPromptOptions,
    Pixels, Point, ScrollEvent, ScrollHandle, ScrollStrategy, ShapedLine,
    SharedString, Stateful, StyledText, Svg, Task, TextLayout, TextRun, TitlebarOptions, UTF16Selection,
    UniformListScrollHandle, Window, WindowBounds, WindowControlArea, WindowOptions, anchored,
    canvas, deferred, div, font, img, point, prelude::*, px, size, svg, uniform_list,
};
use gpui_platform::application;
use keymap::{COMMANDS, Cmd, Keymap};
use theme::*;

// ---------- text box caret movement (byte offsets) ----------

fn prev_char(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map_or(0, |(j, _)| j)
}

fn next_char(s: &str, i: usize) -> usize {
    s[i..].chars().next().map_or(i, |c| i + c.len_utf8())
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The start of the word before `i` (Ctrl Left, Ctrl Backspace).
fn prev_word(s: &str, i: usize) -> usize {
    let mut j = i;
    while j > 0 && !s[prev_char(s, j)..].starts_with(is_word) {
        j = prev_char(s, j);
    }
    while j > 0 && s[prev_char(s, j)..].starts_with(is_word) {
        j = prev_char(s, j);
    }
    j
}

/// The end of the word after `i` (Ctrl Right, Ctrl Delete).
fn next_word(s: &str, i: usize) -> usize {
    let mut j = i;
    while j < s.len() && !s[j..].starts_with(is_word) {
        j = next_char(s, j);
    }
    while j < s.len() && s[j..].starts_with(is_word) {
        j = next_char(s, j);
    }
    j
}

/// The word (or run of other characters) around `i`, for a double-click.
fn word_at(s: &str, i: usize) -> (usize, usize) {
    let w = s[i..].chars().next().or_else(|| s[..i].chars().next_back()).is_some_and(is_word);
    let same = |c: char| is_word(c) == w && !c.is_whitespace() || w && is_word(c);
    let mut a = i;
    while a > 0 && s[prev_char(s, a)..].chars().next().is_some_and(same) {
        a = prev_char(s, a);
    }
    let mut b = i;
    while b < s.len() && s[b..].chars().next().is_some_and(same) {
        b = next_char(s, b);
    }
    (a, b)
}

#[test]
fn caret_moves_by_words() {
    let s = "let foo_bar = 1;";
    assert_eq!(prev_word(s, s.len()), 14);
    assert_eq!(prev_word(s, 11), 4);
    assert_eq!(next_word(s, 0), 3);
    assert_eq!(next_word(s, 3), 11);
    assert_eq!(word_at(s, 6), (4, 11));
    assert_eq!(prev_char("aé", 3), 1);
    assert_eq!(next_char("éa", 0), 2);
}

/// Names the file tree, Go to file and Search leave out (Settings, Hide files and folders).
static EXCLUDE: std::sync::RwLock<Vec<String>> = std::sync::RwLock::new(Vec::new());

fn set_exclude(list: &str) {
    let v = list.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    *EXCLUDE.write().unwrap() = v;
}

/// `name` matches `pat`, where * stands for any run of characters (case ignored).
fn glob(pat: &str, name: &str) -> bool {
    fn go(p: &[u8], n: &[u8]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some((b'*', rest)) => (0..=n.len()).any(|i| go(rest, &n[i..])),
            Some((c, rest)) => n.split_first().is_some_and(|(d, nr)| c.eq_ignore_ascii_case(d) && go(rest, nr)),
        }
    }
    go(pat.as_bytes(), name.as_bytes())
}

#[test]
fn workspace_files_round_trip() {
    let dir = std::env::temp_dir().join(format!("ki-ws-{}", std::process::id()));
    let (a, b) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let back = workspace_folders(&workspace_json(&[a.clone(), b.clone()]), &dir);
    assert_eq!(back.len(), 2);
    assert!(back[0].ends_with("a") && back[1].ends_with("b"));
    let rel = workspace_folders("{ // VS Code style\n \"folders\": [{\"path\": \"b\"}, {\"path\": \"gone\"}] }", &dir);
    assert_eq!(rel.len(), 1);
    assert!(rel[0].ends_with("b") && !rel[0].to_string_lossy().starts_with(r"\\?"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reads_line_targets_and_comment_tokens() {
    assert_eq!(line_target("12"), Some((11, 0)));
    assert_eq!(line_target(" 3:4"), Some((2, 3)));
    assert_eq!(line_target("abc"), None);
    assert_eq!(comment_token("main.rs"), Some("//"));
    assert_eq!(comment_token("x.py"), Some("#"));
    assert_eq!(comment_token("README.md"), None);
}

#[test]
    fn finds_icon_links_and_languages() {
        let html = r#"<head><link rel="stylesheet" href="a.css"><LINK REL="icon" type="image/png" href="/Fav.png?v=2"></head>"#;
        assert_eq!(icon_href(html), Some("/Fav.png?v=2"));
        assert_eq!(icon_href("<link rel=icon href=x.svg>"), Some("x.svg"));
        assert_eq!(icon_href("<link rel=\"stylesheet\" href=\"a.css\">"), None);
        let dir = std::env::temp_dir().join(format!("ki-logo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"dependencies":{"next":"15"}}"#).unwrap();
        assert_eq!(project_logo(&dir), Logo::Lang("x.tsx"));
        std::fs::create_dir_all(dir.join("src/app")).unwrap();
        std::fs::write(dir.join("src/app/favicon.ico"), b"ico").unwrap();
        assert_eq!(project_logo(&dir), Logo::Image(dir.join("src/app/favicon.ico")));
        std::fs::remove_dir_all(&dir).ok();
    }

#[test]
fn path_globs() {
    let g = globs("*.rs, target/ ,src/*");
    assert!(path_glob(&g, "a/b.rs") && path_glob(&g, "target/x/y.txt") && path_glob(&g, "src/m.txt"));
    assert!(!path_glob(&g, "docs/readme.md"));
}

#[test]
fn globs_match_names() {
    assert!(glob("node_modules", "node_modules"));
    assert!(glob("*.log", "Build.LOG"));
    assert!(glob("dist*", "dist-old"));
    assert!(!glob("*.log", "log.txt"));
    assert!(!glob("target", "targets"));
}
const MAX_FILES: usize = 20_000;
const MAX_RESULTS: usize = 12;

// ---------- assets (icons are VS Code's Codicons, CC BY 4.0: assets/icons/LICENSE;
// language logos are devicon, MIT licence: assets/logos/LICENSE) ----------

macro_rules! embed {
    ($($p:literal),* $(,)?) => { &[$(($p, include_bytes!(concat!("../assets/", $p)) as &[u8])),*] };
}
const ASSETS: &[(&str, &[u8])] = embed!(
    "brand/ki.svg",
    "icons/account.svg",
    "icons/arrow-down.svg",
    "icons/arrow-left.svg",
    "icons/arrow-right.svg",
    "icons/arrow-up-from-line.svg",
    "icons/arrow-up.svg",
    "icons/at-sign.svg",
    "icons/attach.svg",
    "icons/bell.svg",
    "icons/blocks.svg",
    "icons/case-sensitive.svg",
    "icons/check.svg",
    "icons/chevron-down.svg",
    "icons/chevron-right.svg",
    "icons/circle-check.svg",
    "icons/circle-user.svg",
    "icons/close-all.svg",
    "icons/cloud.svg",
    "icons/collapse.svg",
    "icons/columns.svg",
    "icons/command.svg",
    "icons/copy.svg",
    "icons/corner-down-left.svg",
    "icons/debug-alt.svg",
    "icons/edit.svg",
    "icons/ellipsis.svg",
    "icons/error.svg",
    "icons/extensions.svg",
    "icons/external-link.svg",
    "icons/file-code.svg",
    "icons/file-media.svg",
    "icons/file-plus.svg",
    "icons/file.svg",
    "icons/files.svg",
    "icons/folder-open.svg",
    "icons/folder-plus.svg",
    "icons/folder-search.svg",
    "icons/folder.svg",
    "icons/git-branch.svg",
    "icons/git-compare.svg",
    "icons/github.svg",
    "icons/globe.svg",
    "icons/go-to-file.svg",
    "icons/history.svg",
    "icons/info.svg",
    "icons/keyboard.svg",
    "icons/link.svg",
    "icons/lock.svg",
    "icons/menu.svg",
    "icons/message-square.svg",
    "icons/minus.svg",
    "icons/palette.svg",
    "icons/panel-bottom.svg",
    "icons/panel-left.svg",
    "icons/panel-right.svg",
    "icons/play.svg",
    "icons/plug.svg",
    "icons/plus.svg",
    "icons/refresh.svg",
    "icons/remote.svg",
    "icons/repo-clone.svg",
    "icons/rotate-ccw.svg",
    "icons/search.svg",
    "icons/server.svg",
    "icons/settings.svg",
    "icons/sign-in.svg",
    "icons/sign-out.svg",
    "icons/source-control.svg",
    "icons/sparkles.svg",
    "icons/split.svg",
    "icons/square.svg",
    "icons/star.svg",
    "icons/json.svg",
    "icons/symbol-method.svg",
    "icons/symbol-field.svg",
    "icons/symbol-variable.svg",
    "icons/symbol-class.svg",
    "icons/symbol-interface.svg",
    "icons/symbol-keyword.svg",
    "icons/symbol-snippet.svg",
    "icons/symbol-constant.svg",
    "icons/symbol-enum.svg",
    "icons/symbol-namespace.svg",
    "icons/symbol-property.svg",
    "icons/symbol-misc.svg",
    "icons/terminal-linux.svg",
    "icons/terminal.svg",
    "icons/text-cursor-input.svg",
    "icons/trash.svg",
    "icons/triangle-alert.svg",
    "icons/type.svg",
    "icons/unlock.svg",
    "icons/verified.svg",
    "icons/vm.svg",
    "icons/warning.svg",
    "icons/x.svg",
    "icons/open-preview.svg",
    "icons/whole-word.svg",
    "icons/regex.svg",
    "icons/replace.svg",
    "icons/replace-all.svg",
    "logos/bash.svg",
    "logos/c.svg",
    "logos/cplusplus.svg",
    "logos/csharp.svg",
    "logos/css3.svg",
    "logos/dart.svg",
    "logos/docker.svg",
    "logos/elixir.svg",
    "logos/git.svg",
    "logos/go.svg",
    "logos/haskell.svg",
    "logos/html5.svg",
    "logos/java.svg",
    "logos/javascript.svg",
    "logos/json.svg",
    "logos/kotlin.svg",
    "logos/lua.svg",
    "logos/markdown.svg",
    "logos/php.svg",
    "logos/powershell.svg",
    "logos/python.svg",
    "logos/react.svg",
    "logos/ruby.svg",
    "logos/rust.svg",
    "logos/sass.svg",
    "logos/scala.svg",
    "logos/svelte.svg",
    "logos/swift.svg",
    "logos/toml.svg",
    "logos/typescript.svg",
    "logos/vuejs.svg",
    "logos/xml.svg",
    "logos/yaml.svg",
    "logos/zig.svg",
);

struct Assets;
impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        // Codicons extensions name, by name: "codicon/clock.svg".
        if let Some(name) = path.strip_prefix("codicon/").and_then(|p| p.strip_suffix(".svg")) {
            return Ok(exthost::codicon(name).map(|s| Cow::Borrowed(s.as_bytes())));
        }
        // An extension's own picture (its panel icon), by its path on disk.
        if let Some(p) = path.strip_prefix("extfile/") {
            return Ok(std::fs::read(p).ok().map(Cow::Owned));
        }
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
        .group("ib")
        .hover(|s| s.bg(rgba(ACCENT_SOFT)))
        .child(icon(name, TEXT_2).group_hover("ib", |s| s.text_color(rgba(FOCUS))))
}

/// A top-bar button: smaller than the rest so the bar stays quiet.
/// Find and replace boxes share one width, so they line up.
const FIND_BOX_W: f32 = 220.;

fn bar_button(id: impl Into<ElementId>, name: &str) -> Stateful<Div> {
    div()
        .id(id)
        .size(u(BAR_BUTTON))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(u(R_ROW))
        .cursor_pointer()
        .group("ib")
        .hover(|s| s.bg(rgba(ACCENT_SOFT)))
        .child(icon_sized(name, TEXT_2, ICON_SM).group_hover("ib", |s| s.text_color(rgba(FOCUS))))
}

/// VS Code's colour for a git status letter.
fn letter_colour(l: char) -> u32 {
    match l {
        'A' | 'U' => GIT_ADDED,
        'D' => GIT_DELETED,
        _ => GIT_MODIFIED,
    }
}

fn panel_name(p: Panel) -> &'static str {
    match p {
        Panel::Files => "Files",
        Panel::Search => "Search",
        Panel::Git => "Source control",
        Panel::Extensions => "Extensions",
        Panel::Profile => "GitHub",
        Panel::Problems => "Problems",
        Panel::Debug => "Run and debug",
        Panel::History => "History",
        Panel::Ext(_) => "Extension",
    }
}

/// The label shown when the pointer rests on an icon button, with its shortcut.
struct Tip {
    text: SharedString,
    keys: Option<String>,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(u(8.))
            .py(u(4.))
            .px(u(8.))
            .rounded(u(6.))
            .bg(rgba(RAISED))
            .border_1()
            .border_color(rgba(LINE))
            .shadow_md()
            .font_family(UI_FONT)
            .text_size(u(SMALL_SIZE))
            .text_color(rgba(TEXT_STRONG))
            .child(self.text.clone())
            .when_some(self.keys.clone(), |d, k| d.child(kbd(k)))
    }
}

fn tip(
    text: impl Into<SharedString>,
    keys: Option<String>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| {
        let (text, keys) = (text.clone(), keys.clone());
        cx.new(|_| Tip { text, keys }).into()
    }
}

fn kbd(text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .whitespace_nowrap()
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
        .child(text.into())
}

/// Text that ends in an ellipsis when its container is too narrow.
fn clip(text: impl IntoElement) -> Div {
    div().min_w_0().flex_shrink(1.).truncate().child(text)
}

/// Like `clip`, but cuts the start, so a path keeps its last folders.
/// The home folder as `~`, as shells and Warp show it.
fn tilde(path: &str) -> String {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    match path.get(..home.len()) {
        Some(head) if !home.is_empty() && head.eq_ignore_ascii_case(&home) => {
            format!("~{}", &path[home.len()..])
        }
        _ => path.to_string(),
    }
}

fn clip_path(text: impl IntoElement) -> Div {
    clip(text).text_ellipsis_start()
}

/// Lays out a code line so positions come from real glyph widths: wide (CJK, emoji)
/// and joined (Arabic) text does not take one cell per character.
fn shape(window: &Window, l: &editor::Line) -> ShapedLine {
    let run = TextRun {
        len: l.display.len(),
        font: font(code_font()),
        color: rgba(CODE).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(l.display.clone(), u(code_size()), &[run], None)
}

/// A line's highlights with its brackets coloured by depth (gold, purple, blue).
fn with_brackets(hl: &[(Range<usize>, HighlightStyle)], levels: Option<&Vec<(usize, usize)>>) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(levels) = levels.filter(|v| !v.is_empty()) else { return hl.to_vec() };
    let mut v = hl.to_vec();
    for &(i, d) in levels {
        let c = [SYN_NUMBER, SYN_SELF, DIAG_INFO][d % 3];
        v.push((i..i + 1, HighlightStyle { color: Some(rgba(c).into()), ..Default::default() }));
    }
    v.sort_by_key(|(r, _)| r.start);
    v
}

/// Caret positions on a code line, measured from its layout.
fn caret(window: &Window, l: &editor::Line) -> Caret {
    Caret::new(&shape(window, l), &l.display)
}

/// A small heading over a list in the sidebar.
fn section_head(title: String) -> Div {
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
}

/// A filled button; greyed and inert when not `on`.
fn pill_button(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .whitespace_nowrap()
        .h(u(32.))
        .px(u(12.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(u(6.))
        .rounded(u(R_ROW))
        .text_size(u(SMALL_SIZE))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(rgba(if on { FOCUS } else { RAISED }))
        .border_1()
        .border_color(rgba(if on { FOCUS } else { LINE_STRONG }))
        .text_color(rgba(if on { ON_ACCENT } else { TEXT_3 }))
        .when(on, |d| d.cursor_pointer().hover(|s| s.opacity(0.88)))
        .child(label.into())
}

/// A round tile with the first letter of `name`, in the accent.
fn avatar(name: &str, size: f32) -> Div {
    let letter = name.chars().find(|c| c.is_alphanumeric()).map_or('?', |c| c.to_ascii_uppercase());
    div()
        .size(u(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(rgba(ACCENT_SOFT))
        .border_1()
        .border_color(rgba(ACCENT_LINE))
        .text_size(u((size * 0.45).max(10.)))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgba(FOCUS))
        .child(letter.to_string())
}

/// The account's picture when there is one, else its initial.
fn account_pic(name: &str, pic: Option<&PathBuf>, size: f32) -> AnyElement {
    match pic {
        Some(p) => img(p.clone())
            .size(u(size))
            .flex_none()
            .rounded_full()
            .border_1()
            .border_color(rgba(LINE_STRONG))
            .into_any_element(),
        None => avatar(name, size).into_any_element(),
    }
}

/// An icon, a title and a line of text, for panels with nothing to list yet.
fn note(ic: &'static str, title: &'static str, body: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(u(8.))
        .px(u(16.))
        .pt(u(40.))
        .text_center()
        .child(icon_sized(ic, TEXT_3, 28.))
        .child(div().text_color(rgba(TEXT_STRONG)).child(title))
        .child(
            div()
                .text_size(u(SMALL_SIZE))
                .text_color(rgba(TEXT_2))
                .child(body),
        )
}

/// The unsaved-changes dot.
fn dot() -> Div {
    div()
        .size(u(8.))
        .flex_none()
        .rounded_full()
        .bg(rgba(TEXT_2))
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

/// A file's language logo: Ok(full-colour logo) or Err((one-colour logo, tint)) for logos
/// that are black or too dark to see on the canvas.
fn file_logo(name: &str) -> Option<Result<&'static str, (&'static str, u32)>> {
    const RUST: u32 = 0xdea584ff;
    let lower = name.to_lowercase();
    let ext = Path::new(&lower)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    let logo = match (lower.as_str(), ext) {
        ("cargo.toml" | "cargo.lock", _) | (_, "rs") => return Some(Err(("logos/rust.svg", RUST))),
        (_, "md" | "markdown") => return Some(Err(("logos/markdown.svg", TEXT_2))),
        (_, "lua") => return Some(Err(("logos/lua.svg", 0x7f9fd8ff))),
        (_, "sh" | "bash" | "zsh") => return Some(Err(("logos/bash.svg", 0x89e051ff))),
        ("dockerfile", _) => "docker",
        (".gitignore" | ".gitattributes" | ".gitmodules", _) => "git",
        (_, "ts" | "mts" | "cts") => "typescript",
        (_, "tsx" | "jsx") => "react",
        (_, "js" | "mjs" | "cjs") => "javascript",
        (_, "py" | "pyi") => "python",
        (_, "go") => "go",
        (_, "c" | "h") => "c",
        (_, "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx") => "cplusplus",
        (_, "cs") => "csharp",
        (_, "java") => "java",
        (_, "kt" | "kts") => "kotlin",
        (_, "swift") => "swift",
        (_, "rb") => "ruby",
        (_, "php") => "php",
        (_, "html" | "htm") => "html5",
        (_, "css") => "css3",
        (_, "scss" | "sass") => "sass",
        (_, "json" | "jsonc") => "json",
        (_, "ps1" | "psm1") => "powershell",
        (_, "yml" | "yaml") => "yaml",
        (_, "toml") => "toml",
        (_, "xml" | "svg") => "xml",
        (_, "dart") => "dart",
        (_, "vue") => "vuejs",
        (_, "svelte") => "svelte",
        (_, "zig") => "zig",
        (_, "hs") => "haskell",
        (_, "scala") => "scala",
        (_, "ex" | "exs") => "elixir",
        _ => return None,
    };
    ASSETS
        .iter()
        .map(|(p, _)| *p)
        .find(|p| {
            p.strip_prefix("logos/")
                .and_then(|f| f.strip_suffix(".svg"))
                == Some(logo)
        })
        .map(Ok)
}

/// The icon in front of a file name: its language logo, or a plain file icon.
fn file_mark(name: &str, color: u32) -> AnyElement {
    if let Some(p) = openvsx::file_icon(name) {
        return img(p).size(u(16.)).flex_none().into_any_element();
    }
    match file_logo(name) {
        Some(Ok(p)) => img(p).size(u(16.)).flex_none().into_any_element(),
        Some(Err((p, tint))) => svg()
            .path(p)
            .size(u(16.))
            .flex_none()
            .text_color(rgba(tint))
            .into_any_element(),
        None => icon(file_icon(name), color).into_any_element(),
    }
}

/// An extension's picture on a rounded tile: its language's logo, a theme's colours, or an icon.
fn ext_logo(r: &ExtRow, size: f32) -> AnyElement {
    let ext = r.ext;
    let inner = size * 0.56;
    let logo = |file: &str| -> AnyElement {
        match file_logo(file) {
            Some(Ok(p)) => img(p).size(u(inner)).into_any_element(),
            Some(Err((p, tint))) => svg().path(p).size(u(inner)).text_color(rgba(tint)).into_any_element(),
            None => icon_sized(file_icon(file), TEXT_2, inner).into_any_element(),
        }
    };
    let tile = div()
        .size(u(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(u(size * 0.22))
        .bg(rgba(RAISED))
        .border_1()
        .border_color(rgba(LINE));
    if let Some(p) = &r.pic {
        return tile.bg(rgba(CARD)).child(img(p.clone()).size(u(size * 0.8)).object_fit(gpui::ObjectFit::Contain).rounded(u(size * 0.12))).into_any_element();
    }
    if let Some((bg, accent)) = r.swatch {
        return tile.bg(gpui::rgba(bg)).child(div().size(u(size * 0.36)).rounded_full().bg(gpui::rgba(accent))).into_any_element();
    }
    match ext {
        Ext::Vsx(_) => tile.child(icon_sized("palette", FOCUS, inner)),
        Ext::Server(i) => {
            let e = servers::SERVERS[i].exts().first().copied().unwrap_or("txt");
            tile.child(logo(&format!("x.{e}")))
        }
        Ext::Debugpy => tile.child(logo("x.py")),
        Ext::CodeLldb => tile.child(icon_sized("play", FOCUS, inner)),
    }
    .into_any_element()
}

/// An extension's kind and a paragraph about it, for its page.
fn ext_details(ext: Ext) -> (&'static str, String) {
    match ext {
        Ext::Server(i) => (
            "Language server",
            format!(
                "{} gives KI completions, hover cards, go to definition, find references, rename, quick fixes, formatting and problems for its files. KI starts it when you open one of them, and stops it when KI closes.",
                servers::SERVERS[i].name
            ),
        ),
        Ext::CodeLldb => ("Debugger", "CodeLLDB lets KI debug Rust, C and C++: breakpoints, stepping, the call stack and variables. KI downloads it the first time you debug, or now with Install.".into()),
        Ext::Debugpy => ("Debugger", "debugpy lets KI debug Python: breakpoints, stepping, the call stack and variables. It installs with pip into your own Python.".into()),
        Ext::Vsx(_) => ("Theme", String::new()),
    }
}

/// What stands for a project in the title bar: its own picture, its language's logo,
/// or its first letter on a colour of its own.
#[derive(Clone, PartialEq, Debug)]
enum Logo {
    Image(PathBuf),
    /// A file name whose logo `file_logo` knows ("x.rs").
    Lang(&'static str),
    Letter(char, u32),
}

/// A folder's name; a share root such as `\\sshfs\user@host!2222` has none, so its share, as `user@host:2222`.
fn dir_name(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.to_string_lossy().trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or("").replace('!', ":"),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Room the Mac's close, minimize and zoom buttons take at the window's top left.
const MAC_LIGHTS: Pixels = px(if cfg!(target_os = "macos") { 70. } else { 0. });

/// Finds a project's logo: a favicon, logo or app icon in the usual places (web, Next.js,
/// Tauri, Electron, Flutter, Android, Expo), the icon an index.html links to, else the
/// logo of the language its manifest names, else its initial.
fn project_logo(root: &Path) -> Logo {
    const NAMES: &[&str] = &[
        "logo.svg", "logo.png", "icon.svg", "icon.png", "favicon.svg", "apple-touch-icon.png", "favicon.png",
        "favicon-32x32.png", "android-chrome-192x192.png", "logo192.png", "app-icon.png", "favicon.ico", "icon.ico",
    ];
    const DIRS: &[&str] = &[
        "", "public", "static", "assets", "assets/brand", "assets/images", "assets/icons", "images", "img", "app",
        "src", "src/app", "src/assets", "src/public", "web", "web/public", "apps/web/public", "apps/web/app",
        "apps/web/src/app", "resources", "build", "src-tauri/icons", "docs", ".github",
    ];
    // Single files that are an app's icon by place, not by name.
    const ICONS: &[&str] = &[
        "android/app/src/main/res/mipmap-xxxhdpi/ic_launcher.png",
        "app/src/main/res/mipmap-xxxhdpi/ic_launcher.png",
        "ios/Runner/Assets.xcassets/AppIcon.appiconset/Icon-App-1024x1024@1x.png",
        "src-tauri/icons/128x128.png",
    ];
    if let Some(p) = NAMES.iter().flat_map(|n| DIRS.iter().map(move |d| root.join(d).join(n))).find(|p| p.is_file()) {
        return Logo::Image(p);
    }
    if let Some(p) = ICONS.iter().map(|f| root.join(f)).find(|p| p.is_file()) {
        return Logo::Image(p);
    }
    for html in ["index.html", "public/index.html", "src/index.html", "web/index.html"] {
        let Ok(text) = std::fs::read_to_string(root.join(html)) else { continue };
        if let Some(href) = icon_href(&text) {
            let href = href.trim_start_matches("./").split(['?', '#']).next().unwrap_or("");
            let base = root.join(html);
            let dir = base.parent().unwrap_or(root);
            let found = if let Some(abs) = href.strip_prefix('/') {
                [root.join("public").join(abs), root.join(abs), dir.join(abs)].into_iter().find(|p| p.is_file())
            } else {
                Some(dir.join(href)).filter(|p| p.is_file())
            };
            if let Some(p) = found.filter(|_| !href.starts_with("http") && !href.starts_with("data:")) {
                return Logo::Image(p);
            }
        }
    }
    if let Some(l) = project_lang(root) {
        return Logo::Lang(l);
    }
    let name = dir_name(root);
    let letter = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?').to_ascii_uppercase();
    const TINTS: [u32; 6] = [0x8fa3c4ff, 0x8fb59cff, 0xc9a27eff, 0xd19aa8ff, 0xa99fd6ff, 0x7fb6c9ff];
    let hash = name.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    Logo::Letter(letter, TINTS[hash as usize % TINTS.len()])
}

/// The `href` of the first `<link rel="icon">` (or "shortcut icon", "apple-touch-icon").
fn icon_href(html: &str) -> Option<&str> {
    let lower = html.to_ascii_lowercase();
    let mut at = 0;
    while let Some(i) = lower[at..].find("<link") {
        let start = at + i;
        let end = start + lower[start..].find('>')?;
        let tag = &lower[start..end];
        at = end;
        if !tag.contains("icon") || !tag.contains("rel=") {
            continue;
        }
        let h = tag.find("href=")? + 5;
        let q = tag[h..].chars().next()?;
        let (from, to) = if q == '"' || q == '\'' {
            (h + 1, h + 1 + tag[h + 1..].find(q)?)
        } else {
            (h, h + tag[h..].find(|c: char| c.is_whitespace() || c == '/').unwrap_or(tag.len() - h))
        };
        return Some(&html[start + from..start + to]);
    }
    None
}

/// The language a project is written in, from its manifest, as a file name for `file_logo`.
fn project_lang(root: &Path) -> Option<&'static str> {
    let has = |f: &str| root.join(f).exists();
    let any_ext = |e: &str| {
        std::fs::read_dir(root).into_iter().flatten().flatten().any(|d| d.path().extension().is_some_and(|x| x == e))
    };
    if has("Cargo.toml") {
        return Some("x.rs");
    }
    if let Ok(pkg) = std::fs::read_to_string(root.join("package.json")) {
        return Some(if pkg.contains("\"react\"") || pkg.contains("\"next\"") || pkg.contains("\"react-native\"") {
            "x.tsx"
        } else if pkg.contains("\"vue\"") || pkg.contains("\"nuxt\"") {
            "x.vue"
        } else if has("tsconfig.json") || pkg.contains("\"typescript\"") {
            "x.ts"
        } else {
            "x.js"
        });
    }
    Some(match () {
        _ if has("go.mod") => "x.go",
        _ if has("pubspec.yaml") => "x.dart",
        _ if has("pyproject.toml") || has("requirements.txt") || has("setup.py") || has("Pipfile") => "x.py",
        _ if has("build.gradle.kts") || has("settings.gradle.kts") => "x.kt",
        _ if has("pom.xml") || has("build.gradle") => "x.java",
        _ if has("Package.swift") => "x.swift",
        _ if has("Gemfile") => "x.rb",
        _ if has("composer.json") => "x.php",
        _ if any_ext("csproj") || any_ext("sln") => "x.cs",
        _ if has("CMakeLists.txt") => "x.cpp",
        _ if has("Makefile") && any_ext("c") => "x.c",
        _ if any_ext("lua") => "x.lua",
        _ if has("index.html") => "x.html",
        _ => return None,
    })
}

// ---------- model ----------

struct Entry {
    path: PathBuf,
    name: SharedString,
    depth: usize,
    is_dir: bool,
    expanded: bool,
}

/// A name being typed in the file tree.
#[derive(Clone, PartialEq)]
enum TreeEdit {
    New { dir: PathBuf, folder: bool },
    Rename(PathBuf),
}

/// What the file tree's menu and keys do.
#[derive(Clone, Copy, PartialEq)]
enum TreeAct {
    NewFile,
    NewFolder,
    Cut,
    Copy,
    Paste,
    Duplicate,
    Rename,
    Delete,
    CopyPath,
    CopyRelPath,
    Reveal,
    Terminal,
    RemoveFolder,
}

/// What a row of the Extensions panel is.
#[derive(Clone, Copy, PartialEq)]
enum Ext {
    Server(usize),
    CodeLldb,
    Debugpy,
    /// A colour theme from Open VSX: an index into `Ki::vsx`.
    Vsx(usize),
}

/// What comes back from Open VSX.
enum VsxMsg {
    Hits(String, Result<Vec<openvsx::Item>, String>),
    Details(String, openvsx::Details),
}

/// One row of the Extensions panel, worked out when the panel opens or a job ends.
#[derive(Clone)]
struct ExtRow {
    ext: Ext,
    name: String,
    about: String,
    state: String,
    /// Installed (or in use, for a theme).
    ready: bool,
    /// Downloaded by KI, so it can be removed.
    removable: bool,
    /// Its picture, for one that has its own (Open VSX icons).
    pic: Option<PathBuf>,
    /// A theme's (background, accent).
    swatch: Option<(u32, u32)>,
    /// Suggested for this project (it has files of that language).
    rec: bool,
}

/// A notification in the corner, VS Code style: a line, and what to do about it.
struct Notice {
    text: String,
    /// Language support it offers to install.
    install: Vec<Ext>,
    /// Names "Don't ask again" stops asking about.
    names: Vec<&'static str>,
}

/// What a tab's menu does to tab `i`.
#[derive(Clone, Copy, PartialEq)]
enum TabAct {
    Close,
    CloseOthers,
    CloseRight,
    CloseSaved,
    CloseAll,
    SplitRight,
    CopyPath,
    CopyRelPath,
    RevealInTree,
    Reveal,
}

/// A row of a right-click menu.
#[derive(Clone, Copy)]
enum MenuItem {
    Cmd(Cmd),
    Tab(TabAct, usize),
    Term(TermAct),
    Git(GitAct, u16),
    Gh(GhAct),
    /// Line endings: CRLF when true.
    Eol(bool),
    /// Save with ENCODINGS[i].
    Enc(u8),
    /// For `Ki::bp_target`: 0 edit condition, 1 edit log message, 2 remove.
    Bp(u8),
    /// A row an extension adds (`ExtHostUi::menu`).
    Ext(u16),
    Sep,
}

/// What the Source control panel's menus do. File ones carry the change's index.
#[derive(Clone, Copy, PartialEq)]
enum GitAct {
    OpenChanges,
    OpenFile,
    Stage,
    Unstage,
    Discard,
    Ignore,
    Reveal,
    CopyPath,
    Pull,
    Push,
    Fetch,
    Sync,
    StageAll,
    UnstageAll,
    DiscardAll,
    Amend,
    UndoCommit,
    Stash,
    StashPop,
    History,
}

/// A question KI asks in its own dialog: what each answer does is `then(index)`;
/// the last button is the way out (Esc), the first the default (Enter).
struct Confirm {
    title: String,
    detail: Option<String>,
    buttons: Vec<&'static str>,
    /// The first button loses work (Discard): drawn in the delete colour.
    danger: bool,
    then: Option<Box<dyn FnOnce(&mut Ki, usize, &mut Window, &mut Context<Ki>)>>,
}

const ENCODINGS: [&str; 5] = ["UTF-8", "UTF-8 BOM", "UTF-16 LE", "UTF-16 BE", "Latin-1"];

/// What a GitHub row's menu does, to `Ki::gh_target`.
#[derive(Clone, Copy, PartialEq)]
enum GhAct {
    Open,
    Diff,
    Checkout,
    CopyLink,
}

/// The terminal's right-click menu.
#[derive(Clone, Copy, PartialEq)]
enum TermAct {
    Copy,
    Paste,
    SelectAll,
    Clear,
}

/// A tab being dragged to a new place.
struct DragTab(usize, SharedString);

/// One editor pane of a split.
struct Pane {
    /// The editor group: tabs whose `group` is this belong to the pane.
    id: u32,
    tab: usize,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    wrap: Wrap,
}

/// A tree row being dragged.
struct DragEntry(PathBuf);

/// What follows the mouse while a tree row is dragged.
struct DragGhost(SharedString);

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(u(10.))
            .py(u(4.))
            .rounded(u(R_ROW))
            .bg(rgba(OVERLAY))
            .border_1()
            .border_color(rgba(LINE_STRONG))
            .shadow_md()
            .text_size(u(SMALL_SIZE))
            .text_color(rgba(TEXT_STRONG))
            .child(self.0.clone())
    }
}

enum Doc {
    File { path: PathBuf, buf: Buffer },
    Settings,
    /// An extension's page.
    Extension(Ext),
    /// A browser tab: its page lives in `Ki::webs`; `url` is where it was opened
    /// (empty: the start page).
    Web { id: u32, url: String },
    /// A file as of the last commit beside how it is now: `rows` pair their lines.
    Diff {
        rel: String,
        old: Buffer,
        new: Buffer,
        rows: Vec<(Option<usize>, Option<usize>)>,
    },
}

/// Moves `rows` for an edit that replaced rows `a..=b` and changed the line count by `d`:
/// rows up to `a` stay, rows after `b` move, rows in between were removed.
fn shift_rows(rows: &mut Vec<usize>, a: usize, b: usize, d: isize) {
    rows.retain(|&r| r <= a || r > b);
    for r in rows.iter_mut().filter(|r| **r > b) {
        *r = (*r as isize + d) as usize;
    }
    rows.dedup();
}

#[test]
fn breakpoints_follow_edits() {
    let mut rows = vec![1, 5, 9];
    shift_rows(&mut rows, 2, 2, 3); // three lines typed on row 2
    assert_eq!(rows, [1, 8, 12]);
    shift_rows(&mut rows, 7, 9, -2); // rows 8 and 9 joined into 7
    assert_eq!(rows, [1, 10]);
}

/// Rows on screen when word wrap is on, for the file and width they were laid out for:
/// (file row, display bytes start..end, x of start, x of end) per screen row; the end x
/// is infinite on a line's last row.
#[derive(Default)]
struct Wrap {
    key: Option<(PathBuf, u64, Vec<(usize, usize)>, i32, u32)>,
    segs: Vec<(usize, usize, usize, f32, f32)>,
    /// Per screen row, how far in it starts: a long line's later rows line up under its
    /// indent.
    ind: Vec<f32>,
    /// Each file row's first screen row (`usize::MAX` when folded away).
    first: Vec<usize>,
}

/// How to debug: the adapter to run and what to tell it to launch.
struct DebugPlan {
    adapter: PathBuf,
    args: Vec<String>,
    id: &'static str,
    launch: serde_json::Value,
    /// A debug server to connect to on this port (js-debug), instead of stdio.
    port: Option<u16>,
}

/// js-debug run as a server, for `launch` (a pwa-node configuration).
fn js_plan(mut launch: serde_json::Value) -> Result<DebugPlan, String> {
    let (node, server) = servers::js_debug()?;
    let port = dap::free_port()?;
    launch["type"] = json!("pwa-node");
    Ok(DebugPlan { adapter: node, args: vec![server.to_string_lossy().into_owned(), port.to_string(), "127.0.0.1".into()], id: "pwa-node", launch, port: Some(port) })
}

/// Picture files: shown as pictures in a tab, and ones an agent can be shown.
fn is_image(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
    })
}

struct Tab {
    title: SharedString,
    doc: Doc,
    /// The editor group (pane id) the tab lives in while the editor is split.
    group: u32,
    scroll: UniformListScrollHandle,
    /// How far the code is scrolled sideways.
    hscroll: Pixels,
    /// A markdown file shown rendered instead of as text.
    preview: bool,
    /// A preview tab (italic): a single click in the files opens it, and the next one
    /// replaces it, until it is edited or double-clicked.
    transient: bool,
}

impl Tab {
    fn path(&self) -> Option<&Path> {
        match &self.doc {
            Doc::File { path, .. } => Some(path),
            _ => None,
        }
    }
    fn buf(&self) -> Option<&Buffer> {
        match &self.doc {
            Doc::File { buf, .. } => Some(buf),
            _ => None,
        }
    }
    fn dirty(&self) -> bool {
        self.buf().is_some_and(Buffer::dirty)
    }
}

/// A dock entry: a sidebar panel, the browser, or a web app (name, address) that opens
/// in a browser tab.
#[derive(Clone, PartialEq)]
enum DockItem {
    Panel(Panel),
    Browser,
    Web(String, String),
    /// An extension's panel: its container id and title.
    Ext(String, String),
}

const DOCK_DEFAULT: &str = "files\nsearch\ngit\nextensions\ndebug";
/// What the dock's + offers, besides pages pinned from the browser.
const DOCK_CHOICES: &[&str] = &[
    "files", "search", "git", "history", "extensions", "debug", "problems", "github", "browser",
];

fn dock_item(s: &str) -> Option<DockItem> {
    Some(match s {
        "files" => DockItem::Panel(Panel::Files),
        "search" => DockItem::Panel(Panel::Search),
        "git" => DockItem::Panel(Panel::Git),
        "history" => DockItem::Panel(Panel::History),
        "extensions" => DockItem::Panel(Panel::Extensions),
        "debug" => DockItem::Panel(Panel::Debug),
        "problems" => DockItem::Panel(Panel::Problems),
        "github" => DockItem::Panel(Panel::Profile),
        "browser" => DockItem::Browser,
        _ if s.starts_with("ext|") => {
            let mut p = s[4..].splitn(2, '|');
            DockItem::Ext(p.next()?.to_string(), p.next()?.to_string())
        }
        _ => {
            let mut p = s.strip_prefix("web|")?.splitn(2, '|');
            DockItem::Web(p.next()?.to_string(), p.next()?.to_string())
        }
    })
}

/// The address in a `web|name|address` dock entry.
fn open_url_of(key: &str) -> &str {
    key.splitn(3, '|').nth(2).unwrap_or("")
}

/// A dock entry's icon, name and command.
fn dock_look(item: &DockItem) -> (&'static str, String, Option<Cmd>) {
    match item {
        DockItem::Panel(p) => {
            let (ic, cmd) = match p {
                Panel::Files => ("files", Some(Cmd::ShowFiles)),
                Panel::Search => ("search", Some(Cmd::ShowSearch)),
                Panel::Git => ("git-compare", Some(Cmd::ShowGit)),
                Panel::History => ("history", None),
                Panel::Extensions => ("blocks", Some(Cmd::ShowExtensions)),
                Panel::Debug => ("play", Some(Cmd::ShowDebug)),
                Panel::Problems => ("warning", Some(Cmd::Problems)),
                Panel::Profile => ("github", None),
                Panel::Ext(_) => ("blocks", None),
            };
            (ic, if *p == Panel::Profile { "GitHub and account".into() } else { panel_name(*p).into() }, cmd)
        }
        DockItem::Browser => ("globe", "Browser".into(), Some(Cmd::Browser)),
        DockItem::Web(name, _) => ("globe", name.clone(), None),
        DockItem::Ext(_, title) => ("blocks", title.clone(), None),
    }
}

#[test]
fn reads_dock_items() {
    assert!(dock_item("history") == Some(DockItem::Panel(Panel::History)));
    assert!(dock_item("web|Docs|https://a.dev/x|y") == Some(DockItem::Web("Docs".into(), "https://a.dev/x|y".into())));
    assert!(dock_item("nope").is_none());
    assert_eq!(open_url_of("web|Docs|https://a.dev"), "https://a.dev");
}

#[derive(PartialEq)]
enum Popover {
    None,
    Project {
        sel: usize,
    },
    QuickOpen {
        query: String,
        sel: usize,
    },
    /// The menus behind the rail's menu button: `menu` indexes MENUS, `sel` is the
    /// highlighted item of its submenu, None while moving through the menu names.
    Menu {
        menu: usize,
        sel: Option<usize>,
    },
    /// A remote choice: (label, detail) rows filtered by what is typed.
    Pick {
        what: remote::Pick,
        query: String,
        sel: usize,
        items: Vec<(String, String)>,
    },
}

/// What the sidebar shows, picked on the rail.
#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Files,
    Search,
    Git,
    Extensions,
    Profile,
    Problems,
    Debug,
    History,
    /// An extension's panel: an index into `exthost.containers`.
    Ext(u16),
}

/// A sidebar text box that has the keyboard.
#[derive(Clone, Copy, PartialEq)]
enum Field {
    Agent,
    /// A thread's new name.
    AgentTitle,
    Search,
    Commit,
    Find,
    Replace,
    Rename,
    Settings,
    TreeName,
    ExtQuery,
    WebUrl,
    RepoQuery,
    /// Search panel: replace with, files to include, files to exclude.
    SearchWith,
    SearchInc,
    SearchExc,
    /// Run panel: a breakpoint's condition or log message, a new watch, the debug console.
    BpEdit,
    WatchAdd,
    DebugEval,
    /// Ctrl+I: the change to ask the agent for.
    AiEdit,
    /// A text setting being edited (its draft is `set_draft`).
    SetText(settings::Key),
}

/// Find in files: per file, (row, byte ranges of the matches, line).
type Hits = Vec<(String, Vec<(usize, Vec<Range<usize>>, String)>)>;

/// The menu bar. `None` draws a separator.
#[rustfmt::skip]
const MENUS: &[(&str, &[Option<Cmd>])] = &[
    ("File", &[Some(Cmd::NewFile), Some(Cmd::NewWindow), None, Some(Cmd::OpenFile), Some(Cmd::OpenFolder), Some(Cmd::OpenRecent), None, Some(Cmd::AddFolder), Some(Cmd::OpenWorkspace), Some(Cmd::SaveWorkspace), None, Some(Cmd::RemoteClone), Some(Cmd::RemoteWsl), Some(Cmd::RemoteSsh), Some(Cmd::RemoteContainer), Some(Cmd::RemoteCodespace), None, Some(Cmd::Save), Some(Cmd::SaveAs), Some(Cmd::SaveAll), None, Some(Cmd::Settings), Some(Cmd::Shortcuts), None, Some(Cmd::RevertFile), Some(Cmd::CloseTab), Some(Cmd::CloseAll), Some(Cmd::Reveal), None, Some(Cmd::Quit)]),
    ("Edit", &[Some(Cmd::Undo), Some(Cmd::Redo), None, Some(Cmd::Cut), Some(Cmd::Copy), Some(Cmd::Paste), None, Some(Cmd::Find), Some(Cmd::Replace), None, Some(Cmd::ShowSearch), None, Some(Cmd::ToggleComment), Some(Cmd::Format), Some(Cmd::Rename), Some(Cmd::AiEdit), None, Some(Cmd::Fold), Some(Cmd::Unfold), Some(Cmd::FoldAll), Some(Cmd::UnfoldAll)]),
    ("Selection", &[Some(Cmd::SelectAll), None, Some(Cmd::CopyLineUp), Some(Cmd::CopyLineDown), Some(Cmd::MoveLineUp), Some(Cmd::MoveLineDown), Some(Cmd::Duplicate), None, Some(Cmd::CaretAbove), Some(Cmd::CaretBelow), Some(Cmd::AddNextOccurrence), Some(Cmd::SelectAllOccurrences)]),
    ("View", &[Some(Cmd::Palette), None, Some(Cmd::ToggleSidebar), Some(Cmd::ToggleAgent), None, Some(Cmd::SplitEditor), Some(Cmd::SingleEditor), None, Some(Cmd::ShowFiles), Some(Cmd::ShowSearch), Some(Cmd::ShowGit), Some(Cmd::ShowDebug), Some(Cmd::ShowExtensions), Some(Cmd::Browser), None, Some(Cmd::Problems), Some(Cmd::Terminal), None, Some(Cmd::ToggleWordWrap), None, Some(Cmd::ZoomIn), Some(Cmd::ZoomOut), Some(Cmd::ZoomReset)]),
    ("Go", &[Some(Cmd::QuickOpen), None, Some(Cmd::GoToSymbol), Some(Cmd::ProjectSymbol), None, Some(Cmd::GoToDefinition), Some(Cmd::GoToTypeDefinition), Some(Cmd::GoToImplementation), Some(Cmd::FindReferences), Some(Cmd::ShowCallers), None, Some(Cmd::GoToLine), None, Some(Cmd::NextProblem), Some(Cmd::PrevProblem), Some(Cmd::QuickFix), None, Some(Cmd::Complete), Some(Cmd::SignatureHelp), None, Some(Cmd::SwitchBranch)]),
    ("Run", &[Some(Cmd::StartDebug), Some(Cmd::CargoRun), Some(Cmd::StopDebug), None, Some(Cmd::StepOver), Some(Cmd::StepInto), Some(Cmd::StepOut), Some(Cmd::PauseDebug), None, Some(Cmd::ToggleBreakpoint), None, Some(Cmd::RunTest)]),
    ("Terminal", &[Some(Cmd::NewTerminal), Some(Cmd::SplitTerminal), Some(Cmd::Terminal), None, Some(Cmd::NextTerminal), Some(Cmd::PrevTerminal), Some(Cmd::CloseTerminal), None, Some(Cmd::CargoRun), Some(Cmd::ExternalTerminal)]),
    ("Help", &[Some(Cmd::Palette), Some(Cmd::Shortcuts), Some(Cmd::Settings), None, Some(Cmd::CheckUpdates), None, Some(Cmd::About)]),
];

/// The comment token for a file name, for Toggle line comment.
fn comment_token(name: &str) -> Option<&'static str> {
    let ext = name.rsplit('.').next()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "py" | "sh" | "bash" | "toml" | "yaml" | "yml" | "rb" | "r" | "ps1" | "pl" | "conf" | "ini" | "nix" | "dockerfile" | "mk" | "cmake" => "#",
        "lua" | "sql" | "hs" | "elm" => "--",
        "bat" | "cmd" => "REM",
        "lisp" | "clj" | "el" | "scm" => ";",
        "md" | "txt" | "json" | "html" | "xml" | "css" | "svg" => return None,
        _ => "//",
    })
}

/// State of the Keyboard shortcuts tab.
#[derive(Default)]
struct ShortcutsUi {
    sel: usize,
    recording: bool,
    /// Presses recorded so far (two make a chord).
    keys: Vec<String>,
    notice: Option<String>,
    scroll: ScrollHandle,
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
    agent: AgentUi,
    /// Every agent: (which, installed, signed in), looked up at most every few seconds.
    agent_cache: RefCell<Option<(Instant, Vec<(agent::Provider, bool, bool)>)>>,
    /// Changes on disk under the project folder.
    watcher: Option<(notify::RecommendedWatcher, mpsc::Receiver<PathBuf>)>,
    /// More folders in the tree beside `root` (a multi-folder workspace), kept in the session.
    folders: Vec<PathBuf>,
    /// The find bar over the code, and what it holds.
    find: bool,
    find_query: String,
    find_with: String,
    find_replace: bool,
    find_case: bool,
    find_word: bool,
    find_regex: bool,
    /// Search panel options; `search_opts` shows the include/exclude boxes.
    search_case: bool,
    search_word: bool,
    search_regex: bool,
    search_replace: bool,
    search_opts: bool,
    search_with: String,
    search_inc: String,
    search_exc: String,
    popover: Popover,
    keymap: Keymap,
    shortcuts: ShortcutsUi,
    qo_scroll: ScrollHandle, // Go to file / command list
    /// Message in the status bar ("Saved main.rs").
    status: Option<SharedString>,
    /// Width of one code character, measured each frame.
    cw: Pixels,
    /// Bounds of the code list, written while painting, read by mouse and IME handlers.
    code_bounds: Rc<Cell<Bounds<Pixels>>>,
    dragging: bool,
    /// The cursor moved; scroll sideways to it on the next render.
    reveal_h: bool,
    wrap: Wrap,
    reveal_wrap: bool,
    /// Editor panes left to right when split (empty, or two or more). The focused one is
    /// `panes[focus_at]`: it shows `active` and keeps its state in `code_bounds` / `wrap`;
    /// its own fields here are unused until the focus moves away.
    panes: Vec<Pane>,
    focus_at: usize,
    /// Eased wheel scrolls under way: (list, its handle, where it is going).
    smooth: Vec<(SharedString, ScrollHandle, Pixels)>,
    /// A scrollbar being dragged: the list it moves.
    bar_drag: Option<ScrollHandle>,
    /// Commands asked for where there is no window at hand (extensions); run at the next frame.
    queued_cmds: Vec<Cmd>,
    scrolls: RefCell<HashMap<&'static str, ScrollHandle>>,
    /// The tab the tabs row last scrolled into view.
    tabs_seen: Cell<Option<usize>>,
    tree_scroll: UniformListScrollHandle,
    /// Started without a folder: the start page shows, `root` is only home.
    no_folder: bool,
    /// The SSH host (`user@host!port`) waiting for its password, and whether to keep a
    /// typed host in ~/.ssh/config once in.
    ssh_ask: Option<(String, bool)>,
    /// The Open editors list is unfolded.
    open_eds: bool,
    /// The project's own logo (shown instead of KI's), if it has one.
    logo: Logo,
    /// An open right-click menu (editor, tab, open editors) and where.
    ctx_menu: Option<(Vec<MenuItem>, Point<Pixels>)>,
    confirm: Option<Confirm>,
    /// Where the focused pane's minimap was painted.
    mini_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// A newer release (tag, download URL), once the check finds one.
    update: Option<(String, String)>,
    update_rx: Option<std::sync::mpsc::Receiver<Result<Option<(String, String)>, String>>>,
    /// The release notes being fetched after an update, shown when they come.
    notes_rx: Option<std::sync::mpsc::Receiver<Result<PathBuf, String>>>,
    /// The AI commit message being written.
    commit_ai: Option<Task<()>>,
    /// Ctrl+I: what to change, and the agent working on it.
    ai_edit: String,
    ai_edit_task: Option<Task<()>>,
    /// Tests found in the project, when they were last looked for, and the search.
    tests: Vec<testing::Case>,
    tests_at: Option<Instant>,
    tests_task: Option<Task<()>>,
    /// The check was asked for by hand: say what it found even when nothing.
    update_loud: bool,
    /// The new KI is in place; it runs after a restart.
    /// The Update button was pressed: downloading.
    updating: bool,
    update_checked: std::time::Instant,
    /// The gutter row whose git change card is open, in the focused file.
    hunk_card: Option<usize>,
    /// Local branches, read when the branch picker opens.
    branch_list: Vec<String>,
    /// Breakpoints: file, 0-based rows (sorted).
    breakpoints: HashMap<PathBuf, Vec<usize>>,
    /// The terminal tab debugged programs run in.
    debug_term: Option<usize>,
    /// The file tree's selected row, and whether keys go to the tree.
    tree_sel: Option<PathBuf>,
    tree_focus: bool,
    /// The tree's right-click menu: on a row (None: the project folder), at a point.
    tree_menu: Option<(Option<PathBuf>, Point<Pixels>)>,
    tree_edit: Option<TreeEdit>,
    tree_name: String,
    set_draft: String,
    ext_query: String,
    /// The focused text box's caret and the other end of its selection (byte offsets),
    /// and which box they belong to (another box starts with the caret at its end).
    fc: (usize, usize),
    fc_of: Option<Field>,
    /// Each text box's laid-out text from the last frame, for mouse clicks; the flag says
    /// it has been painted (so it can be asked for positions).
    field_layouts: RefCell<Vec<(Field, TextLayout, Rc<Cell<bool>>)>>,
    /// Open VSX themes seen this session (found or installed); `Ext::Vsx` indexes it.
    vsx: Vec<openvsx::Item>,
    vsx_installed: Vec<openvsx::Installed>,
    /// The last search's results, in order.
    vsx_hits: Vec<usize>,
    /// The query last sent, and when the box last changed without a search.
    vsx_sent: Option<String>,
    vsx_typed: Option<Instant>,
    vsx_error: Option<String>,
    vsx_busy: bool,
    /// Also list marketplace results that can't work in KI.
    vsx_all: bool,
    /// VS Code extensions with code, run by the extension host.
    exthost: ext_ui::ExtHostUi,
    vsx_rx: Vec<mpsc::Receiver<VsxMsg>>,
    vsx_details: HashMap<String, openvsx::Details>,
    /// How many files of each extension the project has (worked out once per folder).
    proj_exts: Option<HashMap<String, usize>>,
    notice: Option<Notice>,
    /// Cut or copied in the tree: (path, cut).
    tree_clip: Option<(Vec<PathBuf>, bool)>,
    /// Rows picked with Ctrl or Shift besides `tree_sel`.
    tree_more: Vec<PathBuf>,
    ext_rows: Vec<ExtRow>,
    /// Installs running in the background.
    ext_jobs: Vec<(Ext, mpsc::Receiver<Result<(), String>>)>,
    debug: Option<dap::Session>,
    /// What the debugger is doing before a session exists, or why it could not start.
    debug_note: Option<String>,
    /// Watched expressions (kept across sessions).
    watches: Vec<String>,
    /// A breakpoint's (condition, log message), by file and 0-based line.
    bp_extra: HashMap<(PathBuf, usize), (String, String)>,
    /// The breakpoint a menu is for, and the one being given a condition (false) or
    /// log message (true) in the Run panel.
    bp_target: Option<(PathBuf, usize)>,
    bp_edit: Option<(PathBuf, usize, bool)>,
    bp_draft: String,
    watch_draft: String,
    /// What is typed in the debug console.
    dbg_eval: String,
    /// Getting ready to debug (download, build) off the UI thread.
    debug_start: Option<std::sync::mpsc::Receiver<Result<DebugPlan, String>>>,
    /// Where the editor last jumped for a pause, so it jumps once per place.
    debug_at: Option<(PathBuf, usize)>,
    /// First press of a chord, waiting for the second.
    pending_chord: Option<String>,
    panel: Panel,
    field: Option<Field>,
    /// Earlier and undone states of the text boxes: (box, text, caret and anchor).
    field_undo: Vec<(Field, String, (usize, usize))>,
    field_redo: Vec<(Field, String, (usize, usize))>,
    query: String,
    /// Results of the last search, and whether it stopped at the cap.
    hits: Option<(Hits, bool)>,
    /// What the results are, when not a text search ("4 references to x"), and how many
    /// bytes of each hit to highlight.
    hits_note: Option<String>,
    /// The search box changed: the next frame starts a search. Replacing the task drops
    /// the search before it.
    search_due: bool,
    search_task: Option<Task<()>>,
    git: git::Status,
    commit_msg: String,
    /// Source control rows picked with Ctrl/Shift+click: (0 staged, 1 changed, 2 conflict; path).
    git_sel: Vec<(u8, String)>,
    git_anchor: Option<(u8, usize)>,
    /// The Source control list has the keyboard (after a click on a row).
    git_focus: bool,
    /// History shows only this file's commits.
    history_file: Option<String>,
    /// Who last changed the caret line: ((file, row, edits), text once git answered).
    blame: Option<((PathBuf, usize, u64), Option<String>)>,
    blame_task: Option<Task<()>>,
    /// Where the cursor was before jumps (Alt Left / Right), and tabs closed (Ctrl Shift T).
    nav_back: Vec<(PathBuf, Pos)>,
    nav_fwd: Vec<(PathBuf, Pos)>,
    closed: Vec<(PathBuf, Pos)>,
    /// Each tab's first screen row drawn last frame (sticky scroll reads it).
    top_rows: HashMap<usize, usize>,
    /// The pull request or issue a GitHub row's menu is for: (url, number).
    gh_target: Option<(String, u64)>,
    profile: git::Profile,
    /// GitHub through the gh CLI: account, pull requests, issues (None: not loaded yet).
    hub: Option<github::Hub>,
    hub_busy: bool,
    /// Load it again at the next frame (the account panel or menu was opened).
    hub_want: bool,
    /// A sign-in is waiting for the browser.
    hub_signing: bool,
    /// The avatar's menu, and when a click outside last shut it.
    account_menu: bool,
    /// Browser tabs' pages by tab id (or why one could not be made).
    webs: HashMap<u32, Result<Rc<web::Page>, String>>,
    web_next: u32,
    /// Pages being made (see `web_sync`).
    web_making: Vec<u32>,
    /// The address bar's text.
    web_url: String,
    /// Dev servers found when the start page opened.
    web_ports: Vec<u16>,
    dock_menu: bool,
    /// The dock's More menu (entries that did not fit).
    dock_more: bool,
    /// The GitHub panel's repository filter, and whether it lists them all.
    repo_query: String,
    repos_all: bool,
    history: Vec<git::Commit>,
    /// The commit opened in History, with its files.
    history_open: Option<(String, Vec<(char, String)>)>,
    account_shut: Option<Instant>,
    shell: Option<terminal::Shell>,
    shell_err: Option<String>,
    show_term: bool,
    /// The terminal panel's height, in design pixels.
    term_h: f32,
    term_focus: bool,
    term_input: String,
    /// Caret in `term_input`, a byte offset.
    term_cur: usize,
    /// The other end of the input line's selection (== term_cur: none).
    term_anchor: usize,
    /// A mouse drag is selecting in the input line.
    term_in_drag: bool,
    term_hist: Vec<String>,
    hist_ix: Option<usize>,
    term_scroll: UniformListScrollHandle,
    term_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Terminal text picked with the mouse: (anchor, head) as (row from the top of the
    /// scrollback, column).
    term_sel: Option<((usize, usize), (usize, usize))>,
    term_selecting: bool,
    term_cw: Pixels,
    /// The block clicked last.
    term_pick: Option<usize>,
    /// Dragging the terminal's top edge: (mouse y, height) when it started.
    term_drag: Option<(Pixels, f32)>,
    /// The sidebar's width, in design pixels.
    sidebar_w: f32,
    agent_w: f32,
    /// The caret as last drawn (row, x, key) and where its glide starts (row, x).
    caret_prev: Cell<(usize, f32, u64)>,
    caret_from: Cell<(usize, f32)>,
    /// Window width (as last rendered), for layouts that change when narrow.
    win_w: f32,
    /// Dragging the sidebar's right edge: (mouse x, width) when it started.
    side_drag: Option<(Pixels, f32)>,
    /// The same for the agent panel's left edge.
    agent_drag: Option<(Pixels, f32)>,
    /// Every terminal tab. The showing one (`term_ix`) is an empty slot: its state
    /// lives in the `shell` and `term_*` fields above.
    term_tabs: Vec<TermTab>,
    /// Two terminals side by side: the one typed in, and the one before it.
    term_split: bool,
    term_ix: usize,
    /// The loop that takes in shell output is running.
    term_loop: bool,
    /// rust-analyzer and what it found.
    intel: intel::Intel,
    copilot: copilot::Copilot,
    /// Files as of the last commit (None: not tracked), and gutter marks per file
    /// with the edit count they were made for.
    heads: HashMap<PathBuf, Option<Vec<String>>>,
    marks: HashMap<PathBuf, (u64, Vec<(usize, git::Mark)>)>,
    /// The git status the two above belong to.
    git_seen: git::Status,
    settings: settings::Settings,
    /// The Settings tab: category, search text and highlighted row.
    set_cat: settings::Cat,
    /// Settings edits go to this project's .ki/settings.json (the This project tab).
    set_project: bool,
    set_query: String,
    set_sel: usize,
    /// Shells installed here, the open "new terminal" menu, and the shell the next
    /// new tab runs (None: the default from Settings).
    shells: Vec<terminal::Kind>,
    term_menu: bool,
    next_shell: Option<terminal::Kind>,
    /// Per unsaved file, its edit count and since when, for auto save.
    edited_at: HashMap<PathBuf, (u64, Instant)>,
    /// The session as last written, to write only on change.
    session_saved: String,
}

/// A terminal tab that is not showing.
struct TermTab {
    shell: Option<terminal::Shell>,
    err: Option<String>,
    input: String,
    cur: usize,
    hist_ix: Option<usize>,
    scroll: UniformListScrollHandle,
    pick: Option<usize>,
}

impl Default for TermTab {
    fn default() -> Self {
        Self {
            shell: None,
            err: None,
            input: String::new(),
            cur: 0,
            hist_ix: None,
            scroll: UniformListScrollHandle::new(),
            pick: None,
        }
    }
}

/// A tab's name: the running command, else the folder the shell is in.
fn term_title(s: Option<&terminal::Shell>) -> String {
    let Some(s) = s else { return "terminal".into() };
    if let Some(b) = s.screen.blocks.last().filter(|b| !b.done) {
        return b.command.clone();
    }
    Path::new(&s.screen.cwd)
        .file_name()
        .map_or(s.name.to_string(), |n| n.to_string_lossy().into_owned())
}

fn took(d: Duration) -> String {
    let s = d.as_secs_f32();
    if s < 60. {
        format!("{s:.1}s")
    } else {
        format!("{}m {}s", s as u32 / 60, s as u32 % 60)
    }
}

const MAX_HITS: usize = 1000;



fn is_markdown(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"))
}

/// Comma-separated globs: one with a / is matched against the whole path, others
/// against each name in it ("*.rs", "target", "src/*").
fn globs(list: &str) -> Vec<String> {
    list.split(',').map(|p| p.trim().trim_end_matches('/').to_string()).filter(|p| !p.is_empty()).collect()
}

fn path_glob(pats: &[String], rel: &str) -> bool {
    pats.iter().any(|p| if p.contains('/') { glob(p, rel) } else { rel.split('/').any(|seg| glob(p, seg)) })
}

/// Every match of `re` in the project's text files, files filtered by include/exclude globs.
fn search_files(root: &Path, files: &[String], re: &regex::Regex, inc: &[String], exc: &[String]) -> (Hits, bool) {
    let (mut out, mut n): (Hits, usize) = (vec![], 0);
    for rel in files {
        if (!inc.is_empty() && !path_glob(inc, rel)) || path_glob(exc, rel) {
            continue;
        }
        let path = root.join(rel);
        if std::fs::metadata(&path).map_or(true, |m| m.len() > 2_000_000) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue; // binary or not UTF-8
        };
        let mut found = vec![];
        for (row, line) in text.lines().enumerate() {
            let ranges: Vec<Range<usize>> = re.find_iter(line).map(|m| m.range()).collect();
            if !ranges.is_empty() {
                found.push((row, ranges, line.to_string()));
                n += 1;
                if n >= MAX_HITS {
                    out.push((rel.clone(), found));
                    return (out, true);
                }
            }
        }
        if !found.is_empty() {
            out.push((rel.clone(), found));
        }
    }
    (out, false)
}

fn visible(name: &str) -> bool {
    let ex = EXCLUDE.read().unwrap();
    if ex.is_empty() {
        return ![".git", "target", "node_modules"].contains(&name);
    }
    !ex.iter().any(|p| glob(p, name))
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

/// The tree read again from disk, with the same folders open.
fn reread_tree(root: &Path, old: &[Entry], depth: usize) -> Vec<Entry> {
    let open: std::collections::HashSet<&Path> = old
        .iter()
        .filter(|e| e.expanded)
        .map(|e| e.path.as_path())
        .collect();
    fn build(
        dir: &Path,
        depth: usize,
        open: &std::collections::HashSet<&Path>,
        out: &mut Vec<Entry>,
    ) {
        for mut e in read_dir_sorted(dir, depth) {
            let deeper = e.is_dir && open.contains(e.path.as_path());
            e.expanded = deeper;
            let path = e.path.clone();
            out.push(e);
            if deeper {
                build(&path, depth + 1, open, out);
            }
        }
    }
    let mut out = vec![];
    build(root, depth, &open, &mut out);
    out
}

/// Watches `root` for changes; the paths arrive on the receiver.
fn watch(root: &Path) -> Option<(notify::RecommendedWatcher, mpsc::Receiver<PathBuf>)> {
    use notify::Watcher;
    let (tx, rx) = mpsc::channel();
    let mut w = notify::recommended_watcher(move |ev: notify::Result<notify::Event>| {
        if let Ok(ev) = ev {
            for p in ev.paths {
                let _ = tx.send(p);
            }
        }
    })
    .ok()?;
    w.watch(root, notify::RecursiveMode::Recursive).ok()?;
    Some((w, rx))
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
        "md" | "markdown" => "Markdown",
        "json" | "jsonc" => "JSON",
        "html" | "htm" => "HTML",
        "css" => "CSS",
        "scss" => "SCSS",
        "less" => "Less",
        "js" | "mjs" | "cjs" => "JavaScript",
        "jsx" => "JavaScript JSX",
        "ts" | "mts" | "cts" => "TypeScript",
        "tsx" => "TypeScript JSX",
        "py" | "pyi" => "Python",
        "c" => "C",
        "h" => "C Header",
        "cpp" | "cc" | "cxx" | "c++" | "hpp" | "hh" | "hxx" => "C++",
        "cs" => "C#",
        "java" => "Java",
        "kt" | "kts" => "Kotlin",
        "go" => "Go",
        "lua" => "Lua",
        "rb" => "Ruby",
        "php" => "PHP",
        "swift" => "Swift",
        "dart" => "Dart",
        "zig" => "Zig",
        "sh" | "bash" => "Shell",
        "ps1" => "PowerShell",
        "yaml" | "yml" => "YAML",
        "xml" => "XML",
        "sql" => "SQL",
        "vue" => "Vue",
        "svelte" => "Svelte",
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

/// Quick open's @ (symbols in the file) and # (symbols in the project).
/// A .code-workspace file listing these folders.
fn workspace_json(folders: &[PathBuf]) -> String {
    let list: Vec<serde_json::Value> = folders
        .iter()
        .map(|f| serde_json::json!({ "path": f.to_string_lossy() }))
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({ "folders": list, "settings": {} })).unwrap_or_default()
}

/// The folders a .code-workspace file names that exist, relative ones read from `dir`.
fn workspace_folders(text: &str, dir: &Path) -> Vec<PathBuf> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&theme::strip_jsonc(text)) else {
        return vec![];
    };
    v["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["path"].as_str())
        .map(|p| dir.join(p))
        .filter_map(|p| p.canonicalize().ok())
        .map(|p| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\").to_string()))
        .collect()
}

/// How visible the caret is `t` (0..1) into a pulse of each blinking style.
fn caret_alpha(style: usize, t: f32) -> f32 {
    let wave = (t * std::f32::consts::TAU).cos(); // 1 at the start, so a moved caret shows at once
    match style {
        0 => if t < 0.55 { 1. } else { 0. },
        1 => 0.5 + 0.5 * wave,
        2 => ((wave * 2.).clamp(-1., 1.) + 1.) / 2.,
        3 => if t < 0.6 { 1. } else { 0.25 },
        _ => 1.,
    }
}

/// "12" or "12:4" (one-based) as a zero-based (row, column).
fn line_target(q: &str) -> Option<(usize, usize)> {
    let mut it = q.trim().splitn(2, [':', ',']);
    let row: usize = it.next()?.trim().parse().ok()?;
    let col: usize = it.next().and_then(|c| c.trim().parse().ok()).unwrap_or(1);
    Some((row.max(1) - 1, col.max(1) - 1))
}

fn is_symbol_query(q: &str) -> bool {
    q.starts_with('@') || q.starts_with('#')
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
    if cfg!(windows) {
        // PATH as it is now (an agent installed since KI started is on it), not KI's copy.
        spawn_free(Command::new("cmd").args(["/C", "start", "", "powershell", "-NoExit", "-Command", &ps]).env("PATH", agent::path_env()));
        return;
    }
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let sh = match run {
        Some(cmd) => format!("cd {} && {cmd}", q(&dir.to_string_lossy())),
        None => format!("cd {}", q(&dir.to_string_lossy())),
    };
    if cfg!(target_os = "macos") {
        // Terminal runs it in a new window: AppleScript's string, so \ and " are escaped.
        let script = format!("tell application \"Terminal\" to do script \"{}\"", sh.replace('\\', "\\\\").replace('"', "\\\""));
        spawn_free(Command::new("osascript").args(["-e", &script, "-e", "tell application \"Terminal\" to activate"]));
    } else {
        // The shell stays open after the command, to read what it said.
        spawn_free(Command::new("x-terminal-emulator").args(["-e", "sh", "-c", &format!("{sh}; exec \"${{SHELL:-sh}}\"")]).current_dir(dir));
    }
}

/// The system's file manager: Explorer, Finder or the desktop's own.
fn file_manager() -> &'static str {
    if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    }
}

/// Starts a program that should outlive KI (outside KI's job, if Windows lets it).
fn spawn_free(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if cmd.creation_flags(0x0100_0000).spawn().is_ok() {
            return; // CREATE_BREAKAWAY_FROM_JOB
        }
        cmd.creation_flags(0);
    }
    let _ = cmd.spawn();
}

/// Puts KI in a job that ends with it, so language servers and shells never outlive KI,
/// even when it is killed.
#[cfg(windows)]
fn tie_children_to_ki() -> bool {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Default)]
    struct Limits {
        per_process_time: i64,
        per_job_time: i64,
        flags: u32,
        min_ws: usize,
        max_ws: usize,
        active: u32,
        affinity: usize,
        priority: u32,
        scheduling: u32,
        io: [u64; 6],
        process_memory: usize,
        job_memory: usize,
        peak_process: usize,
        peak_job: usize,
    }
    unsafe extern "system" {
        fn CreateJobObjectW(attrs: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            job: *mut c_void,
            class: i32,
            info: *const c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn GetCurrentProcess() -> *mut c_void;
    }
    let limits = Limits {
        flags: 0x2000 | 0x0800, // kill on job close, breakaway allowed
        ..Default::default()
    };
    // SAFETY: plain Win32 calls; the job handle stays open until KI exits, on purpose.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        !job.is_null()
            && SetInformationJobObject(
                job,
                9,
                (&raw const limits).cast(),
                size_of::<Limits>() as u32,
            ) != 0
            && AssignProcessToJobObject(job, GetCurrentProcess()) != 0
    }
}

impl Ki {
    /// `root` None: started with no folder (first run): a start page, nothing watched.
    fn new(root: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let no_folder = root.is_none();
        let root = root.unwrap_or_else(home_dir);
        let git = if no_folder { git::Status::default() } else { git::status(&root) };
        let profile = git::profile(&root);
        let watcher = if no_folder { None } else { watch(&root) };
        // ponytail: checks for disk changes 4 times a second; a channel wake-up would idle better.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let Ok(()) = this.update(cx, |this, cx| {
                    if this.auto_save_tick() | this.shift_breakpoints() | this.ext_tick() | this.vsx_tick() | this.recommend_tick() | this.agent_tick() | this.debug_tick(cx) | this.update_tick() | this.web_tick() | this.exthost_tick() | this.hover_tick() | this.copilot_tick(cx) | this.tests_tick(cx) | this.tm_tick() {
                        cx.notify();
                    }
                    let Some((_, rx)) = &this.watcher else { return };
                    let paths: Vec<PathBuf> = rx.try_iter().collect();
                    if !paths.is_empty()
                        && this.settings.on(settings::Key::FollowDisk)
                        && this.on_disk_change(&paths)
                    {
                        cx.notify();
                    }
                }) else {
                    break;
                };
            }
        })
        .detach();
        let mut ki = Self {
            focus: cx.focus_handle(),
            entries: if no_folder { vec![] } else { read_dir_sorted(&root, 0) },
            branch: if no_folder { None } else { git_branch(&root) },
            no_folder,
            ssh_ask: None,
            root,
            files: vec![],
            tabs: vec![],
            active: None,
            show_sidebar: true,
            show_agent: false,
            agent: AgentUi::default(),
            agent_cache: RefCell::default(),
            popover: Popover::None,
            keymap: Keymap::load(),
            shortcuts: ShortcutsUi::default(),
            qo_scroll: ScrollHandle::new(),
            status: None,
            cw: px(8.),
            code_bounds: Rc::default(),
            dragging: false,
            pending_chord: None,
            reveal_h: false,
            wrap: Wrap::default(),
            reveal_wrap: false,
            panes: vec![],
            focus_at: 0,
            smooth: vec![],
            bar_drag: None,
            queued_cmds: vec![],
            scrolls: RefCell::default(),
            tabs_seen: Cell::new(None),
            tree_scroll: UniformListScrollHandle::new(),
            open_eds: false,
            logo: Logo::Letter('K', FOCUS),
            ctx_menu: None,
            mini_bounds: Rc::default(),
            update: None,
            update_rx: Some(Self::check_updates()),
            notes_rx: update::just_updated().then(|| {
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(update::notes());
                });
                rx
            }),
            commit_ai: None,
            ai_edit: String::new(),
            ai_edit_task: None,
            tests: vec![],
            tests_at: None,
            tests_task: None,
            update_loud: false,
            updating: false,
            update_checked: std::time::Instant::now(),
            hunk_card: None,
            branch_list: vec![],
            breakpoints: HashMap::new(),
            debug_term: None,
            tree_sel: None,
            tree_focus: false,
            tree_menu: None,
            tree_edit: None,
            tree_name: String::new(),
            set_draft: String::new(),
            ext_query: String::new(),
            fc: (0, 0),
            fc_of: None,
            field_layouts: RefCell::default(),
            vsx: vec![],
            vsx_installed: vec![],
            vsx_hits: vec![],
            vsx_sent: None,
            vsx_typed: None,
            vsx_error: None,
            vsx_busy: false,
            vsx_all: false,
            exthost: ext_ui::ExtHostUi::new(),
            vsx_rx: vec![],
            vsx_details: HashMap::new(),
            proj_exts: None,
            notice: None,
            tree_clip: None,
            tree_more: Vec::new(),
            ext_rows: vec![],
            ext_jobs: vec![],
            debug: None,
            debug_note: None,
            watches: vec![],
            bp_extra: HashMap::new(),
            bp_target: None,
            bp_edit: None,
            bp_draft: String::new(),
            watch_draft: String::new(),
            dbg_eval: String::new(),
            debug_start: None,
            debug_at: None,
            panel: Panel::Files,
            field: None,
            field_undo: vec![],
            field_redo: vec![],
            query: String::new(),
            hits: None,
            hits_note: None,
            search_due: false,
            search_task: None,
            git,
            commit_msg: String::new(),
            git_sel: vec![],
            confirm: None,
            git_anchor: None,
            git_focus: false,
            history_file: None,
            blame: None,
            blame_task: None,
            nav_back: vec![],
            nav_fwd: vec![],
            closed: vec![],
            top_rows: HashMap::new(),
            gh_target: None,
            profile,
            hub: None,
            hub_busy: false,
            hub_want: false,
            hub_signing: false,
            account_menu: false,
            webs: HashMap::new(),
            web_next: 0,
            web_making: vec![],
            web_url: String::new(),
            web_ports: vec![],
            dock_menu: false,
            dock_more: false,
            repo_query: String::new(),
            repos_all: false,
            history: vec![],
            history_open: None,
            account_shut: None,
            shell: None,
            shell_err: None,
            show_term: false,
            term_h: TERM_H,
            term_focus: false,
            term_input: String::new(),
            term_cur: 0,
            term_anchor: 0,
            term_in_drag: false,
            term_hist: vec![],
            hist_ix: None,
            term_scroll: UniformListScrollHandle::new(),
            term_bounds: Rc::default(),
            term_sel: None,
            term_selecting: false,
            term_cw: px(8.),
            term_pick: None,
            term_tabs: vec![TermTab::default()],
            term_split: false,
            term_ix: 0,
            term_loop: false,
            term_drag: None,
            sidebar_w: SIDEBAR_W,
            agent_w: AGENT_W,
            caret_prev: Cell::new((0, 0., u64::MAX)),
            caret_from: Cell::new((0, 0.)),
            win_w: 1400.,
            watcher,
            folders: vec![],
            find: false,
            find_query: String::new(),
            find_with: String::new(),
            find_replace: false,
            find_case: false,
            find_word: false,
            find_regex: false,
            search_case: false,
            search_word: false,
            search_regex: false,
            search_replace: false,
            search_opts: false,
            search_with: String::new(),
            search_inc: String::new(),
            search_exc: String::new(),
            side_drag: None,
            agent_drag: None,
            intel: Default::default(),
            copilot: Default::default(),
            heads: HashMap::new(),
            marks: HashMap::new(),
            git_seen: git::Status::default(),
            settings: settings::Settings::load(),
            set_cat: settings::Cat::Common,
            set_project: false,
            set_query: String::new(),
            set_sel: 0,
            shells: terminal::available(),
            term_menu: false,
            next_shell: None,
            session_saved: String::new(),
            edited_at: HashMap::new(),
        };
        if !no_folder {
            ki.logo = project_logo(&ki.root);
            ki.settings.load_project(&ki.root);
        }
        ki.apply_all_settings();
        if !no_folder {
            ki.agent_load();
            ki.restore_session();
            // Left in its dev container last time: open it there again, as VS Code does.
            if remote::container_remembered(&ki.root) && remote::devcontainer(&ki.root).is_some() {
                ki.container_open(cx);
            }
            // A codespace's files show once gh forwards it again.
            if let Some(c) = remote::codespace_of(&ki.root) {
                ki.status = Some(format!("Reconnecting to codespace {c}…").into());
                let task = cx.background_executor().spawn(async move { remote::codespace_forward(&c) });
                cx.spawn(async move |this, cx| {
                    let r = task.await;
                    let _ = this.update(cx, |this, cx| {
                        match r {
                            Ok(_) => {
                                this.status = None;
                                this.tree_refresh();
                                this.files.clear();
                            }
                            Err(e) => this.status = Some(e.into()),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        ki
    }

    fn set_root(&mut self, root: PathBuf) {
        self.entries = read_dir_sorted(&root, 0);
        self.branch = git_branch(&root);
        self.git = git::status(&root);
        self.profile = git::profile(&root);
        self.hits = None;
        self.files.clear();
        self.tabs.clear();
        self.active = None;
        self.panes.clear();
        self.watcher = watch(&root);
        self.intel = Default::default();
        self.settings.load_project(&root);
        remember_folder(&root);
        self.logo = project_logo(&root);
        self.proj_exts = None;
        self.notice = None;
        self.no_folder = false;
        self.root = root;
        self.folders.clear();
        self.agent_load();
        self.restore_session();
        self.exthost.want = true;
    }

    /// The project folder, then any added ones.
    fn roots(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.root).chain(&self.folders)
    }

    fn is_root(&self, p: &Path) -> bool {
        self.roots().any(|r| r == p)
    }

    /// The tree read again, folders kept open. With added folders each folder is a top row.
    fn tree_build(&self) -> Vec<Entry> {
        if self.folders.is_empty() {
            return reread_tree(&self.root, &self.entries, 0);
        }
        let mut out = vec![];
        for r in self.roots() {
            let open = self.entries.iter().find(|e| e.depth == 0 && e.path == *r).is_none_or(|e| e.expanded);
            let name = dir_name(r);
            out.push(Entry { path: r.clone(), name: name.into(), depth: 0, is_dir: true, expanded: open });
            if open {
                out.extend(reread_tree(r, &self.entries, 1));
            }
        }
        out
    }

    /// Files for Go to file and Search: the project's relative, added folders' absolute.
    fn walk_all(&self) -> Vec<String> {
        if self.no_folder {
            return vec![];
        }
        let mut v = walk(&self.root);
        for f in &self.folders {
            v.extend(walk(f).into_iter().map(|r| f.join(r).to_string_lossy().replace('\\', "/")));
        }
        v
    }

    fn add_folder(&mut self, p: PathBuf) {
        if !p.is_dir() || self.is_root(&p) {
            return;
        }
        if let Some((w, _)) = &mut self.watcher {
            use notify::Watcher;
            let _ = w.watch(&p, notify::RecursiveMode::Recursive);
        }
        self.folders.push(p);
        self.tree_refresh();
        self.files.clear();
    }

    /// Opens a .code-workspace file: the first folder becomes the project, the rest are added.
    fn open_workspace(&mut self, file: &Path) {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let folders = workspace_folders(&text, file.parent().unwrap_or(Path::new(".")));
        let Some((first, rest)) = folders.split_first() else {
            self.status = Some("That workspace file lists no folders that exist".into());
            return;
        };
        self.set_root(first.clone());
        for f in rest {
            self.add_folder(f.clone());
        }
        self.show_sidebar = true;
    }

    fn remove_folder(&mut self, p: &Path) {
        let Some(i) = self.folders.iter().position(|f| f == p) else {
            return;
        };
        self.folders.remove(i);
        if let Some((w, _)) = &mut self.watcher {
            use notify::Watcher;
            let _ = w.unwatch(p);
        }
        self.tree_refresh();
        self.files.clear();
    }

    /// Git colour of a tree row: a file's own status letter, or a dot for a folder
    /// holding changes.
    fn tree_change(&self, path: &Path, dir: bool) -> Option<(char, u32)> {
        if !self.settings.on(settings::Key::TreeColours) {
            return None;
        }
        let rel = path
            .strip_prefix(&self.root)
            .ok()?
            .to_string_lossy()
            .replace('\\', "/");
        if dir {
            let pre = format!("{rel}/");
            let any = self.git.changes.iter().any(|c| c.path.starts_with(&pre));
            return any.then_some(('•', GIT_MODIFIED));
        }
        let c = self.git.changes.iter().find(|c| c.path == rel)?;
        let l = c.unstaged.or(c.staged)?;
        Some((l, letter_colour(l)))
    }

    /// Keeps the open file's gutter marks in step with its text and the last commit.
    fn refresh_marks(&mut self) {
        // ponytail: a new commit shows up as a changed status; a checkout that leaves the
        // status identical keeps old marks until the next edit-free status change.
        if self.git != self.git_seen {
            self.heads.clear();
            self.marks.clear();
            self.git_seen = self.git.clone();
        }
        if !self.git.repo {
            return;
        }
        let Some((path, edits)) = self
            .active_tab()
            .and_then(|t| Some((t.path()?.to_path_buf(), t.buf()?.edits)))
        else {
            return;
        };
        if self.marks.get(&path).is_some_and(|m| m.0 == edits) {
            return;
        }
        let root = &self.root;
        let head = self.heads.entry(path.clone()).or_insert_with(|| {
            path.strip_prefix(root)
                .ok()
                .and_then(|r| git::head_lines(root, r))
        });
        let Some(t) = self.active.map(|i| &self.tabs[i]) else {
            return;
        };
        let m = match (head, t.buf()) {
            (Some(head), Some(b)) => {
                let now: Vec<&str> = b.lines.iter().map(|l| &*l.text).collect();
                git::line_marks(head, &now)
            }
            _ => vec![],
        };
        self.marks.insert(path, (edits, m));
    }

    /// Files changed on disk: refresh the tree, git and open tabs. True if anything did.
    fn on_disk_change(&mut self, paths: &[PathBuf]) -> bool {
        let roots: Vec<PathBuf> = self.roots().cloned().collect();
        let rel = |p: &PathBuf| roots.iter().find_map(|r| p.strip_prefix(r).ok()).map(Path::to_path_buf);
        let in_git = |r: &Path| {
            r.components()
                .next()
                .is_some_and(|c| c.as_os_str() == ".git")
        };
        let ignored = |r: &Path| {
            r.components()
                .any(|c| !visible(&c.as_os_str().to_string_lossy()))
        };
        let rels: Vec<PathBuf> = paths.iter().filter_map(rel).collect();
        let files = rels.iter().any(|r| !ignored(r));
        let git = files || rels.iter().any(|r| in_git(r));
        if git {
            self.git = git::status(&self.root);
            self.branch = git_branch(&self.root);
        }
        if !files {
            return git;
        }
        self.entries = self.tree_build();
        if !self.files.is_empty() {
            self.files = self.walk_all(); // Go to file reads this list while open
        }
        for t in &mut self.tabs {
            let Doc::File { path, buf } = &mut t.doc else {
                continue;
            };
            if !paths.iter().any(|p| p == path) {
                continue;
            }
            match std::fs::read_to_string(&*path) {
                Ok(text) if !buf.dirty() => {
                    buf.reload_from(&text);
                }
                Ok(text) if text != buf.text() => {
                    self.status = Some(
                        format!("{} changed on disk; you have unsaved changes", t.title).into(),
                    );
                }
                _ => {}
            }
        }
        true
    }

    // ---------- file tree actions ----------

    /// The folder an action on `target` works in: a folder itself, a file's folder, or the project.
    fn tree_dir(&self, target: Option<&Path>) -> PathBuf {
        match target {
            Some(p) if p.is_dir() => p.to_path_buf(),
            Some(p) => p.parent().map_or(self.root.clone(), Path::to_path_buf),
            None => self.root.clone(),
        }
    }

    /// Opens folder `dir` in the tree (and its parents), if it is in it.
    fn tree_expand(&mut self, dir: &Path) {
        if dir == self.root {
            return;
        }
        if let Some(parent) = dir.parent() {
            self.tree_expand(parent);
        }
        if let Some(i) = self.entries.iter().position(|e| e.path == dir && e.is_dir && !e.expanded) {
            toggle_dir(&mut self.entries, i);
        }
    }

    /// Closes every folder (added workspace folders stay open, their contents closed).
    fn tree_collapse(&mut self) {
        let keep = usize::from(!self.folders.is_empty());
        self.entries.retain(|e| e.depth <= keep);
        for e in &mut self.entries {
            if e.depth == keep {
                e.expanded = false;
            }
        }
    }

    fn tree_refresh(&mut self) {
        self.entries = self.tree_build();
        self.git = git::status(&self.root);
        if !self.files.is_empty() {
            self.files = self.walk_all();
        }
    }

    /// Open tabs, breakpoints and the selection follow a file or folder that moved.
    fn tree_retarget(&mut self, old: &Path, new: &Path) {
        for t in &mut self.tabs {
            if let Doc::File { path, .. } = &mut t.doc
                && let Some(p) = files::moved(path, old, new)
            {
                t.title = p.file_name().map_or(t.title.clone(), |n| n.to_string_lossy().into_owned().into());
                *path = p;
            }
        }
        let bps: Vec<_> = self.breakpoints.keys().filter(|k| k.starts_with(old)).cloned().collect();
        for k in bps {
            if let (Some(v), Some(p)) = (self.breakpoints.remove(&k), files::moved(&k, old, new)) {
                self.breakpoints.insert(p, v);
            }
        }
        if let Some(p) = self.tree_sel.as_deref().and_then(|s| files::moved(s, old, new)) {
            self.tree_sel = Some(p);
        }
    }

    fn tree_act(&mut self, act: TreeAct, target: Option<PathBuf>, cx: &mut Context<Self>) {
        self.tree_menu = None;
        let t = target.as_deref();
        // Acting on the selected row acts on every picked row.
        let many: Vec<PathBuf> = match &target {
            Some(p) if self.tree_sel.as_ref() == Some(p) && !self.tree_more.is_empty() => {
                let mut v = vec![p.clone()];
                v.extend(self.tree_more.iter().filter(|q| *q != p).cloned());
                v
            }
            _ => target.clone().into_iter().collect(),
        };
        // A workspace folder itself is never cut, renamed or deleted from the tree.
        if many.iter().any(|p| self.is_root(p))
            && matches!(act, TreeAct::Cut | TreeAct::Copy | TreeAct::Duplicate | TreeAct::Rename | TreeAct::Delete)
        {
            return;
        }
        let done = |r: Result<PathBuf, String>, this: &mut Self| -> Option<PathBuf> {
            match r {
                Ok(p) => Some(p),
                Err(e) => {
                    this.status = Some(e.into());
                    None
                }
            }
        };
        match act {
            TreeAct::NewFile | TreeAct::NewFolder => {
                let dir = self.tree_dir(t);
                self.tree_expand(&dir);
                self.tree_edit = Some(TreeEdit::New { dir, folder: act == TreeAct::NewFolder });
                self.tree_name.clear();
                self.field = Some(Field::TreeName);
                self.show_panel_files();
            }
            TreeAct::Rename => {
                let Some(p) = target else { return };
                self.tree_name = p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
                self.tree_edit = Some(TreeEdit::Rename(p));
                self.field = Some(Field::TreeName);
            }
            TreeAct::Delete => {
                let named = |p: &Path| p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
                let mut moved = 0;
                let mut err = None;
                for p in &many {
                    match files::delete(p) {
                        Ok(()) => {
                            moved += 1;
                            // Tabs of deleted files close unless they hold unsaved work.
                            let gone: Vec<usize> = (0..self.tabs.len())
                                .rev()
                                .filter(|&i| self.tabs[i].path().is_some_and(|q| q.starts_with(p)) && !self.tabs[i].dirty())
                                .collect();
                            for i in gone {
                                self.close(i);
                            }
                        }
                        Err(e) => err = Some(format!("Could not delete {}: {e}", named(p))),
                    }
                }
                let bin = if cfg!(windows) { "the Recycle Bin" } else { "the Trash" };
                let what = if many.len() == 1 { named(&many[0]) } else { format!("{moved} items") };
                self.status = Some(err.unwrap_or_else(|| format!("Moved {what} to {bin}")).into());
                if moved > 0 {
                    self.tree_sel = None;
                    self.tree_more.clear();
                    self.tree_refresh();
                }
            }
            TreeAct::Cut | TreeAct::Copy => {
                if let Some(p) = many.first() {
                    let name = if many.len() == 1 {
                        p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned())
                    } else {
                        format!("{} items", many.len())
                    };
                    self.status = Some(format!("{} {name}; paste into a folder", if act == TreeAct::Cut { "Cut" } else { "Copied" }).into());
                    self.tree_clip = Some((many.clone(), act == TreeAct::Cut));
                }
            }
            TreeAct::Paste => {
                let Some((from, cut)) = self.tree_clip.clone() else { return };
                let dir = self.tree_dir(t);
                let mut last = None;
                for f in &from {
                    let r = if cut { files::move_into(f, &dir) } else { files::copy_into(f, &dir) };
                    if let Some(to) = done(r, self) {
                        if cut {
                            self.tree_retarget(f, &to);
                        }
                        last = Some(to);
                    }
                }
                if cut {
                    self.tree_clip = None;
                }
                if let Some(to) = last {
                    self.tree_expand(&dir);
                    self.tree_sel = Some(to);
                    self.tree_more.clear();
                    self.tree_refresh();
                }
            }
            TreeAct::Duplicate => {
                let Some(p) = target else { return };
                let dir = self.tree_dir(p.parent());
                if let Some(to) = done(files::copy_into(&p, &dir), self) {
                    self.tree_sel = Some(to);
                    self.tree_refresh();
                }
            }
            TreeAct::CopyPath | TreeAct::CopyRelPath => {
                let p = target.unwrap_or_else(|| self.root.clone());
                let text = if act == TreeAct::CopyRelPath {
                    p.strip_prefix(&self.root).unwrap_or(&p).to_string_lossy().replace('\\', "/")
                } else {
                    p.to_string_lossy().into_owned()
                };
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            TreeAct::Reveal => {
                let p = target.unwrap_or_else(|| self.root.clone());
                if cfg!(windows) {
                    spawn_free(Command::new("explorer").arg(format!("/select,{}", p.display())));
                } else if cfg!(target_os = "macos") {
                    spawn_free(Command::new("open").arg("-R").arg(&p));
                } else {
                    spawn_free(Command::new(file_manager()).arg(self.tree_dir(Some(&p))));
                }
            }
            TreeAct::RemoveFolder => {
                if let Some(p) = t {
                    self.remove_folder(p);
                }
            }
            TreeAct::Terminal => {
                let dir = self.tree_dir(t);
                self.term_new(cx);
                let d = dir.display().to_string().replace('\'', "''");
                self.term_run(&format!("cd '{d}'"), cx);
            }
        }
    }

    fn show_panel_files(&mut self) {
        self.panel = Panel::Files;
        self.show_sidebar = true;
    }

    /// Enter in the tree's name box: make the file or folder, or rename.
    fn tree_commit(&mut self) {
        let Some(edit) = self.tree_edit.clone() else {
            self.field = None;
            return;
        };
        let name = self.tree_name.clone();
        let r = match &edit {
            TreeEdit::New { dir, folder } => files::create(dir, &name, *folder),
            TreeEdit::Rename(p) => files::rename(p, &name),
        };
        match r {
            Ok(to) => {
                self.field = None;
                self.tree_edit = None;
                self.tree_focus = true;
                if let TreeEdit::Rename(p) = &edit {
                    self.tree_retarget(p, &to);
                }
                if let Some(parent) = to.parent() {
                    let parent = parent.to_path_buf();
                    self.tree_refresh();
                    self.tree_expand(&parent);
                }
                self.tree_sel = Some(to.clone());
                if matches!(edit, TreeEdit::New { folder: false, .. }) {
                    self.open(to);
                    self.tree_focus = false;
                }
            }
            // Keep the box open so the name can be fixed.
            Err(e) => self.status = Some(e.into()),
        }
    }

    /// Moves a dragged row (or copies files dropped from outside) into the folder at `target`.
    fn tree_drop(&mut self, from: &[PathBuf], target: Option<&Path>, copy: bool) {
        let dir = self.tree_dir(target);
        let from: Vec<&PathBuf> = from.iter().filter(|f| !self.is_root(f)).collect();
        for f in from {
            let r = if copy { files::copy_into(f, &dir) } else { files::move_into(f, &dir) };
            match r {
                Ok(to) => {
                    if !copy {
                        self.tree_retarget(f, &to);
                    }
                    self.tree_sel = Some(to);
                }
                Err(e) => self.status = Some(e.into()),
            }
        }
        self.tree_refresh();
        self.tree_expand(&dir);
    }

    /// Keys while the tree has focus. False: not a tree key, let it go on.
    fn tree_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let ks = &ev.keystroke;
        let m = &ks.modifiers;
        let sel = self.tree_sel.clone();
        let ix = sel.as_ref().and_then(|s| self.entries.iter().position(|e| &e.path == s));
        let act = match (m.control || m.platform, m.shift || m.alt, ks.key.as_str()) {
            (true, false, "c") => Some(TreeAct::Copy),
            (true, false, "x") => Some(TreeAct::Cut),
            (true, false, "v") => Some(TreeAct::Paste),
            (true, false, "d") => Some(TreeAct::Duplicate),
            (false, false, "f2") => Some(TreeAct::Rename),
            (false, false, "delete") => Some(TreeAct::Delete),
            _ => None,
        };
        if let Some(a) = act {
            if a != TreeAct::Paste && sel.is_none() {
                return true;
            }
            self.tree_act(a, sel, cx);
            return true;
        }
        if m.control || m.alt || m.platform {
            self.tree_focus = false;
            return false;
        }
        let n = self.entries.len();
        match ks.key.as_str() {
            "up" | "down" if n > 0 => {
                let i = match (ix, ks.key.as_str()) {
                    (None, _) => 0,
                    (Some(i), "up") => i.saturating_sub(1),
                    (Some(i), _) => (i + 1).min(n - 1),
                };
                self.tree_sel = Some(self.entries[i].path.clone());
                self.tree_more.clear();
            }
            "right" | "left" => {
                if let Some(i) = ix {
                    let e = &self.entries[i];
                    let open = ks.key == "right";
                    if e.is_dir && e.expanded != open {
                        toggle_dir(&mut self.entries, i);
                    } else if !open {
                        // Already closed (or a file): go to the folder above.
                        let d = e.depth;
                        if let Some(p) = self.entries[..i].iter().rposition(|x| x.depth + 1 == d && d > 0) {
                            self.tree_sel = Some(self.entries[p].path.clone());
                        }
                    }
                }
            }
            "enter" => {
                if let Some(i) = ix {
                    let file = !self.entries[i].is_dir;
                    self.click_entry(i);
                    if file {
                        self.tree_focus = false;
                    }
                }
            }
            "escape" => {
                self.tree_clip = None;
                self.tree_more.clear();
                self.tree_focus = false;
            }
            _ => {
                self.tree_focus = false;
                return false;
            }
        }
        true
    }

    fn click_entry(&mut self, ix: usize) {
        if self.entries[ix].is_dir {
            toggle_dir(&mut self.entries, ix);
        } else {
            self.remember();
            self.open_preview(self.entries[ix].path.clone());
        }
    }

    /// Opens `path` in the preview tab: the unedited preview tab of this pane, if
    /// there is one, shows it instead of what it showed.
    fn open_preview(&mut self, path: PathBuf) {
        if self.tabs.iter().any(|t| t.path() == Some(&path)) {
            return self.open(path);
        }
        let group = self.panes.get(self.focus_at).map_or(0, |p| p.id);
        let spare = self.tabs.iter().position(|t| t.transient && t.group == group && t.buf().is_some_and(|b| b.edits == 0));
        match spare {
            Some(i) => {
                let t = &mut self.tabs[i];
                t.title = path.file_name().unwrap_or_default().to_string_lossy().into_owned().into();
                t.doc = Doc::File { buf: Buffer::load(&path), path };
                t.scroll = UniformListScrollHandle::new();
                t.hscroll = px(0.);
                t.preview = false;
                self.show_tab(i);
            }
            None => {
                self.open(path);
                if let Some(a) = self.active {
                    self.tabs[a].transient = true;
                }
            }
        }
    }

    /// Where the cursor is: the file and position.
    fn here(&self) -> Option<(PathBuf, Pos)> {
        let t = self.active_tab()?;
        Some((t.path()?.to_path_buf(), t.buf()?.cur))
    }

    /// Notes where the cursor is before a jump, for Go back.
    fn remember(&mut self) {
        if let Some(h) = self.here() {
            if self.nav_back.last() != Some(&h) {
                self.nav_back.push(h);
                if self.nav_back.len() > 50 {
                    self.nav_back.remove(0);
                }
            }
            self.nav_fwd.clear();
        }
    }

    /// Go back (or forward): to the last place noted, noting this one the other way.
    fn nav(&mut self, back: bool) {
        let here = self.here();
        let (from, to) = if back { (&mut self.nav_back, &mut self.nav_fwd) } else { (&mut self.nav_fwd, &mut self.nav_back) };
        // Places in files since closed or deleted are skipped.
        while let Some((p, pos)) = from.pop() {
            if Some((&p, pos)) == here.as_ref().map(|h| (&h.0, h.1)) || !p.is_file() {
                continue;
            }
            if let Some(h) = here {
                to.push(h);
            }
            self.go_to(p, pos);
            return;
        }
    }

    /// Shows `path` with the cursor at `pos` (kept inside the file).
    fn go_to(&mut self, path: PathBuf, pos: Pos) {
        self.open(path);
        if let Some(b) = self.buf_mut() {
            let row = pos.row.min(b.lines.len() - 1);
            let col = pos.col.min(b.lines[row].len());
            b.move_to(Pos::new(row, col), false);
            self.reveal_cursor();
        }
    }

    fn open(&mut self, path: PathBuf) {
        if let Some(i) = self.tabs.iter().position(|t| t.path() == Some(&path)) {
            self.show_tab(i);
            return;
        }
        let title = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
            .into();
        let buf = Buffer::load(&path);
        self.push_tab(title, Doc::File { path, buf });
    }

    /// Auto save: writes files left unchanged for a second. True if any was saved.
    fn auto_save_tick(&mut self) -> bool {
        if !self.settings.on(settings::Key::AutoSave) {
            self.edited_at.clear();
            return false;
        }
        let mut due = vec![];
        let mut seen = HashMap::new();
        for (i, t) in self.tabs.iter().enumerate() {
            let (Some(p), Some(b)) = (t.path(), t.buf()) else {
                continue;
            };
            if !b.dirty() || b.readonly {
                continue;
            }
            let since = match self.edited_at.get(p) {
                Some(&(e, at)) if e == b.edits => at,
                _ => Instant::now(),
            };
            let wait = self.settings.get(settings::Key::AutoSaveDelay) as u64;
            if since.elapsed() >= Duration::from_secs(wait) {
                due.push(i);
            } else {
                seen.insert(p.to_path_buf(), (b.edits, since));
            }
        }
        self.edited_at = seen;
        for &i in &due {
            self.write_tab(i);
        }
        !due.is_empty()
    }

    /// Reopens what was open in this project last time (files that still exist).
    fn restore_session(&mut self) {
        let Some(s) = session::Session::load(&self.root) else {
            return;
        };
        self.ext_restore(s.ext.clone());
        let mut active = None;
        for (i, (path, row, col)) in s.tabs.into_iter().enumerate() {
            if !path.is_file() {
                continue;
            }
            self.open(path);
            if let Some(b) = self.buf_mut() {
                let row = row.min(b.lines.len() - 1);
                let col = col.min(b.lines[row].len());
                b.move_to(Pos::new(row, col), false);
            }
            if s.active == Some(i) {
                active = self.active;
            }
        }
        if active.is_some() {
            self.active = active;
        }
        self.show_sidebar = s.sidebar;
        for f in s.folders {
            self.add_folder(f);
        }
        self.reveal_cursor();
    }

    /// Writes the session when it changed.
    // ponytail: checked every frame and written on each change (cursor moves too); a few
    // hundred bytes, so cheap; debounce if it ever shows up in a profile.
    fn save_session(&mut self) {
        if self.no_folder {
            return;
        }
        let s = session::Session {
            tabs: (0..self.tabs.len())
                .filter_map(|i| {
                    let t = &self.tabs[i];
                    match (t.path(), t.buf()) {
                        (Some(p), Some(b)) => Some((p.to_path_buf(), b.cur.row, b.cur.col)),
                        // A file in an extension's editor that keeps its own document.
                        _ => self.ext_custom_doc(i).map(|p| (p, 0, 0)),
                    }
                })
                .collect(),
            active: self.active.and_then(|a| {
                // index among file tabs only (Settings isn't saved)
                let file = |i: usize| self.tabs[i].path().is_some() || self.ext_custom_doc(i).is_some();
                (a < self.tabs.len() && file(a)).then(|| (0..a).filter(|&i| file(i)).count())
            }),
            sidebar: self.show_sidebar,
            folders: self.folders.clone(),
            ext: self.ext_session(),
        };
        let json = s.to_json();
        if json != self.session_saved {
            session::Session::save(&self.root, &json);
            self.session_saved = json;
        }
    }

    /// Width of the gutter: line numbers, or just room for git marks.
    fn gutter_w(&self) -> Pixels {
        u(if self.settings.on(settings::Key::LineNumbers) {
            GUTTER_W
        } else {
            24.
        })
    }

    fn push_tab(&mut self, title: SharedString, doc: Doc) {
        let group = self.panes.get(self.focus_at).map_or(0, |p| p.id);
        self.tabs.push(Tab {
            title,
            doc,
            group,
            scroll: UniformListScrollHandle::new(),
            hscroll: px(0.),
            preview: false,
            transient: false,
        });
        self.active = Some(self.tabs.len() - 1);
    }

    fn close(&mut self, i: usize) {
        if let (Some(p), Some(b)) = (self.tabs[i].path(), self.tabs[i].buf()) {
            self.closed.push((p.to_path_buf(), b.cur));
            if self.closed.len() > 30 {
                self.closed.remove(0);
            }
        }
        let was_active = self.active == Some(i);
        // Split: the pane showing it moves to the nearest other tab of its own group.
        let g = self.tabs[i].group;
        let repl = (0..self.tabs.len())
            .filter(|&k| k != i && self.tabs[k].group == g)
            .min_by_key(|k| k.abs_diff(i));
        if self.panes.len() > 1 && repl.is_some() {
            let r = repl.unwrap_or(i);
            if was_active {
                self.active = Some(r);
            } else {
                let f = self.focus_at;
                for (k, p) in self.panes.iter_mut().enumerate() {
                    if k != f && p.tab == i {
                        p.tab = r;
                    }
                }
            }
            self.tabs.remove(i);
            for p in &mut self.panes {
                if p.tab > i && p.tab != usize::MAX {
                    p.tab -= 1;
                }
            }
            if let Some(a) = self.active.filter(|&a| a > i) {
                self.active = Some(a - 1);
            }
            self.panes_fix();
            return;
        }
        if was_active && self.panes.len() > 1 {
            // The pane goes with its file; the next pane takes the focus.
            let f = self.focus_at;
            let next = if f + 1 < self.panes.len() { f + 1 } else { f - 1 };
            self.focus_pane(self.panes[next].tab);
            self.panes.remove(f);
            if self.focus_at > f {
                self.focus_at -= 1;
            }
        } else {
            // A pane showing the closed file goes too (panes_fix drops it).
            let f = self.focus_at;
            for (k, p) in self.panes.iter_mut().enumerate() {
                if k != f && p.tab == i {
                    p.tab = usize::MAX;
                }
            }
        }
        self.tabs.remove(i);
        for p in &mut self.panes {
            if p.tab > i && p.tab != usize::MAX {
                p.tab -= 1;
            }
        }
        if !(was_active && !self.panes.is_empty()) {
            self.active = self.active.and_then(|a| active_after_close(a, i, self.tabs.len()));
        } else if let Some(a) = self.active.filter(|&a| a > i) {
            self.active = Some(a - 1);
        }
        self.panes_fix();
    }

    /// Keeps the panes sound: no pane repeats the focused file, one pane is no split.
    fn panes_fix(&mut self) {
        let (f, a) = (self.focus_at, self.active);
        let mut k = 0;
        let mut removed_before = 0;
        self.panes.retain(|p| {
            let keep = k == f || (Some(p.tab) != a && p.tab != usize::MAX);
            if !keep && k < f {
                removed_before += 1;
            }
            k += 1;
            keep
        });
        self.focus_at = f.saturating_sub(removed_before);
        if self.panes.len() < 2 || self.active.is_none() {
            self.panes.clear();
            self.focus_at = 0;
        }
    }

    /// Opens tab `t` (or another open file) in a new pane right of the focused one.
    fn split_right(&mut self, t: Option<usize>) {
        let Some(a) = self.active else { return };
        let new = t.unwrap_or(a);
        if self.panes.is_empty() {
            for tab in &mut self.tabs {
                tab.group = 0;
            }
        }
        let g = self.panes.get(self.focus_at).map_or(0, |p| p.id);
        if self.tabs[new].group != g {
            // Already in another pane: go there.
            return self.show_tab(new);
        }
        // The file moves into the new pane; this pane keeps another of its tabs.
        let stay = if new != a {
            Some(a)
        } else {
            (0..self.tabs.len()).filter(|&k| k != new && self.tabs[k].group == g).min_by_key(|k| k.abs_diff(new))
        };
        let Some(stay) = stay else {
            self.status = Some("Open another file to split the editor".into());
            return;
        };
        if self.panes.is_empty() {
            self.panes.push(Pane { id: 0, tab: a, bounds: Rc::default(), wrap: Wrap::default() });
            self.focus_at = 0;
        }
        let id = self.panes.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        self.tabs[new].group = id;
        self.active = Some(stay);
        let at = self.focus_at + 1;
        self.panes.insert(at, Pane { id, tab: new, bounds: Rc::default(), wrap: Wrap::default() });
        self.focus_pane(new);
    }

    /// The tab in every pane, left to right (none when not split).
    fn pane_tabs(&self) -> Vec<usize> {
        self.panes
            .iter()
            .enumerate()
            .map(|(k, p)| if k == self.focus_at { self.active.unwrap_or(usize::MAX) } else { p.tab })
            .collect()
    }

    /// The pane, other than the focused one, showing tab `ti`.
    fn other_pane(&self, ti: usize) -> Option<usize> {
        (0..self.panes.len()).find(|&k| k != self.focus_at && self.panes[k].tab == ti)
    }

    fn active_tab(&self) -> Option<&Tab> {
        self.active.map(|i| &self.tabs[i])
    }

    fn buf_mut(&mut self) -> Option<&mut Buffer> {
        match &mut self.tabs[self.active?].doc {
            Doc::File { buf, .. } => Some(buf),
            _ => None,
        }
    }

    /// Scrolls so the cursor is visible, down and sideways.
    fn reveal_cursor(&mut self) {
        if let Some(b) = self.buf_mut() {
            b.unfold_caret();
        }
        let Some(t) = self.active_tab() else { return };
        let Some(b) = t.buf() else { return };
        t.scroll
            .scroll_to_item(b.row_to_screen(b.cur.row), ScrollStrategy::Nearest);
        self.reveal_h = true; // sideways needs text layout, so it happens in render
        self.reveal_wrap = self.wrapping();
    }

    fn wrapping(&self) -> bool {
        self.settings.on(settings::Key::WordWrap)
    }

    /// Lays out the wrapped rows of both editor panes when anything they hang on changed.
    fn update_wrap(&mut self, window: &Window) {
        self.panes_fix();
        if let Some(w) = self.layout_wrap(self.active, self.code_bounds.get().size.width, &self.wrap, window) {
            self.wrap = w;
        }
        for k in (0..self.panes.len()).filter(|&k| k != self.focus_at) {
            let p = &self.panes[k];
            if let Some(w) = self.layout_wrap(Some(p.tab), p.bounds.get().size.width, &p.wrap, window) {
                self.panes[k].wrap = w;
            }
        }
    }

    /// New wrapped rows for tab `ti` in a pane `width` wide, or None if `old` still holds.
    fn layout_wrap(&self, ti: Option<usize>, width: Pixels, old: &Wrap, window: &Window) -> Option<Wrap> {
        let (cw, w) = (self.cw, width - self.gutter_w() - self.minimap_w() - self.cw * 2.);
        let Some((path, b)) = ti
            .and_then(|i| self.tabs.get(i))
            .and_then(|t| Some((t.path()?, t.buf()?)))
            .filter(|_| self.wrapping() && w > cw * 10.)
        else {
            return old.key.is_some().then(Wrap::default);
        };
        let key = (path.to_path_buf(), b.edits, b.folds.clone(), f32::from(w) as i32, layout_key());
        if old.key.as_ref() == Some(&key) {
            return None;
        }
        let (mut segs, mut first, mut inds) = (vec![], vec![usize::MAX; b.lines.len()], vec![]);
        for i in 0..b.screen_len() {
            let row = b.screen_to_row(i);
            let l = &b.lines[row];
            first[row] = segs.len();
            // ASCII is exact in a monospace font; anything else is measured.
            let shaped = (!l.display.is_ascii()).then(|| caret(window, l));
            let x = |i: usize| match &shaped {
                Some(c) => f32::from(c.x(i)),
                None => f32::from(cw) * i as f32,
            };
            let lead = l.display.len() - l.display.trim_start().len();
            // A deep indent would leave too little room: then later rows start at the edge.
            let ind = Some(x(lead)).filter(|&i| i <= f32::from(w) / 2.).unwrap_or(0.);
            let starts = editor::wrap_starts(&l.display, &x, f32::from(w), ind);
            for (k, &s) in starts.iter().enumerate() {
                let e = starts.get(k + 1).copied().unwrap_or(l.display.len());
                let x1 = if k + 1 < starts.len() { x(e) } else { f32::INFINITY };
                segs.push((row, s, e, x(s), x1));
                inds.push(if k == 0 { 0. } else { ind });
            }
        }
        Some(Wrap { key: Some(key), segs, first, ind: inds })
    }

    /// The wrapped rows of tab `ti`, if it is in a pane and they fit it as it is now.
    fn wrap_of(&self, ti: usize) -> Option<&Wrap> {
        let w = if self.active == Some(ti) {
            &self.wrap
        } else if let Some(k) = self.other_pane(ti) {
            &self.panes[k].wrap
        } else {
            return None;
        };
        let k = w.key.as_ref()?;
        let t = self.tabs.get(ti)?;
        let b = t.buf()?;
        (t.path()? == k.0 && b.edits == k.1 && b.folds == k.2).then_some(w)
    }

    /// True if the wrapped rows were laid out for the active file as it is now.
    fn wrap_fresh(&self) -> bool {
        self.active.is_some_and(|a| self.wrap_of(a).is_some())
    }

    /// Moves the focus to the editor pane showing `ti`, if one does.
    fn focus_pane(&mut self, ti: usize) {
        if let Some(j) = self.other_pane(ti) {
            self.focus_pane_at(j);
        }
    }

    /// Moves the focus to pane `j`.
    fn focus_pane_at(&mut self, j: usize) {
        let f = self.focus_at;
        if j == f || j >= self.panes.len() {
            return;
        }
        let ti = self.panes[j].tab;
        // The focused pane's state goes back to its slot; the new one's comes out.
        self.panes[f].tab = self.active.unwrap_or(usize::MAX);
        self.panes[f].bounds.set(self.code_bounds.get());
        std::mem::swap(&mut self.panes[f].wrap, &mut self.wrap);
        self.code_bounds.set(self.panes[j].bounds.get());
        std::mem::swap(&mut self.wrap, &mut self.panes[j].wrap);
        self.focus_at = j;
        self.active = Some(ti);
        self.hide_hover();
        self.intel_close_completion();
    }

    /// Shows tab `i` in the focused pane (or focuses the pane already showing it).
    fn show_tab(&mut self, i: usize) {
        // A tab shows in its own group's pane.
        let g = self.tabs[i].group;
        if let Some(j) = self.panes.iter().position(|p| p.id == g) {
            self.focus_pane_at(j);
        }
        self.active = Some(i);
    }

    /// Opens (or refreshes) the side-by-side changes of `rel` since the last commit.
    fn open_diff(&mut self, rel: &str) {
        self.open_diff_at(rel, None);
    }

    /// The side-by-side changes of `rel`: since the last commit, or (`at`) made by that commit.
    fn open_diff_at(&mut self, rel_path: &str, at: Option<&str>) {
        let full = self.root.join(rel_path);
        let lang = syntax::for_path(&full);
        let (old_t, new_t) = match at {
            Some(h) => (git::text_at(&self.root, &format!("{h}^"), rel_path), git::text_at(&self.root, h, rel_path)),
            None => (
                git::head_text(&self.root, Path::new(rel_path)).unwrap_or_default(),
                std::fs::read_to_string(&full).unwrap_or_default(),
            ),
        };
        let key = at.map_or_else(|| rel_path.to_string(), |h| format!("{h}:{rel_path}"));
        let rel = key.as_str();
        let (old, new) = (Buffer::from_text(&old_t, lang), Buffer::from_text(&new_t, lang));
        let lines = |t: &str, b: &Buffer| -> Vec<String> {
            if t.is_empty() {
                vec![] // no file on that side, not one empty line
            } else {
                b.lines.iter().map(|l| l.text.to_string()).collect()
            }
        };
        let (a, b) = (lines(&old_t, &old), lines(&new_t, &new));
        let rows = git::side_by_side(a.len(), b.len(), &git::hunks(&a, &b));
        let doc = Doc::Diff { rel: rel.to_string(), old, new, rows };
        let name = rel_path.rsplit('/').next().unwrap_or(rel_path);
        let title = match at {
            Some(h) => format!("{name} ({h})"),
            None => format!("{name} (changes)"),
        };
        match self
            .tabs
            .iter()
            .position(|t| matches!(&t.doc, Doc::Diff { rel: r, .. } if r == rel))
        {
            Some(i) => {
                self.tabs[i].doc = doc;
                self.show_tab(i);
            }
            None => self.push_tab(title.into(), doc),
        }
    }

    /// Side by side: the last commit on the left, the file now on the right.
    fn diff_view(&self, ti: usize, cx: &mut Context<Self>) -> AnyElement {
        let Doc::Diff { rows, .. } = &self.tabs[ti].doc else {
            return div().into_any_element();
        };
        if rows.is_empty() {
            return note("git-compare", "No changes", "This file is the same as in the last commit.")
                .into_any_element();
        }
        uniform_list(
            "diff",
            rows.len(),
            cx.processor(move |this, range: Range<usize>, _, _| {
                let Some(Doc::Diff { old, new, rows, .. }) = this.tabs.get(ti).map(|t| &t.doc) else {
                    return vec![];
                };
                range
                    .map(|i| {
                        let (a, b) = rows[i];
                        let same = a.zip(b).is_some_and(|(a, b)| old.lines[a].text == new.lines[b].text);
                        let side = |line: Option<usize>, buf: &Buffer, tint: u32| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .flex()
                                .overflow_hidden()
                                .when(!same && line.is_some(), |d| d.bg(rgba(tint)))
                                .when(line.is_none(), |d| d.bg(rgba(DIFF_GAP)))
                                .child(
                                    div()
                                        .w(u(52.))
                                        .flex_none()
                                        .flex()
                                        .justify_end()
                                        .pr(u(14.))
                                        .text_color(rgba(GUTTER))
                                        .children(line.map(|l| (l + 1).to_string())),
                                )
                                .children(line.map(|l| {
                                    StyledText::new(buf.lines[l].display.clone())
                                        .with_highlights(buf.lines[l].highlights.clone())
                                }))
                        };
                        div()
                            .id(i)
                            .w_full()
                            .h(u(code_line()))
                            .flex()
                            .whitespace_nowrap()
                            .child(side(a, old, DIFF_DEL))
                            .child(div().w(px(1.)).flex_none().bg(rgba(LINE)))
                            .child(side(b, new, DIFF_ADD))
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.tabs[ti].scroll)
        .flex_1()
        .pt(u(10.))
        .font_family(code_font())
        .text_size(u(code_size()))
        .text_color(rgba(CODE))
        .into_any_element()
    }

    /// The git change behind a gutter mark on `row` of the focused file, and its old lines.
    fn hunk_at(&self, row: usize) -> Option<(git::Hunk, Vec<String>)> {
        let t = self.active_tab()?;
        let (path, b) = (t.path()?, t.buf()?);
        let head = self.heads.get(path)?.as_ref()?;
        let now: Vec<&str> = b.lines.iter().map(|l| &*l.text).collect();
        let hunks = git::hunks(head, &now);
        let h = git::hunk_at(&hunks, row)?.clone();
        let old = head[h.base.clone()].to_vec();
        Some((h, old))
    }

    /// Puts the change at gutter row `row` back to how it was in the last commit.
    fn revert_hunk(&mut self, row: usize) {
        let Some((h, old)) = self.hunk_at(row) else { return };
        let Some(b) = self.buf_mut() else { return };
        let n = b.lines.len();
        let end_of = |b: &Buffer, r: usize| Pos::new(r, b.lines[r].text.chars().count());
        let (a, z, text) = if h.now.end < n {
            let t: String = old.iter().map(|l| format!("{l}\n")).collect();
            (Pos::new(h.now.start, 0), Pos::new(h.now.end, 0), t)
        } else if h.now.start > 0 {
            // The change runs to the end of the file: take the newline before it too.
            let t: String = old.iter().map(|l| format!("\n{l}")).collect();
            (end_of(b, h.now.start - 1), end_of(b, n - 1), t)
        } else {
            (Pos::new(0, 0), end_of(b, n - 1), old.join("\n"))
        };
        b.replace_text(a, z, &text);
        self.hunk_card = None;
        self.reveal_cursor();
    }

    /// Stages only the change at gutter row `row`.
    fn stage_hunk(&mut self, row: usize) {
        let Some((h, _)) = self.hunk_at(row) else { return };
        let Some(t) = self.active_tab() else { return };
        let (Some(path), Some(b)) = (t.path(), t.buf()) else { return };
        let Ok(rel) = path.strip_prefix(&self.root) else { return };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let now: Vec<&str> = b.lines.iter().map(|l| &*l.text).collect();
        let r = git::stage_hunk(&self.root, &rel, &now, &h);
        if r.is_ok() {
            self.status = Some("Change staged".into());
        }
        self.git_do(r);
        self.hunk_card = None;
    }

    /// The card a git gutter mark opens: the old lines, Revert and Stage.
    fn hunk_view(&self, row: usize, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let (h, old) = self.hunk_at(row)?;
        let shown = old.len().min(12);
        Some(
            div()
                .id("hunk-card")
                .occlude()
                .w(u(520.))
                .flex()
                .flex_col()
                .rounded(u(R_ROW))
                .bg(rgba(RAISED))
                .border_1()
                .border_color(rgba(LINE))
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .h(u(34.))
                        .px(u(10.))
                        .flex()
                        .items_center()
                        .gap(u(6.))
                        .border_b_1()
                        .border_color(rgba(LINE))
                        .font_family(UI_FONT)
                        .text_size(u(SMALL_SIZE))
                        .text_color(rgba(TEXT_2))
                        .child(div().flex_1().child(match (h.base.len(), h.now.len()) {
                            (0, n) => format!("{n} line{} added", if n == 1 { "" } else { "s" }),
                            (o, 0) => format!("{o} line{} removed", if o == 1 { "" } else { "s" }),
                            (o, _) => format!("Changed; was {o} line{}", if o == 1 { "" } else { "s" }),
                        }))
                        .child(
                            pill_button("hunk-revert", "Revert", true)
                                .h(u(24.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.revert_hunk(row);
                                    cx.notify();
                                })),
                        )
                        .child(
                            pill_button("hunk-stage", "Stage", true)
                                .h(u(24.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.stage_hunk(row);
                                    cx.notify();
                                })),
                        )
                        .child(
                            icon_button("hunk-close", "x").on_click(cx.listener(|this, _, _, cx| {
                                this.hunk_card = None;
                                cx.notify();
                            })),
                        ),
                )
                .when(!old.is_empty(), |d| {
                    d.child(
                        div()
                            .py(u(4.))
                            .bg(rgba(DIFF_DEL))
                            .children(old[..shown].iter().map(|l| {
                                div()
                                    .h(u(code_line()))
                                    .px(u(10.))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .child(l.replace('\t', "    "))
                            }))
                            .when(old.len() > shown, |d| {
                                d.child(
                                    div()
                                        .px(u(10.))
                                        .text_color(rgba(TEXT_3))
                                        .child(format!("… {} more", old.len() - shown)),
                                )
                            }),
                    )
                }),
        )
    }

    /// The branch picker: quick open listing branches.
    fn open_branches(&mut self) {
        if !self.git.repo {
            self.status = Some("This folder is not a git repository".into());
            return;
        }
        self.branch_list = git::branches(&self.root);
        self.popover = Popover::QuickOpen { query: "~".into(), sel: 0 };
    }

    /// Branches matching `q`, and (name, true) to make a new one when no branch has that name.
    fn branch_results(&self, q: &str) -> Vec<(String, bool)> {
        let q = q.trim().replace(' ', "-");
        let lower = q.to_lowercase();
        let mut v: Vec<(String, bool)> = self
            .branch_list
            .iter()
            .filter(|b| b.to_lowercase().contains(&lower))
            .map(|b| (b.clone(), false))
            .collect();
        if !q.is_empty() && !self.branch_list.contains(&q) {
            v.push((q, true));
        }
        v
    }

    fn choose_branch(&mut self, name: &str, create: bool) {
        self.popover = Popover::None;
        match git::switch(&self.root, name, create) {
            Ok(()) => {
                self.status = Some(format!("On branch {name}").into());
                self.branch = git_branch(&self.root);
                self.heads.clear();
                self.marks.clear();
                self.git = git::status(&self.root);
            }
            Err(e) => self.status = Some(e.into()),
        }
    }

    /// One editor pane: the code (or a stand-in for a tab only the focused pane draws).
    fn pane(&self, ti: usize, cx: &mut Context<Self>) -> AnyElement {
        let body = match &self.tabs[ti].doc {
            Doc::File { path, .. } if is_image(path) => div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .p(u(24.))
                .child(img(path.clone()).max_w_full().max_h_full().object_fit(gpui::ObjectFit::Contain))
                .into_any_element(),
            Doc::File { buf, .. } if self.tabs[ti].preview => div()
                .id(("md-preview", ti))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .justify_center()
                .px(u(32.))
                .py(u(24.))
                .child(div().w_full().max_w(u(760.)).font_family(UI_FONT).child(self.agent_prose(usize::MAX - ti, &buf.text(), cx)))
                .into_any_element(),
            Doc::File { .. } => self.ext_custom_body(ti).unwrap_or_else(|| self.code_view(ti, cx)),
            Doc::Diff { .. } => self.diff_view(ti, cx),
            Doc::Extension(e) => self.ext_page(*e, cx),
            Doc::Web { url, .. } if url.starts_with("kiwv:") => self.ext_web_tab(&url["kiwv:".len()..]),
            Doc::Web { id, url } => self.web_view(ti, *id, url.clone(), cx),
            Doc::Settings if self.active == Some(ti) => self.settings_view(cx),
            Doc::Settings => div()
                .id(("pane", ti))
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(rgba(TEXT_3))
                .child("Settings")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.focus_pane(ti);
                        cx.notify();
                    }),
                )
                .into_any_element(),
        };
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(body)
            .into_any_element()
    }

    /// The wrapped screen row showing display byte `d` of file row `row`.
    fn wrap_seg(&self, row: usize, d: usize) -> Option<usize> {
        let w = &self.wrap;
        let mut i = *w.first.get(row).filter(|&&f| f != usize::MAX)?;
        while w.segs.get(i + 1).is_some_and(|s| s.0 == row && s.1 <= d) {
            i += 1;
        }
        Some(i)
    }

    /// Where Up or Down lands when lines wrap: the row above or below on screen, as many
    /// characters in. None leaves it to the buffer (one caret only).
    fn wrap_vertical(&self, down: bool) -> Option<Pos> {
        if !self.wrap_fresh() {
            return None;
        }
        let b = self.active_tab()?.buf()?;
        if !b.extra.is_empty() || b.marked.is_some() {
            return None;
        }
        let l = &b.lines[b.cur.row];
        let d = l.dbyte(b.cur.col);
        let i = self.wrap_seg(b.cur.row, d)?;
        let j = if down { i + 1 } else { i.checked_sub(1)? };
        let &(row, s, e, _, x1) = self.wrap.segs.get(j)?;
        // ponytail: counts characters, not pixels; measure if wide text feels off.
        let n = l.display[self.wrap.segs[i].1..d].chars().count();
        let t = &b.lines[row].display;
        let mut byte = t[s..].char_indices().nth(n).map_or(t.len(), |(k, _)| s + k);
        if x1.is_finite() && byte >= e {
            byte = t[..e].char_indices().last().map_or(s, |(k, _)| k);
        }
        Some(Pos::new(row, b.lines[row].col_at_dbyte(byte)))
    }

    fn reveal_cursor_h(&mut self, window: &Window) {
        if self.wrapping() {
            return; // nothing runs off the side
        }
        let (margin, view) = (self.cw * 4., self.code_view_w());
        let Some(t) = self.active.map(|i| &mut self.tabs[i]) else {
            return;
        };
        let Some(b) = t.buf() else { return };
        let l = &b.lines[b.cur.row];
        let x = caret(window, l).x(l.dbyte(b.cur.col));
        if x < t.hscroll + margin {
            t.hscroll = (x - margin).max(px(0.));
        } else if x > t.hscroll + view - margin {
            t.hscroll = x - view + margin;
        }
    }

    /// The project's logo where KI's mark would go, else KI's.
    fn project_mark(&self, size: f32) -> AnyElement {
        if self.no_folder {
            return ki_mark(18., TEXT_STRONG).into_any_element();
        }
        match &self.logo {
            Logo::Image(p) => img(p.clone()).size(u(size)).object_fit(gpui::ObjectFit::Contain).rounded(u(4.)).into_any_element(),
            Logo::Lang(f) => match file_logo(f) {
                Some(Ok(p)) => img(p).size(u(size * 0.85)).into_any_element(),
                Some(Err((p, tint))) => svg().path(p).size(u(size * 0.85)).text_color(rgba(tint)).into_any_element(),
                None => ki_mark(18., TEXT_STRONG).into_any_element(),
            },
            Logo::Letter(c, tint) => div()
                .size(u(size))
                .flex()
                .items_center()
                .justify_center()
                .rounded(u(5.))
                .bg(rgba((tint & !0xff) | 0x33))
                .text_color(rgba(*tint))
                .text_size(u(size * 0.62))
                .font_weight(FontWeight::BOLD)
                .child(c.to_string())
                .into_any_element(),
        }
    }

    fn root_name(&self) -> String {
        dir_name(&self.root)
    }

    /// The shortcut for `cmd` as a key cap, if it has one.
    fn hint(&self, cmd: Cmd) -> Option<Div> {
        self.keys(cmd).map(kbd)
    }

    /// The first shortcut for a command, written out ("Ctrl Shift E").
    fn keys(&self, cmd: Cmd) -> Option<String> {
        if let Cmd::Ext(i) = cmd {
            let id = &self.exthost.commands.get(i as usize)?.0;
            return self.exthost.keys.iter().rev().find(|k| &k.1 == id).map(|k| keymap::pretty(&k.0));
        }
        self.keymap.get(cmd).first().map(|k| keymap::pretty(k))
    }

    // ---------- saving and unsaved changes ----------

    /// Saves tab `i`, then formats it (and saves again) if Format on save is on.
    fn save_tab(&mut self, i: usize) -> bool {
        if self.ext_custom_save(i) {
            return true;
        }
        let ok = self.write_tab(i);
        if ok
            && self.settings.on(settings::Key::FormatOnSave)
            && let Some(p) = self.tabs[i].path().map(Path::to_path_buf)
        {
            self.format_file(&p, true);
        }
        ok
    }

    /// Changes how the active file is stored (line endings, encoding) and saves it.
    fn resave(&mut self, f: impl FnOnce(&mut Buffer)) {
        let Some(i) = self.active else { return };
        if let Doc::File { buf, .. } = &mut self.tabs[i].doc
            && !buf.readonly
        {
            f(buf);
            self.write_tab(i);
        }
    }

    fn write_tab(&mut self, i: usize) -> bool {
        let Doc::File { path, buf } = &mut self.tabs[i].doc else {
            return true;
        };
        if buf.readonly {
            return true;
        }
        let (trim, newline) = (self.settings.on(settings::Key::TrimWhitespace), self.settings.on(settings::Key::FinalNewline));
        if trim || newline {
            buf.tidy(trim, newline);
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        match std::fs::write(&path, buf.encoded()) {
            Ok(()) => {
                buf.mark_saved();
                let path = path.clone();
                self.status = Some(format!("Saved {name}").into());
                self.lsp_saved(&path);
                self.git = git::status(&self.root);
                // Saved a settings file by hand: use it now.
                if path == settings::Settings::file() || path == settings::Settings::project_file(&self.root) {
                    self.settings = settings::Settings::load();
                    self.settings.load_project(&self.root);
                    self.apply_all_settings();
                    self.ext_settings_changed(vec![]);
                }
                true
            }
            Err(e) => {
                self.status = Some(format!("Could not save {name}: {e}").into());
                false
            }
        }
    }

    /// Runs `then` once unsaved changes in tab `only` (or in every tab) are saved or dropped.
    /// Asks first when there are any; Cancel runs nothing.
    fn guard_unsaved(
        &mut self,
        only: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let dirty: Vec<usize> = (0..self.tabs.len())
            .filter(|&i| only.is_none_or(|o| o == i) && (self.tabs[i].dirty() || self.ext_tab_dirty(i)))
            .collect();
        if dirty.is_empty() {
            return then(self, window, cx);
        }
        let msg = match dirty.as_slice() {
            [i] => format!("Save changes to {}?", self.tabs[*i].title),
            v => format!("Save changes to {} files?", v.len()),
        };
        let _ = window;
        self.ask(msg, Some("Your changes are lost if you don't save them."), vec!["Save", "Don't save", "Cancel"], false, cx, move |this, answer, window, cx| {
            let go = match answer {
                0 => dirty.iter().all(|&i| this.save_tab(i)),
                1 => true,
                _ => false,
            };
            if go {
                then(this, window, cx);
            }
        });
    }

    fn ask(
        &mut self,
        title: String,
        detail: Option<&str>,
        buttons: Vec<&'static str>,
        danger: bool,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Ki, usize, &mut Window, &mut Context<Ki>) + 'static,
    ) {
        self.ctx_menu = None;
        self.confirm = Some(Confirm { title, detail: detail.map(str::to_string), buttons, danger, then: Some(Box::new(then)) });
        cx.notify();
    }

    fn answer(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = self.confirm.take().and_then(|mut c| c.then.take()) {
            f(self, i, window, cx);
        }
        cx.notify();
    }

    /// The open question over a dimmed window; buttons right-aligned, the way out first.
    fn confirm_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.confirm.as_ref()?;
        let last = c.buttons.len() - 1;
        let buttons = c.buttons.iter().enumerate().rev().map(|(i, &label)| {
            let main = i == 0;
            let colour = if c.danger { GIT_DELETED } else { FOCUS };
            div()
                .id(("confirm-btn", i))
                .h(u(32.))
                .px(u(14.))
                .flex()
                .items_center()
                .rounded(u(R_ROW))
                .cursor_pointer()
                .text_size(u(SMALL_SIZE))
                .font_weight(FontWeight::SEMIBOLD)
                .border_1()
                .map(|d| {
                    if main {
                        d.bg(rgba(colour)).border_color(rgba(colour)).text_color(rgba(ON_ACCENT)).hover(|s| s.opacity(0.88))
                    } else {
                        d.bg(rgba(RAISED)).border_color(rgba(LINE_STRONG)).text_color(rgba(TEXT)).hover(|s| s.bg(rgba(SELECT)))
                    }
                })
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| this.answer(i, window, cx)))
        });
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("confirm-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(rgba(SCRIM))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| this.answer(last, window, cx))),
                )
                .child(
                    div()
                        .id("confirm")
                        .occlude()
                        .w(u(420.))
                        .p(u(20.))
                        .flex()
                        .flex_col()
                        .gap(u(8.))
                        .rounded(u(14.))
                        .bg(rgba(OVERLAY))
                        .border_1()
                        .border_color(rgba(LINE_STRONG))
                        .shadow_lg()
                        .font_family(UI_FONT)
                        .child(div().text_size(u(UI_SIZE)).font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_STRONG)).child(c.title.clone()))
                        .children(c.detail.clone().map(|t| div().text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_2)).child(t)))
                        .child(div().pt(u(12.)).flex().justify_end().gap(u(8.)).children(buttons)),
                )
                .into_any_element(),
        )
    }

    fn request_close(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.guard_unsaved(Some(i), window, cx, move |this, _, _| {
            if i < this.tabs.len() {
                this.close(i)
            }
        });
    }

    // ---------- commands ----------

    fn project_items(&self) -> Vec<(Cmd, &'static str, &'static str)> {
        let mut v = vec![(Cmd::Terminal, "terminal", "Open terminal here")];
        if self.root.join("Cargo.toml").exists() {
            v.push((Cmd::CargoRun, "play", "Run cargo run"));
        }
        v.push((Cmd::Reveal, "folder-search", "Reveal in File Explorer"));
        v.push((Cmd::Shortcuts, "keyboard", "Keyboard shortcuts"));
        v.push((Cmd::OpenFolder, "folder-open", "Open another folder…"));
        v
    }

    fn run(&mut self, cmd: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        self.popover = Popover::None;
        match cmd {
            Cmd::Ext(i) => {
                if let Some((id, _)) = self.exthost.commands.get(i as usize).cloned() {
                    self.ext_command(&id);
                }
            }
            Cmd::QuickOpen => self.open_quick_open(""),
            Cmd::Palette => self.open_quick_open(">"),
            Cmd::GoToSymbol => self.open_quick_open("@"),
            Cmd::ProjectSymbol => self.open_quick_open("#"),
            Cmd::Shortcuts => self.open_settings(Some(settings::Cat::Shortcuts)),
            Cmd::Settings => self.open_settings(None),
            Cmd::SettingsJson | Cmd::ProjectSettings => {
                let f = if cmd == Cmd::SettingsJson {
                    settings::Settings::file()
                } else {
                    settings::Settings::project_file(&self.root)
                };
                if !f.exists() {
                    if let Some(d) = f.parent() {
                        let _ = std::fs::create_dir_all(d);
                    }
                    let _ = std::fs::write(&f, "{
}
");
                    self.tree_refresh();
                }
                self.open(f);
            }
            Cmd::ToggleSidebar => self.show_sidebar = !self.show_sidebar,
            Cmd::SwitchBranch => self.open_branches(),
            Cmd::CheckUpdates => {
                self.update_loud = true;
                self.update_rx = Some(Self::check_updates());
                self.status = Some("Looking for a newer KI…".into());
            }
            Cmd::StartDebug => self.start_debug(),
            Cmd::StopDebug => {
                if let Some(s) = &mut self.debug {
                    s.stop();
                }
                self.debug_start = None;
            }
            Cmd::PauseDebug => {
                if let Some(s) = &mut self.debug {
                    s.pause();
                }
            }
            Cmd::StepOver | Cmd::StepInto | Cmd::StepOut => {
                if let Some(s) = &mut self.debug {
                    s.step(match cmd {
                        Cmd::StepOver => "next",
                        Cmd::StepInto => "stepIn",
                        _ => "stepOut",
                    });
                }
            }
            Cmd::ToggleBreakpoint => {
                if let Some(r) = self.active_tab().and_then(|t| t.buf()).map(|b| b.cur.row) {
                    self.toggle_breakpoint(r);
                }
            }
            Cmd::ShowDebug => self.show_panel(Panel::Debug),
            Cmd::SplitEditor => self.split_right(None),
            Cmd::SingleEditor => {
                self.panes.clear();
                self.focus_at = 0;
            }
            Cmd::ToggleWordWrap => {
                let on = self.wrapping();
                self.change_setting(settings::Key::WordWrap, if on { 0. } else { 1. });
                self.reveal_cursor();
            }
            Cmd::ToggleAgent => {
                self.show_agent = !self.show_agent;
                self.field = self.show_agent.then_some(Field::Agent);
            }
            Cmd::Save => {
                if let Some(i) = self.active {
                    self.save_tab(i);
                }
            }
            Cmd::CloseTab => {
                if let Some(i) = self.active {
                    self.request_close(i, window, cx);
                }
            }
            Cmd::ZoomIn => self.change_setting(settings::Key::Zoom, (zoom() + 10) as f32),
            Cmd::ZoomOut => self.change_setting(settings::Key::Zoom, zoom() as f32 - 10.),
            Cmd::ZoomReset => self.change_setting(settings::Key::Zoom, 100.),
            Cmd::Terminal => self.toggle_terminal(cx),
            Cmd::NewTerminal => self.term_new(cx),
            Cmd::Find => self.open_find(false),
            Cmd::Replace => self.open_find(true),
            Cmd::FindNext => {
                self.find = true;
                self.find_step(1, false);
            }
            Cmd::FindPrev => {
                self.find = true;
                self.find_step(-1, false);
            }
            Cmd::NextTerminal | Cmd::PrevTerminal if self.term_tabs.len() > 1 => {
                let n = self.term_tabs.len();
                let step = if cmd == Cmd::NextTerminal { 1 } else { n - 1 };
                self.term_switch((self.term_ix + step) % n);
            }
            Cmd::NextTerminal | Cmd::PrevTerminal => {}
            Cmd::NextTab | Cmd::PrevTab => {
                if let Some(a) = self.active {
                    let g = self.tabs[a].group;
                    let v: Vec<usize> = (0..self.tabs.len()).filter(|&i| self.tabs[i].group == g).collect();
                    let p = v.iter().position(|&i| i == a).unwrap_or(0) as isize;
                    let d = if cmd == Cmd::NextTab { 1 } else { -1 };
                    self.show_tab(v[(p + d).rem_euclid(v.len() as isize) as usize]);
                }
            }
            Cmd::CloseTerminal => self.term_close(self.term_ix, cx),
            Cmd::SplitTerminal => {
                if self.term_split {
                    self.term_split = false;
                } else {
                    if self.term_tabs.len() < 2 {
                        self.term_new(cx);
                    }
                    self.term_split = true;
                    self.show_term = true;
                    self.term_focus = true;
                }
            }
            Cmd::ExternalTerminal => open_terminal(&self.root, None),
            Cmd::CargoRun => self.term_run("cargo run", cx),
            Cmd::Reveal => {
                spawn_free(Command::new(file_manager()).arg(&self.root));
            }
            Cmd::AddFolder => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: true,
                    prompt: Some("Add to workspace".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = rx.await {
                        let _ = this.update(cx, |this, cx| {
                            for p in paths {
                                this.add_folder(p);
                            }
                            this.show_sidebar = true;
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Cmd::OpenFolder => self.guard_unsaved(None, window, cx, |_, _, cx| {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Open folder".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(mut paths))) = rx.await
                        && let Some(p) = paths.pop()
                    {
                        let _ = this.update(cx, |this, cx| {
                            this.set_root(p);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }),
            Cmd::Copy | Cmd::Cut => {
                if let Some(b) = self.buf_mut() {
                    cx.write_to_clipboard(ClipboardItem::new_string(b.copy_text()));
                    if cmd == Cmd::Cut {
                        b.each(Buffer::cut);
                    }
                }
            }
            Cmd::Paste => {
                let text = cx.read_from_clipboard().and_then(|c| c.text());
                if let (Some(b), Some(t)) = (self.buf_mut(), text) {
                    b.paste_multi(&t);
                }
            }
            Cmd::Undo => self.buf_mut().map_or((), Buffer::undo),
            Cmd::Redo => self.buf_mut().map_or((), Buffer::redo),
            Cmd::SelectAll => self.buf_mut().map_or((), Buffer::select_all),
            Cmd::Quit => {
                self.guard_unsaved(None, window, cx, |_, window, _| window.remove_window())
            }
            Cmd::ShowFiles => self.show_panel(Panel::Files),
            Cmd::ShowSearch => self.show_panel(Panel::Search),
            Cmd::ShowGit => self.show_panel(Panel::Git),
            Cmd::ShowExtensions => self.show_panel(Panel::Extensions),
            Cmd::Browser => self.open_browser(),
            Cmd::GoToDefinition => self.go_to_definition(),
            Cmd::GoToImplementation => self.go_to_many("textDocument/implementation", "implementation"),
            Cmd::GoToTypeDefinition => self.go_to_many("textDocument/typeDefinition", "type definition"),
            Cmd::ShowCallers => self.show_callers(),
            Cmd::UserSnippets => {
                let lang = self.active_tab().and_then(Tab::path).map(servers::language_id).filter(|l| !l.is_empty());
                let file = snippets::dir().join(lang.map_or("global.code-snippets".to_string(), |l| format!("{l}.json")));
                if !file.is_file() {
                    let _ = std::fs::create_dir_all(snippets::dir());
                    let _ = std::fs::write(&file, snippets::TEMPLATE);
                }
                self.open(file);
            }
            Cmd::RunTest => {
                let here = self.active_tab().and_then(|t| Some((t.path()?.strip_prefix(&self.root).ok()?.to_string_lossy().replace('\\', "/"), t.buf()?)));
                let case = here.and_then(|(rel, b)| testing::cases_in(&rel, &b.text()).into_iter().rev().find(|c| c.row <= b.cur.row));
                match case {
                    Some(c) => self.term_run(&testing::command(&self.root, &c), cx),
                    None => self.status = Some("No test at the cursor".into()),
                }
            }
            Cmd::FindReferences => self.find_references(),
            Cmd::MarkdownPreview => {
                if let Some(i) = self.active.filter(|&i| self.tabs[i].path().is_some_and(is_markdown)) {
                    self.tabs[i].preview = !self.tabs[i].preview;
                }
            }
            Cmd::FileHistory => {
                if let Some(p) = self.active_tab().and_then(Tab::path).and_then(|p| p.strip_prefix(&self.root).ok()) {
                    self.history_file = Some(p.to_string_lossy().replace('\\', "/"));
                    self.show_panel(Panel::History);
                }
            }
            Cmd::SignatureHelp => self.request_signature(),
            Cmd::QuickFix => self.request_actions(),
            Cmd::AddNextOccurrence
            | Cmd::SelectAllOccurrences
            | Cmd::CaretAbove
            | Cmd::CaretBelow => {
                if let Some(b) = self.buf_mut() {
                    match cmd {
                        Cmd::AddNextOccurrence => b.add_next_occurrence(),
                        Cmd::SelectAllOccurrences => b.select_all_occurrences(),
                        Cmd::CaretAbove => b.add_caret_vertical(false),
                        _ => b.add_caret_vertical(true),
                    }
                }
                self.reveal_cursor();
            }
            Cmd::Fold | Cmd::Unfold | Cmd::FoldAll | Cmd::UnfoldAll => {
                if let Some(b) = self.buf_mut() {
                    let row = b.cur.row;
                    match cmd {
                        Cmd::Fold => drop(b.fold(row)),
                        Cmd::Unfold => drop(b.unfold(row)),
                        Cmd::FoldAll => b.fold_all(),
                        _ => b.folds.clear(),
                    }
                }
                self.reveal_cursor();
            }
            Cmd::Format => {
                if let Some(p) = self.active_tab().and_then(Tab::path).map(Path::to_path_buf)
                    && !self.format_file(&p, false)
                {
                    self.no_server();
                }
            }
            Cmd::Problems => self.show_panel(Panel::Problems),
            Cmd::Complete => self.request_completion(),
            Cmd::Rename => self.start_rename(),
            Cmd::NewFile => {
                let rx = cx.prompt_for_new_path(&self.root, Some("untitled.txt"));
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(p))) = rx.await {
                        let _ = this.update(cx, |this, cx| {
                            if !p.exists() {
                                let _ = std::fs::write(&p, "");
                            }
                            this.tree_refresh();
                            this.open(p);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Cmd::OpenFile => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: Some("Open".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = rx.await {
                        let _ = this.update(cx, |this, cx| {
                            for p in paths {
                                this.open(p);
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Cmd::NewWindow => {
                if let Ok(exe) = std::env::current_exe() {
                    spawn_free(Command::new(exe).arg(EMPTY));
                }
            }
            Cmd::OpenRecent => self.popover = Popover::Project { sel: 0 },
            Cmd::SaveAs => {
                if let Some(t) = self.active_tab()
                    && let (Some(p), Some(b)) = (t.path(), t.buf())
                {
                    let text = b.text();
                    let dir = p.parent().unwrap_or(&self.root).to_path_buf();
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
                    let rx = cx.prompt_for_new_path(&dir, name.as_deref());
                    cx.spawn(async move |this, cx| {
                        if let Ok(Ok(Some(p))) = rx.await {
                            let _ = this.update(cx, |this, cx| {
                                match std::fs::write(&p, text) {
                                    Ok(()) => {
                                        this.tree_refresh();
                                        this.open(p);
                                    }
                                    Err(e) => this.status = Some(format!("Could not save: {e}").into()),
                                }
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                }
            }
            Cmd::SaveAll => {
                for i in 0..self.tabs.len() {
                    if self.tabs[i].dirty() || self.ext_tab_dirty(i) {
                        self.save_tab(i);
                    }
                }
            }
            Cmd::ReopenWith => {
                if let Some(v) = self.ext_reopen_choices() {
                    self.open_pick(remote::Pick::OpenWith, v);
                }
            }
            Cmd::RevertFile => {
                if let Some(i) = self.active
                    && let Doc::File { path, buf } = &mut self.tabs[i].doc
                    && let Ok(text) = std::fs::read_to_string(&*path)
                {
                    buf.reload_from(&text);
                    buf.mark_saved();
                }
            }
            Cmd::CloseAll => self.guard_unsaved(None, window, cx, |this, _, _| {
                while !this.tabs.is_empty() {
                    this.close(this.tabs.len() - 1);
                }
            }),
            Cmd::ToggleComment => {
                let token = self.active_tab().and_then(|t| comment_token(&t.title));
                if let (Some(tok), Some(b)) = (token, self.buf_mut()) {
                    b.toggle_comment(tok);
                }
            }
            Cmd::ReopenClosed => {
                if let Some((p, pos)) = self.closed.pop() {
                    self.go_to(p, pos);
                }
            }
            Cmd::NavBack => self.nav(true),
            Cmd::NavForward => self.nav(false),
            Cmd::CopilotSignIn => self.copilot_sign_in(),
            Cmd::CopilotSignOut => self.copilot_sign_out(),
            Cmd::CopilotToggle => self.copilot_toggle(),
            Cmd::AiEdit => self.ai_edit_open(),
            Cmd::DeleteLine => {
                if let Some(b) = self.buf_mut() {
                    b.delete_lines();
                }
            }
            Cmd::MoveLineUp | Cmd::MoveLineDown | Cmd::CopyLineUp | Cmd::CopyLineDown => {
                if let Some(b) = self.buf_mut() {
                    let down = matches!(cmd, Cmd::MoveLineDown | Cmd::CopyLineDown);
                    b.move_lines(down, matches!(cmd, Cmd::CopyLineUp | Cmd::CopyLineDown));
                }
                self.reveal_cursor();
            }
            Cmd::Duplicate => {
                if let Some(b) = self.buf_mut() {
                    b.duplicate();
                }
                self.reveal_cursor();
            }
            Cmd::GoToLine => self.open_quick_open(":"),
            Cmd::NextProblem | Cmd::PrevProblem => self.jump_problem(cmd == Cmd::NextProblem),
            Cmd::SaveWorkspace => {
                let json = workspace_json(&self.roots().cloned().collect::<Vec<_>>());
                let name = format!("{}.code-workspace", self.root_name());
                let rx = cx.prompt_for_new_path(&self.root, Some(&name));
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(p))) = rx.await {
                        let _ = this.update(cx, |this, cx| {
                            this.status = Some(match std::fs::write(&p, json) {
                                Ok(()) => format!("Saved workspace to {}", p.display()).into(),
                                Err(e) => format!("Could not save the workspace: {e}").into(),
                            });
                            this.tree_refresh();
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Cmd::OpenWorkspace => self.guard_unsaved(None, window, cx, |_, _, cx| {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Open workspace".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(mut paths))) = rx.await
                        && let Some(p) = paths.pop()
                    {
                        let _ = this.update(cx, |this, cx| {
                            this.open_workspace(&p);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }),
            Cmd::RemoteWsl => {
                let items: Vec<(String, String)> =
                    remote::distros().into_iter().map(|d| (d, "Open its home folder".into())).collect();
                if items.is_empty() {
                    self.status = Some("No WSL distribution found. Install one with: wsl --install".into());
                } else {
                    self.open_pick(remote::Pick::Wsl, items);
                }
            }
            Cmd::RemoteClone => self.open_pick(remote::Pick::Clone, vec![]),
            Cmd::RemoteSsh => {
                let what = if remote::sshfs_installed() { "Open its files and a terminal" } else { "Open a terminal on it" };
                let items = remote::ssh_hosts().into_iter().map(|h| (h, what.to_string())).collect();
                self.open_pick(remote::Pick::Ssh, items);
            }
            Cmd::RemoteCodespace => {
                self.status = Some("Looking for your codespaces…".into());
                let task = cx.background_executor().spawn(async { remote::codespaces() });
                cx.spawn(async move |this, cx| {
                    let r = task.await;
                    let _ = this.update(cx, |this, cx| {
                        match r {
                            Ok(v) if v.is_empty() => this.status = Some("You have no codespaces. Make one on github.com/codespaces".into()),
                            Ok(v) => {
                                this.status = None;
                                this.open_pick(remote::Pick::Codespace, v);
                            }
                            Err(e) => this.status = Some(e.into()),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Cmd::RemoteContainer => {
                if remote::container_of(&self.root).is_some() {
                    // In the container already: the same command reopens it here.
                    self.guard_unsaved(None, window, cx, |this, _, _| {
                        remote::set_container(None);
                        remote::remember_container(&this.root, false);
                        let root = this.root.clone();
                        this.set_root(root);
                        this.status = Some("Reopened the folder on this computer".into());
                    });
                } else if remote::devcontainer(&self.root).is_none() {
                    self.status = Some("This project has no .devcontainer/devcontainer.json".into());
                } else if !remote::has_cli("devcontainer") {
                    self.status = Some("Needs Docker and the Dev Containers CLI: npm install -g @devcontainers/cli".into());
                } else {
                    self.guard_unsaved(None, window, cx, |this, _, cx| this.container_open(cx));
                }
            }
            Cmd::About => {
                self.status = Some(format!("KI {} · a Rust code editor", env!("CARGO_PKG_VERSION")).into())
            }
        }
        if matches!(cmd, Cmd::Cut | Cmd::Paste | Cmd::Undo | Cmd::Redo) {
            self.status = None;
            self.reveal_cursor();
        }
    }

    // ---------- popovers ----------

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

    /// Whether a command can do anything right now (menus grey out the rest).
    fn enabled(&self, cmd: Cmd) -> bool {
        let file = self.active_tab().is_some_and(|t| t.buf().is_some());
        match cmd {
            Cmd::CargoRun => self.root.join("Cargo.toml").exists(),
            Cmd::CloseTab => self.active.is_some(),
            Cmd::CloseTerminal => self.show_term,
            Cmd::Find | Cmd::Replace | Cmd::FindNext | Cmd::FindPrev => file,
            Cmd::FileHistory => self.git.repo && self.active_tab().and_then(Tab::path).is_some(),
            Cmd::MarkdownPreview => self.active_tab().and_then(Tab::path).is_some_and(is_markdown),
            Cmd::GoToDefinition
            | Cmd::GoToImplementation
            | Cmd::GoToTypeDefinition
            | Cmd::ShowCallers
            | Cmd::FindReferences
            | Cmd::Format
            | Cmd::GoToSymbol
            | Cmd::ProjectSymbol
            | Cmd::SignatureHelp
            | Cmd::QuickFix
            | Cmd::AddNextOccurrence
            | Cmd::SelectAllOccurrences
            | Cmd::CaretAbove
            | Cmd::CaretBelow
            | Cmd::Fold
            | Cmd::Unfold
            | Cmd::FoldAll
            | Cmd::UnfoldAll
            | Cmd::Complete
            | Cmd::AiEdit
            | Cmd::Rename => file,
            Cmd::Save
            | Cmd::Undo
            | Cmd::Redo
            | Cmd::Cut
            | Cmd::Copy
            | Cmd::Paste
            | Cmd::SelectAll => file,
            Cmd::ReopenWith => self.ext_reopen_choices().is_some_and(|v| v.len() > 1),
            Cmd::SaveAs
            | Cmd::RevertFile
            | Cmd::MoveLineUp
            | Cmd::DeleteLine
            | Cmd::MoveLineDown
            | Cmd::CopyLineUp
            | Cmd::CopyLineDown
            | Cmd::Duplicate
            | Cmd::GoToLine => file,
            Cmd::ToggleComment => {
                file && self.active_tab().is_some_and(|t| comment_token(&t.title).is_some())
            }
            Cmd::SaveAll => self.tabs.iter().any(Tab::dirty),
            Cmd::CloseAll => !self.tabs.is_empty(),
            Cmd::NextProblem | Cmd::PrevProblem => {
                self.intel.diags.values().any(|(_, d)| d.iter().flatten().any(|d| d.severity <= 2))
            }
            Cmd::SingleEditor => !self.panes.is_empty(),
            Cmd::SaveWorkspace => !self.no_folder,
            _ => true,
        }
    }

    /// Next enabled item of a menu from `from`, stepping by `dir` (+1 or -1) and wrapping.
    fn menu_step(&self, menu: usize, from: usize, dir: isize) -> usize {
        let items = MENUS[menu].1;
        let n = items.len() as isize;
        let mut i = from as isize;
        for _ in 0..n {
            i = (i + dir).rem_euclid(n);
            if items[i as usize].is_some_and(|c| self.enabled(c)) {
                return i as usize;
            }
        }
        from
    }

    /// F8 / Shift+F8: the next (or previous) error or warning after the cursor,
    /// in the open file first, then across files.
    fn jump_problem(&mut self, next: bool) {
        let mut all: Vec<(PathBuf, (usize, usize))> = self
            .intel
            .diags
            .values()
            .flat_map(|(p, d)| {
                d.iter().flatten().filter(|d| d.severity <= 2).map(move |d| (p.clone(), d.start))
            })
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        all.dedup();
        if all.is_empty() {
            return;
        }
        let here = self.active_tab().and_then(|t| {
            let p = t.path()?.to_path_buf();
            let b = t.buf()?;
            let c16 = b.lines[b.cur.row].text.chars().take(b.cur.col).map(char::len_utf16).sum();
            Some((p, (b.cur.row, c16)))
        });
        let at = here.as_ref().and_then(|(p, pos)| {
            let key = |x: &(PathBuf, (usize, usize))| lsp::same_file(&x.0, p).then_some(x.1);
            if next {
                all.iter().position(|x| key(x).is_some_and(|q| q > *pos))
            } else {
                all.iter().rposition(|x| key(x).is_some_and(|q| q < *pos))
            }
        });
        let i = at.unwrap_or(if next { 0 } else { all.len() - 1 });
        let (p, (line, c16)) = all[i].clone();
        self.goto16(p, line, c16);
    }

    fn open_menu(&mut self, menu: usize) {
        let first = self.menu_step(menu, MENUS[menu].1.len() - 1, 1);
        self.popover = Popover::Menu {
            menu,
            sel: Some(first),
        };
    }

    // ---------- find and replace in the open file ----------

    fn open_find(&mut self, replace: bool) {
        if let Some(b) = self.active_tab().and_then(|t| t.buf())
            && let Some((a, z)) = b.sel()
            && a.row == z.row
        {
            self.find_query = b.copy_text();
        }
        self.find = true;
        if replace {
            self.find_replace = true;
        }
        self.field = Some(if replace && !self.find_query.is_empty() {
            Field::Replace
        } else {
            Field::Find
        });
    }

    fn close_find(&mut self) {
        self.find = false;
        if matches!(self.field, Some(Field::Find | Field::Replace)) {
            self.field = None;
        }
    }

    fn find_matches(&self) -> Vec<(Pos, Pos)> {
        match self.active_tab().and_then(|t| t.buf()) {
            Some(b) if self.find => self.find_re().map_or(vec![], |re| b.find_re(&re)),
            _ => vec![],
        }
    }

    /// The match that is selected now, if any.
    fn find_current(&self, m: &[(Pos, Pos)]) -> Option<usize> {
        let sel = self.active_tab()?.buf()?.sel()?;
        m.iter().position(|&r| r == sel)
    }

    /// Selects the next match after the cursor (`dir` 1), or the one before (-1).
    /// `here` also accepts a match that starts right at the cursor.
    fn find_step(&mut self, dir: isize, here: bool) {
        let m = self.find_matches();
        let cur = self.find_current(&m);
        let Some(b) = self.buf_mut() else { return };
        if m.is_empty() {
            return;
        }
        let at = b.sel().map_or(b.cur, |(a, _)| a);
        let i = if dir > 0 {
            m.iter()
                .position(|&(a, _)| {
                    if here && cur.is_none() {
                        a >= at
                    } else {
                        a > at
                    }
                })
                .unwrap_or(0)
        } else {
            m.iter().rposition(|&(a, _)| a < at).unwrap_or(m.len() - 1)
        };
        b.select(m[i].0, m[i].1);
        self.reveal_cursor();
    }

    fn replace_one(&mut self) {
        let m = self.find_matches();
        if self.find_current(&m).is_some() {
            let with = self.find_with.clone();
            if let Some(b) = self.buf_mut() {
                b.replace_selection(&with);
            }
        }
        self.find_step(1, true);
    }

    fn replace_all(&mut self) {
        let (re, with, expand) = (self.find_re(), self.find_with.clone(), self.find_regex);
        let Some(re) = re else { return };
        let n = self.buf_mut().map_or(0, |b| b.replace_all(&re, &with, expand));
        self.status = Some(match n {
            0 => "Nothing to replace".into(),
            1 => "Replaced 1 match".into(),
            n => format!("Replaced {n} matches").into(),
        });
    }

    /// A text box's text changed.
    fn field_changed(&mut self, f: Field) {
        if f == Field::Find {
            self.find_step(1, true);
        }
        if f == Field::Agent {
            self.agent_at();
        }
        self.search_due |= matches!(f, Field::Search | Field::SearchInc | Field::SearchExc);
    }

    fn search_re(&self) -> Option<regex::Regex> {
        editor::pattern(&self.query, self.search_case, self.search_word, self.search_regex)
    }

    fn find_re(&self) -> Option<regex::Regex> {
        editor::pattern(&self.find_query, self.find_case, self.find_word, self.find_regex)
    }

    /// Replaces every match in the files the search found, after asking; files open
    /// with unsaved changes are changed in their tab instead (unsaved).
    fn replace_in_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(re), Some((hits, _))) = (self.search_re(), &self.hits) else { return };
        let files: Vec<String> = hits.iter().map(|h| h.0.clone()).collect();
        let n: usize = hits.iter().flat_map(|h| &h.1).map(|l| l.1.len()).sum();
        if n == 0 || self.hits_note.is_some() {
            return; // nothing, or the list is references, not a search
        }
        let msg = format!("Replace {n} match{} in {} file{} with \"{}\"?", if n == 1 { "" } else { "es" }, files.len(), if files.len() == 1 { "" } else { "s" }, self.search_with);
        let _ = window;
        let (with, expand) = (self.search_with.clone(), self.search_regex);
        self.ask(msg, Some("Files open with unsaved changes are changed in their tab."), vec!["Replace", "Cancel"], false, cx, move |this, answer, _, _| {
            if answer != 0 {
                return;
            }
            {
                let mut done = 0;
                for rel in &files {
                    let path = this.root.join(rel);
                    let open = this.tabs.iter_mut().find(|t| t.path() == Some(path.as_path())).and_then(|t| match &mut t.doc { Doc::File { buf, .. } => Some(buf), _ => None }).filter(|b| b.dirty());
                    if let Some(b) = open {
                        done += b.replace_all(&re, &with, expand);
                    } else if let Ok(text) = std::fs::read_to_string(&path) {
                        let (new, k) = editor::replace_lines(&text, &re, &with, expand);
                        if k > 0 && std::fs::write(&path, new).is_ok() {
                            done += k;
                        }
                    }
                }
                this.status = Some(format!("Replaced {done} match{}", if done == 1 { "" } else { "es" }).into());
                this.search_due = true;
            }
        });
    }

    /// Searches the project for what is in the search box, once typing rests.
    fn start_search(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.search_due) {
            return;
        }
        if self.query.trim().is_empty() {
            (self.hits, self.hits_note, self.search_task) = (None, None, None);
            return;
        }
        self.search_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            let Ok((root, files, re, inc, exc)) = this.update(cx, |this, _| {
                if this.files.is_empty() {
                    this.files = this.walk_all();
                }
                let re = this.search_re();
                (this.root.clone(), this.files.clone(), re, globs(&this.search_inc), globs(&this.search_exc))
            }) else {
                return;
            };
            let Some(re) = re else {
                let _ = this.update(cx, |this, cx| {
                    (this.hits, this.hits_note) = (None, Some("Not a valid regular expression".into()));
                    cx.notify();
                });
                return;
            };
            let hits = cx.background_executor().spawn(async move { search_files(&root, &files, &re, &inc, &exc) }).await;
            let _ = this.update(cx, |this, cx| {
                (this.hits, this.hits_note) = (Some(hits), None);
                cx.notify();
            });
        }));
    }

    /// The find bar, floating at the top right of the code.
    fn find_bar(&self, cx: &mut Context<Self>) -> Div {
        let m = self.find_matches();
        let count = match (m.len(), self.find_current(&m)) {
            (0, _) if self.find_query.is_empty() => String::new(),
            (0, _) => "No results".into(),
            (n, Some(i)) => format!("{} of {n}", i + 1),
            (n, None) => format!("{n} found"),
        };
        let none = !self.find_query.is_empty() && m.is_empty();
        let small =
            |id: &'static str, ic: &'static str, label: &'static str, keys: Option<String>| {
                icon_button(id, ic).size(u(26.)).tooltip(tip(label, keys))
            };
        let text_btn = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .h(u(26.))
                .px(u(8.))
                .flex()
                .flex_none()
                .items_center()
                .rounded(u(6.))
                .cursor_pointer()
                .text_size(u(SMALL_SIZE))
                .text_color(rgba(TEXT_2))
                .hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT_STRONG)))
                .child(label)
        };
        div()
            .absolute()
            .top(u(8.))
            .right(u(16.))
            .flex()
            .flex_col()
            .gap(u(6.))
            .p(u(6.))
            .rounded(u(10.))
            .bg(rgba(OVERLAY))
            .border_1()
            .border_color(rgba(LINE_STRONG))
            .shadow_lg()
            .font_family(UI_FONT)
            .text_size(u(UI_SIZE))
            // clicks inside stay here instead of moving the cursor in the code
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(4.))
                    .child(
                        small(
                            "find-toggle",
                            if self.find_replace {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            "Toggle replace",
                            self.keys(Cmd::Replace),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.find_replace = !this.find_replace;
                            cx.notify();
                        })),
                    )
                    .child(
                        self.text_field("find-box", Field::Find, "Find", cx)
                            .w(u(FIND_BOX_W))
                            .flex_none()
                            .h(u(30.))
                            .when(none, |d| d.border_color(rgba(GIT_DELETED))),
                    )
                    .child(
                        div()
                            .w(u(72.))
                            .flex_none()
                            .text_size(u(TINY_SIZE))
                            .text_color(rgba(if none { GIT_DELETED } else { TEXT_2 }))
                            .child(count),
                    )
                    .child(
                        small("find-case", "case-sensitive", "Match case", None)
                            .when(self.find_case, |d| d.bg(rgba(SELECT)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.find_case = !this.find_case;
                                cx.notify();
                            })),
                    )
                    .child(
                        small("find-word", "whole-word", "Match whole word", None)
                            .when(self.find_word, |d| d.bg(rgba(SELECT)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.find_word = !this.find_word;
                                cx.notify();
                            })),
                    )
                    .child(
                        small("find-regex", "regex", "Use regular expression", None)
                            .when(self.find_regex, |d| d.bg(rgba(SELECT)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.find_regex = !this.find_regex;
                                cx.notify();
                            })),
                    )
                    .child(
                        small(
                            "find-prev",
                            "arrow-up",
                            "Previous match",
                            self.keys(Cmd::FindPrev),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.find_step(-1, false);
                            cx.notify();
                        })),
                    )
                    .child(
                        small(
                            "find-next",
                            "arrow-down",
                            "Next match",
                            self.keys(Cmd::FindNext),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.find_step(1, false);
                            cx.notify();
                        })),
                    )
                    .child(
                        small("find-close", "x", "Close", Some("Esc".into())).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.close_find();
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .when(self.find_replace, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(u(4.))
                        .pl(u(30.))
                        .child(
                            self.text_field("replace-box", Field::Replace, "Replace", cx)
                                .w(u(FIND_BOX_W))
                                .flex_none()
                                .h(u(30.)),
                        )
                        .child(text_btn("replace-one", "Replace").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.replace_one();
                                cx.notify();
                            },
                        )))
                        .child(text_btn("replace-all", "All").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.replace_all();
                                cx.notify();
                            },
                        ))),
                )
            })
    }

    // ---------- terminal ----------

    fn term_active(&self) -> bool {
        self.show_term && self.term_focus
    }

    /// Starts the shell if needed, and a loop that takes in its output.
    fn ensure_shell(&mut self, cx: &mut Context<Self>) {
        if self.shell.is_some() {
            return;
        }
        let kind = self
            .next_shell
            .take()
            .unwrap_or_else(|| self.default_shell());
        match terminal::Shell::spawn(&self.root, 100, 20, kind) {
            Ok(s) => {
                self.shell = Some(s);
                self.shell_err = None;
            }
            Err(e) => {
                self.shell_err = Some(e);
                return;
            }
        }
        if std::mem::replace(&mut self.term_loop, true) {
            return;
        }
        // ponytail: polls 60 times a second while a shell lives; a channel wake-up would idle better.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    let mut changed = false;
                    let shown = this.shell.as_mut().map(|s| (s, &this.term_scroll));
                    let parked = this
                        .term_tabs
                        .iter_mut()
                        .filter_map(|t| Some((t.shell.as_mut()?, &t.scroll)));
                    let mut any = false;
                    for (s, scroll) in shown.into_iter().chain(parked) {
                        any = true;
                        if s.pump() {
                            let rows = s.screen.rows();
                            if rows > 0 {
                                scroll.scroll_to_item(rows - 1, ScrollStrategy::Bottom);
                            }
                            changed = true;
                        }
                    }
                    if changed {
                        cx.notify();
                    }
                    this.term_loop = any;
                    any
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Puts the showing tab's state away, leaving the fields empty.
    fn term_park(&mut self) -> TermTab {
        TermTab {
            shell: self.shell.take(),
            err: self.shell_err.take(),
            input: std::mem::take(&mut self.term_input),
            cur: std::mem::take(&mut self.term_cur),
            hist_ix: self.hist_ix.take(),
            scroll: std::mem::replace(&mut self.term_scroll, UniformListScrollHandle::new()),
            pick: self.term_pick.take(),
        }
    }

    fn term_unpark(&mut self, t: TermTab) {
        self.shell = t.shell;
        self.shell_err = t.err;
        self.term_input = t.input;
        self.term_cur = t.cur;
        self.hist_ix = t.hist_ix;
        self.term_scroll = t.scroll;
        self.term_pick = t.pick;
    }

    /// The terminal shown beside the one typed in, when split.
    fn term_partner(&self) -> Option<usize> {
        let n = self.term_tabs.len();
        (self.term_split && n >= 2).then(|| (self.term_ix + n - 1) % n)
    }

    /// The other terminal of a split: its last lines, live; a click types in it.
    fn term_peek(&self, k: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let rows: Vec<AnyElement> = self.term_tabs.get(k).and_then(|t| t.shell.as_ref()).map_or(vec![], |sh| {
            let n = sh.screen.rows();
            // Up to the last line with something on it.
            let end = (n.saturating_sub(200)..n).rev().find(|&r| !sh.screen.row(r).0.trim().is_empty()).map_or(0, |r| r + 1);
            let fit = ((self.term_h - 90.) / term_line()).max(1.) as usize;
            (end.saturating_sub(fit)..end)
                .map(|abs| {
                    let (text, runs) = sh.screen.row(abs);
                    let runs: Vec<TextRun> = runs
                        .into_iter()
                        .map(|(r, fg, bg, bold)| TextRun {
                            len: r.len(),
                            font: Font { weight: if bold { FontWeight::BOLD } else { FontWeight::NORMAL }, ..font(term_font()) },
                            color: rgba(fg).into(),
                            background_color: bg.map(|b| rgba(b).into()),
                            underline: None,
                            strikethrough: None,
                        })
                        .collect();
                    div().h(u(term_line())).flex().items_center().whitespace_nowrap().child(StyledText::new(text).with_runs(runs)).into_any_element()
                })
                .collect()
        });
        div()
            .id("term-peek")
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .pt(u(4.))
            .px(u(12.))
            .flex()
            .flex_col()
            .justify_end()
            .border_l_1()
            .border_color(rgba(LINE))
            .font_family(term_font())
            .text_size(u(term_size()))
            .cursor_pointer()
            .children(rows)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.term_switch(k);
                    this.term_focus = true;
                    cx.notify();
                }),
            )
    }

    fn term_switch(&mut self, i: usize) {
        if i == self.term_ix || i >= self.term_tabs.len() {
            return;
        }
        self.term_tabs[self.term_ix] = self.term_park();
        let t = std::mem::take(&mut self.term_tabs[i]);
        self.term_unpark(t);
        self.term_ix = i;
        self.show_term = true;
        self.term_focus = true;
    }

    /// The shell picked in Settings.
    fn default_shell(&self) -> terminal::Kind {
        if remote::wsl_distro(&self.root).is_some() && self.shells.contains(&terminal::Kind::Wsl) {
            return terminal::Kind::Wsl;
        }
        let i = self.settings.get(settings::Key::Shell) as usize;
        let want = terminal::KINDS.get(i).map_or(terminal::Kind::Pwsh, |k| k.0);
        // Not installed: the first shell that is, as the menu shows it.
        if self.shells.contains(&want) {
            want
        } else {
            self.shells.first().copied().unwrap_or(want)
        }
    }

    /// A new terminal tab running `kind`.
    fn term_new_kind(&mut self, kind: terminal::Kind, cx: &mut Context<Self>) {
        self.term_menu = false;
        self.next_shell = Some(kind);
        self.term_new(cx);
    }

    fn term_new(&mut self, cx: &mut Context<Self>) {
        // No shell yet (or it failed to start): use the tab that is there.
        if self.shell.is_some() {
            self.term_tabs.push(TermTab::default());
            self.term_switch(self.term_tabs.len() - 1);
        }
        self.show_term = true;
        self.term_focus = true;
        self.field = None;
        self.ensure_shell(cx);
    }

    /// Closes tab `i` and stops its shell. The last tab closes the panel too.
    fn term_close(&mut self, i: usize, _cx: &mut Context<Self>) {
        if i >= self.term_tabs.len() {
            return;
        }
        self.debug_term = match self.debug_term {
            Some(d) if d == i => None,
            Some(d) if d > i => Some(d - 1),
            d => d,
        };
        if self.term_tabs.len() == 1 {
            drop(self.term_park());
            self.show_term = false;
            self.term_focus = false;
            return;
        }
        if i == self.term_ix {
            drop(self.term_park());
            self.term_tabs.remove(i);
            let n = i.min(self.term_tabs.len() - 1);
            let t = std::mem::take(&mut self.term_tabs[n]);
            self.term_unpark(t);
            self.term_ix = n;
        } else {
            self.term_tabs.remove(i);
            if i < self.term_ix {
                self.term_ix -= 1;
            }
        }
    }

    /// The tab strip in the terminal header.
    fn term_tab_strip(&self, cx: &mut Context<Self>) -> Div {
        let many = self.term_tabs.len() > 1;
        let close_keys = self.keys(Cmd::CloseTerminal);
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(u(2.))
            .overflow_hidden()
            .children(self.term_tabs.iter().enumerate().map(|(i, t)| {
                let on = i == self.term_ix;
                let sh = if on {
                    self.shell.as_ref()
                } else {
                    t.shell.as_ref()
                };
                let running = sh.is_some_and(|s| s.screen.running() && !s.exited);
                div()
                    .id(ElementId::NamedInteger("term-tab".into(), i as u64))
                    .group("term-tab")
                    .h(u(26.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(6.))
                    .pl(u(8.))
                    .pr(u(if many { 2. } else { 8. }))
                    .rounded(u(6.))
                    .cursor_pointer()
                    .text_size(u(SMALL_SIZE))
                    .text_color(rgba(if on { TEXT_STRONG } else { TEXT_2 }))
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                    .when(on && many, |d| d.bg(rgba(RAISED)))
                    .child(if running {
                        div()
                            .size(u(6.))
                            .rounded_full()
                            .bg(rgba(FOCUS))
                            .into_any_element()
                    } else {
                        icon_sized("terminal", if on { TEXT_2 } else { TEXT_3 }, 13.)
                            .into_any_element()
                    })
                    .child(clip(term_title(sh)).max_w(u(160.)))
                    .when(many, |d| {
                        d.child(
                            div()
                                .id(ElementId::NamedInteger("term-tab-x".into(), i as u64))
                                .size(u(20.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(u(5.))
                                .when(!on, |d| {
                                    d.invisible().group_hover("term-tab", |s| s.visible())
                                })
                                .hover(|s| s.bg(rgba(SELECT)))
                                .child(icon_sized("x", TEXT_2, 12.))
                                .tooltip(tip("Close tab", close_keys.clone()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.term_close(i, cx);
                                    cx.notify();
                                })),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.term_switch(i);
                        cx.notify();
                    }))
            }))
            .child(
                icon_button("term-new", "plus")
                    .size(u(26.))
                    .tooltip(tip(
                        format!("New {} tab", self.default_shell().label()),
                        self.keys(Cmd::NewTerminal),
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.term_new(cx);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .relative()
                    .child(
                        icon_button("term-pick", "chevron-down")
                            .size(u(22.))
                            .when(self.term_menu, |d| d.bg(rgba(SELECT)))
                            .tooltip(tip("New tab with another shell", None))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.term_menu = !this.term_menu;
                                cx.notify();
                            })),
                    )
                    .when(self.term_menu, |d| d.child(self.shell_menu(cx))),
            )
    }

    /// The list under the terminal's arrow button: every installed shell.
    fn shell_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let default = self.default_shell();
        deferred(
            anchored().snap_to_window().child(
                div()
                    .id("shell-menu")
                    .occlude()
                    .mt(u(26.))
                    .w(u(230.))
                    .p(u(4.))
                    .flex()
                    .flex_col()
                    .rounded(u(R_ROW))
                    .bg(rgba(OVERLAY))
                    .border_1()
                    .border_color(rgba(LINE_STRONG))
                    .shadow_md()
                    .text_size(u(SMALL_SIZE))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.term_menu = false;
                        cx.notify();
                    }))
                    .children(self.shells.iter().map(|&k| {
                        div()
                            .id(("shell", k as usize))
                            .h(u(30.))
                            .px(u(8.))
                            .flex()
                            .items_center()
                            .gap(u(8.))
                            .rounded(u(6.))
                            .cursor_pointer()
                            .text_color(rgba(TEXT))
                            .hover(|d| d.bg(rgba(HOVER)))
                            .child(icon_sized("terminal", TEXT_2, ICON_SM))
                            .child(k.label())
                            .child(div().flex_1())
                            .when(k == default, |d| {
                                d.child(
                                    div()
                                        .text_size(u(TINY_SIZE))
                                        .text_color(rgba(TEXT_3))
                                        .child("Default"),
                                )
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.term_new_kind(k, cx);
                                cx.notify();
                            }))
                    })),
            ),
        )
        .with_priority(2)
    }

    fn toggle_terminal(&mut self, cx: &mut Context<Self>) {
        if self.term_active() {
            self.show_term = false;
            self.term_focus = false;
        } else {
            self.show_term = true;
            self.term_focus = true;
            self.field = None;
            self.ensure_shell(cx);
        }
    }

    /// Runs a command in the panel as a new block.
    fn term_run(&mut self, command: &str, cx: &mut Context<Self>) {
        self.show_term = true;
        self.term_focus = true;
        self.ensure_shell(cx);
        let Some(s) = &mut self.shell else { return };
        let c = command.trim();
        if matches!(c, "clear" | "cls" | "Clear-Host") {
            s.clear();
        } else if !c.is_empty() {
            s.run(c);
        }
        if !c.is_empty() && self.term_hist.last().map(String::as_str) != Some(c) {
            self.term_hist.push(c.to_string());
        }
        self.hist_ix = None;
        self.term_pick = None;
    }

    fn term_insert(&mut self, text: &str) {
        let text = text.replace(['\r', '\n'], " ");
        let (lo, hi) = self.term_isel().unwrap_or((self.term_cur, self.term_cur));
        self.term_input.replace_range(lo..hi, &text);
        self.term_cur = lo + text.len();
        self.term_anchor = self.term_cur;
    }

    /// The input line's selection (start, end) in bytes, if any.
    fn term_isel(&self) -> Option<(usize, usize)> {
        let s = &self.term_input;
        let fix = |i: usize| {
            let mut i = i.min(s.len());
            while !s.is_char_boundary(i) {
                i -= 1;
            }
            i
        };
        let (c, a) = (fix(self.term_cur), fix(self.term_anchor));
        (c != a).then_some((c.min(a), c.max(a)))
    }

    fn term_paste(&mut self, cx: &mut Context<Self>) {
        let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) else {
            return;
        };
        match &mut self.shell {
            Some(s) if s.screen.running() || s.screen.alt_screen() => s.write(t.as_bytes()),
            Some(_) => self.term_insert(&t),
            None => {}
        }
    }

    fn term_act(&mut self, a: TermAct, cx: &mut Context<Self>) {
        self.term_focus = true;
        match a {
            TermAct::Copy => {
                if !self.term_copy(cx)
                    && let Some((lo, hi)) = self.term_isel()
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.term_input[lo..hi].to_string()));
                }
            }
            TermAct::Paste => self.term_paste(cx),
            TermAct::SelectAll => {
                if let Some(s) = &self.shell {
                    let last = s.screen.rows().saturating_sub(1);
                    let len = s.screen.row(last).0.chars().count();
                    self.term_sel = Some(((0, 0), (last, len)));
                }
            }
            TermAct::Clear => {
                if let Some(s) = &mut self.shell {
                    s.clear();
                }
                self.term_sel = None;
            }
        }
    }

    /// Keys while the terminal has the keyboard. None: leave it to the keymap.
    fn term_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> Option<bool> {
        let ks = &ev.keystroke;
        let m = ks.modifiers;
        let key = ks.key.as_str();
        // A few app shortcuts stay with KI even inside the terminal, as in VS Code.
        if let Some(cmd) = keymap::stroke(ks).and_then(|s| self.keymap.lookup(&s))
            && matches!(
                cmd,
                Cmd::Terminal
                    | Cmd::NewTerminal
                    | Cmd::SplitTerminal
                    | Cmd::NextTerminal
                    | Cmd::PrevTerminal
                    | Cmd::CloseTerminal
                    | Cmd::Palette
                    | Cmd::QuickOpen
                    | Cmd::Shortcuts
                    | Cmd::Settings
                    | Cmd::ToggleSidebar
                    | Cmd::ZoomIn
                    | Cmd::ZoomOut
                    | Cmd::ZoomReset
                    | Cmd::ShowFiles
                    | Cmd::ShowSearch
                    | Cmd::ShowGit
                    | Cmd::ShowExtensions
            )
        {
            return None;
        }
        if m.control && key == "c" && self.term_copy(cx) {
            return Some(true);
        }
        if !matches!(key, "shift" | "control" | "alt" | "platform") {
            self.term_sel = None;
        }
        let paste = || cx.read_from_clipboard().and_then(|c| c.text());
        let Some(s) = &mut self.shell else {
            if key == "enter" {
                self.shell = None;
                self.ensure_shell(cx);
            }
            return Some(true);
        };
        if s.exited {
            if key == "enter" {
                self.shell = None;
                self.ensure_shell(cx);
            }
            return Some(true);
        }
        // A program is running (or full-screen, like vim): keys go straight to it.
        if s.screen.running() || s.screen.alt_screen() {
            if m.control && m.shift && key == "v" {
                if let Some(t) = paste() {
                    s.write(t.as_bytes());
                }
                return Some(true);
            }
            if let Some(b) =
                terminal::key_bytes(key, m.control, m.alt, m.shift, s.screen.app_cursor())
            {
                s.write(&b);
                return Some(true);
            }
            // Plain characters come through the input handler, which knows the layout and IMEs.
            return Some(ks.key_char.is_none() || m.control);
        }
        // Idle: the input box at the bottom, Warp-style; a real text box (Shift, Ctrl, the mouse).
        let input = self.term_input.clone();
        let sel = self.term_isel();
        let cur = self.term_cur.min(input.len());
        let mut keep = false; // the selection's other end stays put
        match key {
            "enter" if !m.shift => {
                let c = std::mem::take(&mut self.term_input);
                self.term_cur = 0;
                self.term_run(&c, cx);
            }
            "backspace" | "delete" if sel.is_some() => self.term_insert(""),
            "backspace" if cur > 0 => {
                let to = if m.control { prev_word(&input, cur) } else { prev_char(&input, cur) };
                self.term_input.replace_range(to..cur, "");
                self.term_cur = to;
            }
            "delete" if cur < input.len() => {
                let to = if m.control { next_word(&input, cur) } else { next_char(&input, cur) };
                self.term_input.replace_range(cur..to, "");
            }
            "left" | "right" | "home" | "end" => {
                self.term_cur = match (key, sel) {
                    ("left", Some((lo, _))) if !m.shift => lo,
                    ("right", Some((_, hi))) if !m.shift => hi,
                    ("left", _) if m.control => prev_word(&input, cur),
                    ("right", _) if m.control => next_word(&input, cur),
                    ("left", _) => prev_char(&input, cur),
                    ("right", _) => next_char(&input, cur),
                    ("home", _) => 0,
                    _ => input.len(),
                };
                keep = m.shift;
            }
            "a" if m.control && !input.is_empty() => {
                self.term_anchor = 0;
                self.term_cur = input.len();
                keep = true;
            }
            "c" | "x" if m.control && sel.is_some() => {
                let (lo, hi) = sel.unwrap_or_default();
                cx.write_to_clipboard(ClipboardItem::new_string(input[lo..hi].to_string()));
                if key == "x" {
                    self.term_insert("");
                } else {
                    keep = true;
                }
            }
            "up" | "down" if !self.term_hist.is_empty() => {
                let n = self.term_hist.len();
                self.hist_ix = match (key, self.hist_ix) {
                    ("up", None) => Some(n - 1),
                    ("up", Some(i)) => Some(i.saturating_sub(1)),
                    ("down", Some(i)) if i + 1 < n => Some(i + 1),
                    _ => None,
                };
                self.term_input = self
                    .hist_ix
                    .map_or(String::new(), |i| self.term_hist[i].clone());
                self.term_cur = self.term_input.len();
            }
            "escape" => {
                if self.term_input.is_empty() {
                    self.term_focus = false;
                } else {
                    self.term_input.clear();
                    self.term_cur = 0;
                }
            }
            "c" if m.control => {
                self.term_input.clear();
                self.term_cur = 0;
            }
            "l" if m.control => {
                if let Some(s) = &mut self.shell {
                    s.clear();
                }
            }
            "v" if m.control => {
                if let Some(t) = paste() {
                    self.term_insert(&t);
                }
            }
            _ if m.control || m.alt => return None,
            _ => return Some(ks.key_char.is_none()),
        }
        if !keep {
            self.term_anchor = self.term_cur;
        }
        Some(true)
    }

    // ---------- terminal mouse ----------

    /// The terminal column under window x.
    fn term_col(&self, x: Pixels) -> usize {
        let left = self.term_bounds.get().origin.x + u(12.);
        (f32::from((x - left) / self.term_cw)).round().max(0.) as usize
    }

    /// The picked stretch in reading order, if it holds anything.
    fn term_sel_range(&self) -> Option<((usize, usize), (usize, usize))> {
        let (a, b) = self.term_sel?;
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        (a != b).then_some((a, b))
    }

    fn term_sel_text(&self) -> Option<String> {
        let ((r0, c0), (r1, c1)) = self.term_sel_range()?;
        let sh = self.shell.as_ref()?;
        let lines: Vec<String> = (r0..=r1)
            .map(|r| {
                let t: Vec<char> = sh.screen.row(r).0.chars().collect();
                let a = if r == r0 { c0.min(t.len()) } else { 0 };
                let b = if r == r1 { c1.min(t.len()) } else { t.len() };
                t[a..b.max(a)].iter().collect::<String>().trim_end().to_string()
            })
            .collect();
        Some(lines.join("\n"))
    }

    /// Copies the picked text and lets go of it. False when nothing is picked.
    fn term_copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(t) = self.term_sel_text() else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(t));
        self.term_sel = None;
        self.status = Some("Copied from the terminal".into());
        true
    }

    /// Sends a mouse event to a program that asked for them. False: none asked.
    fn term_report(&mut self, button: u8, abs: usize, x: Pixels, press: bool) -> bool {
        let col = self.term_col(x);
        let Some(s) = &mut self.shell else { return false };
        if !s.screen.alt_screen() || !s.screen.mouse_mode() {
            return false;
        }
        let row = abs.saturating_sub(s.screen.screen_range().start);
        let b = s.screen.mouse_report(button, col, row, press);
        s.write(&b);
        true
    }

    fn term_mouse_down(&mut self, abs: usize, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        self.term_focus = true;
        if !ev.modifiers.shift && self.term_report(0, abs, ev.position.x, true) {
            self.term_selecting = true;
            return;
        }
        let col = self.term_col(ev.position.x);
        let text: Vec<char> = self.shell.as_ref().map_or(vec![], |s| s.screen.row(abs).0.chars().collect());
        // Ctrl+click: a web address opens in the browser, a file path (with :line:col) in KI.
        if ev.modifiers.secondary(cx) && ev.click_count == 1 {
            let line: String = text.iter().collect();
            match term_link(&line, col, &self.root) {
                Some(TermLink::Url(u)) => cx.open_url(&u),
                Some(TermLink::File(p, row, c)) => self.go_to(p, Pos::new(row, c)),
                None => {}
            }
            return;
        }
        match ev.click_count {
            2 => {
                let word = |c: &char| c.is_alphanumeric() || "_-./\\:~".contains(*c);
                let at = col.min(text.len().saturating_sub(1));
                if text.get(at).is_some_and(word) {
                    let a = (0..=at).rev().take_while(|&i| word(&text[i])).last().unwrap_or(at);
                    let b = (at..text.len()).take_while(|&i| word(&text[i])).last().map_or(at, |i| i + 1);
                    self.term_sel = Some(((abs, a), (abs, b)));
                }
                self.term_selecting = false;
            }
            3 => {
                self.term_sel = Some(((abs, 0), (abs, text.len())));
                self.term_selecting = false;
            }
            _ => {
                let head = (abs, col);
                self.term_sel = match self.term_sel {
                    Some((a, _)) if ev.modifiers.shift => Some((a, head)),
                    _ => Some((head, head)),
                };
                self.term_selecting = true;
            }
        }
        cx.notify();
    }

    fn term_mouse_move(&mut self, abs: usize, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.term_selecting || ev.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let drag = self.shell.as_ref().is_some_and(|s| s.screen.alt_screen() && s.screen.mouse_mode());
        if drag {
            if self.shell.as_ref().is_some_and(|s| s.screen.mouse_drag()) {
                self.term_report(32, abs, ev.position.x, true);
            }
            return;
        }
        if let Some((a, _)) = self.term_sel {
            self.term_sel = Some((a, (abs, self.term_col(ev.position.x))));
            cx.notify();
        }
    }

    /// Right-click: the menu, or (as in Windows Terminal) copy what is picked and paste
    /// when nothing is.
    fn term_right_click(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.term_focus = true;
        if self.settings.get(settings::Key::TermRightClick) == 0. {
            let t = MenuItem::Term;
            self.ctx_menu = Some((
                vec![t(TermAct::Copy), t(TermAct::Paste), MenuItem::Sep, t(TermAct::SelectAll), t(TermAct::Clear)],
                at,
            ));
            return;
        }
        if !self.term_copy(cx) {
            self.term_paste(cx);
        }
    }

    /// The wheel over a full-screen program: mouse reports, or arrow keys.
    fn term_wheel(&mut self, ev: &ScrollEvent, window: &Window) -> bool {
        let Some(s) = &self.shell else { return false };
        if !s.screen.alt_screen() {
            return false;
        }
        let dy = f32::from(ev.delta.pixel_delta(window.line_height()).y);
        if dy == 0. {
            return true;
        }
        let up = dy > 0.;
        let steps = ((dy.abs() / f32::from(u(term_line()))).round() as usize).clamp(1, 5);
        let b = self.term_bounds.get();
        let row = (f32::from((ev.position.y - b.origin.y) / u(term_line()))).max(0.) as usize;
        let col = self.term_col(ev.position.x);
        let Some(s) = &mut self.shell else { return false };
        if s.screen.mouse_mode() {
            for _ in 0..steps {
                let r = s.screen.mouse_report(if up { 64 } else { 65 }, col, row, true);
                s.write(&r);
            }
        } else if s.screen.alternate_scroll() {
            let key = match (up, s.screen.app_cursor()) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            s.write(key.repeat(steps).as_bytes());
        }
        true
    }

    /// The input line's byte offset under window x.
    fn term_input_hit(&self, x: Pixels) -> usize {
        let left = self.term_bounds.get().origin.x + u(14.) + self.term_cw + u(8.);
        let col = (f32::from((x - left) / self.term_cw)).round().max(0.) as usize;
        self.term_input.char_indices().nth(col).map_or(self.term_input.len(), |(i, _)| i)
    }

    /// A click in the input line: the caret under the mouse (Shift extends); a double
    /// click takes the word, a triple click the whole line; dragging selects.
    fn term_input_mouse(&mut self, ev: &MouseDownEvent) {
        self.term_focus = true;
        self.term_sel = None;
        let i = self.term_input_hit(ev.position.x);
        match ev.click_count {
            2 => {
                let (a, b) = word_at(&self.term_input, i);
                (self.term_anchor, self.term_cur) = (a, b);
            }
            n if n >= 3 => (self.term_anchor, self.term_cur) = (0, self.term_input.len()),
            _ => {
                self.term_cur = i;
                if !ev.modifiers.shift {
                    self.term_anchor = i;
                }
                self.term_in_drag = true;
            }
        }
    }

    // ---------- remote ----------

    fn open_pick(&mut self, what: remote::Pick, items: Vec<(String, String)>) {
        self.popover = Popover::Pick { what, query: String::new(), sel: 0, items };
    }

    /// The status bar's language menu (`language_menu`) as a picker.
    fn open_language_menu(&mut self) {
        let rows: Vec<(String, String)> = self.language_menu().into_iter().map(|(l, d, _)| (l, d)).collect();
        if !rows.is_empty() {
            self.open_pick(remote::Pick::Language, rows);
        }
    }

    /// Connects to an SSH host the user typed (`user@host`, `user@host:port`) or picked from
    /// ~/.ssh/config: with a key straight in, else after asking for its password.
    fn ssh_connect(&mut self, input: String, cx: &mut Context<Self>) {
        let typed = input.contains('@') && !remote::ssh_hosts().contains(&input);
        self.status = Some(format!("Connecting to {input}…").into());
        let task = cx.background_executor().spawn(async move {
            let h = remote::ssh_target(&input)?;
            let login = remote::ssh_try(&h);
            Ok::<_, String>((h, login))
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok((h, remote::Login::Ok)) => this.ssh_open(h, typed, cx),
                    Ok((h, remote::Login::Password)) => this.ssh_ask_password(h, typed, None),
                    Ok((_, remote::Login::Failed(e))) | Err(e) => this.status = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the password box for `h`.
    fn ssh_ask_password(&mut self, h: String, save: bool, why: Option<String>) {
        self.status = why.map(Into::into);
        self.ssh_ask = Some((h, save));
        self.open_pick(remote::Pick::SshPassword, vec![]);
    }

    /// The extension host or a language server couldn't log in to the folder's SSH host
    /// (after a restart KI no longer has its password): ask for it.
    fn ssh_login_failed(&mut self, err: &str) {
        if !err.contains("Permission denied") || self.ssh_ask.is_some() || !matches!(self.popover, Popover::None) {
            return;
        }
        if let Some(h) = remote::ssh_host(&self.root) {
            self.ssh_ask_password(h, false, Some("Log in again to run extensions and language servers on this host".into()));
        }
    }

    /// Tries the typed password; a wrong one asks again.
    fn ssh_login(&mut self, pw: String, cx: &mut Context<Self>) {
        let Some((h, save)) = self.ssh_ask.take() else { return };
        remote::set_password(&h, Some(pw));
        self.status = Some(format!("Logging in to {}…", h.replace('!', ":")).into());
        let host = h.clone();
        let task = cx.background_executor().spawn(async move { remote::ssh_try(&host) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    remote::Login::Ok => this.ssh_open(h, save, cx),
                    remote::Login::Password => {
                        remote::set_password(&h, None);
                        this.ssh_ask_password(h, save, Some("Wrong password, try again".into()));
                    }
                    remote::Login::Failed(e) => {
                        remote::set_password(&h, None);
                        this.status = Some(e.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reopens the folder in its dev container: Docker builds and starts it, then the
    /// extension host, the language servers and a terminal run inside; the files stay these.
    fn container_open(&mut self, cx: &mut Context<Self>) {
        self.status = Some("Starting the dev container (the first time, Docker builds it; this can take minutes)…".into());
        let root = self.root.clone();
        let task = cx.background_executor().spawn(async move { remote::container_up(&root) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(c) => {
                        let user = if c.user.is_empty() { String::new() } else { format!("-u {} ", c.user) };
                        let shell = format!("docker exec -it {user}-w {} {} bash", c.folder, c.id);
                        remote::remember_container(&c.root, true);
                        remote::set_container(Some(c));
                        this.status = None;
                        let root = this.root.clone();
                        this.set_root(root);
                        this.term_new(cx);
                        this.term_run(&shell, cx);
                    }
                    Err(e) => this.status = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens a codespace like an SSH host (`remote::codespace_open`), with a terminal on it.
    fn codespace_open(&mut self, name: String, cx: &mut Context<Self>) {
        self.status = Some(format!("Opening codespace {name} (starting it if it is stopped)…").into());
        let n = name.clone();
        let task = cx.background_executor().spawn(async move { remote::codespace_open(&n) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(folder) => {
                        this.status = None;
                        this.set_root(folder);
                        this.term_new(cx);
                        // Through the forward KI already runs: `gh codespace ssh` drops its session in a KI tab.
                        this.term_run(&format!("ssh -p {} ki-cs-{name}", remote::codespace_port(&name)), cx);
                    }
                    Err(e) => this.status = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Logged in: opens the host's home folder through SSHFS-Win (extensions and language
    /// servers then run there) and a terminal on it.
    fn ssh_open(&mut self, h: String, save: bool, cx: &mut Context<Self>) {
        self.status = Some(format!("Opening the files on {}…", h.replace('!', ":")).into());
        let host = h.clone();
        let task = cx.background_executor().spawn(async move {
            let home = remote::ssh_mount(&host)?;
            if save {
                remote::ssh_save(&host);
            }
            Ok::<_, String>(home)
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(home) => {
                        this.status = None;
                        this.set_root(home);
                        let (host, port) = h.split_once('!').map_or((h.as_str(), None), |(h, p)| (h, Some(p)));
                        this.term_new(cx);
                        this.term_run(&match port {
                            Some(p) => format!("ssh -p {p} {host}"),
                            None => format!("ssh {host}"),
                        }, cx);
                    }
                    Err(e) => this.status = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The rows a picker shows: typed text first when it may be the answer, then matches.
    fn pick_rows(what: remote::Pick, query: &str, items: &[(String, String)]) -> Vec<(String, String)> {
        let q = query.trim().to_lowercase();
        let mut rows = vec![];
        // An input box takes empty text too.
        if what.free() && (!q.is_empty() || what == remote::Pick::ExtInput) && !items.iter().any(|i| i.0.to_lowercase() == q) {
            let detail = match what {
                remote::Pick::Clone => "Clone this repository",
                remote::Pick::ExtInput => "Press Enter to confirm",
                remote::Pick::SshPassword => "Log in",
                _ => "Connect to this host",
            };
            // A password keeps its spaces.
            let typed = if what == remote::Pick::SshPassword { query } else { query.trim() };
            rows.push((typed.to_string(), detail.to_string()));
        }
        rows.extend(items.iter().filter(|i| q.is_empty() || i.0.to_lowercase().contains(&q) || i.1.to_lowercase().contains(&q)).cloned());
        rows
    }

    /// Asks where to put a clone of `choice` (a repository URL), clones it there and opens it.
    fn clone_prompt(&mut self, choice: String, window: &mut Window, cx: &mut Context<Self>) {
            let Some(name) = remote::repo_dir(&choice) else {
                self.status = Some("That doesn't look like a repository URL".into());
                return;
            };
            self.guard_unsaved(None, window, cx, move |_, _, cx| {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Clone here".into()),
                });
                cx.spawn(async move |this, cx| {
                    let Ok(Ok(Some(mut paths))) = rx.await else { return };
                    let Some(parent) = paths.pop() else { return };
                    let dest = parent.join(&name);
                    let _ = this.update(cx, |this, cx| {
                        this.status = Some(format!("Cloning {choice}…").into());
                        cx.notify();
                    });
                    let (url, d) = (choice.clone(), dest.clone());
                    let r = cx.background_executor().spawn(async move { remote::clone(&url, &d) }).await;
                    let _ = this.update(cx, |this, cx| {
                        match r {
                            Ok(()) => {
                                this.status = Some(format!("Cloned into {}", dest.display()).into());
                                this.set_root(dest);
                            }
                            Err(e) => this.status = Some(format!("Clone failed: {e}").into()),
                        }
                        cx.notify();
                    });
                })
                .detach();
            });
    }

    fn pick_commit(&mut self, what: remote::Pick, choice: String, window: &mut Window, cx: &mut Context<Self>) {
        // A click in an extension's pick-many list ticks the row; Enter answers.
        if what == remote::Pick::ExtPick && self.ext_pick_toggle(&choice) {
            return;
        }
        self.popover = Popover::None;
        match what {
            remote::Pick::Wsl => match remote::wsl_home(&choice) {
                Some(home) => self.guard_unsaved(None, window, cx, move |this, _, _| this.set_root(home)),
                None => self.status = Some(format!("Could not find the home folder of {choice}").into()),
            },
            remote::Pick::Clone => self.clone_prompt(choice, window, cx),
            remote::Pick::Ssh => {
                let host = choice.trim().to_string();
                if remote::sshfs_installed() {
                    self.guard_unsaved(None, window, cx, move |this, _, cx| this.ssh_connect(host, cx));
                } else {
                    self.term_new(cx);
                    self.term_run(&format!("ssh {host}"), cx);
                    self.status = Some("To edit this host's files in KI too, install SSHFS-Win: winget install SSHFS-Win.SSHFS-Win".into());
                }
            }
            remote::Pick::SshPassword => self.ssh_login(choice, cx),
            remote::Pick::Language => {
                if let Some((_, _, act)) = self.language_menu().into_iter().find(|r| r.0 == choice) {
                    self.language_act(act, cx);
                }
            }
            remote::Pick::ExtPick | remote::Pick::ExtInput => self.ext_pick_done(Some(choice)),
            remote::Pick::OpenWith => self.ext_reopen(&choice),
            remote::Pick::Codespace => {
                self.guard_unsaved(None, window, cx, move |this, _, cx| this.codespace_open(choice, cx));
            }
        }
    }

    /// Keys while a picker is open.
    fn pick_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Popover::Pick { what, query, sel, items } = &mut self.popover else { return false };
        let key = ev.keystroke.key.as_str();
        let n = Self::pick_rows(*what, query, items).len();
        match key {
            "down" => *sel = (*sel + 1).min(n.saturating_sub(1)),
            "up" => *sel = sel.saturating_sub(1),
            "backspace" => {
                query.pop();
                *sel = 0;
            }
            "enter" => {
                let what = *what;
                if let Some(row) = Self::pick_rows(what, query, items).into_iter().nth(*sel) {
                    if what == remote::Pick::ExtPick && self.ext_pick_ticked(&row.0).is_some() {
                        self.popover = Popover::None;
                        self.ext_pick_done(Some(row.0));
                    } else {
                        self.pick_commit(what, row.0, window, cx);
                    }
                }
            }
            "v" if ev.keystroke.modifiers.control => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    query.push_str(t.trim());
                    *sel = 0;
                }
            }
            _ => {
                // Characters come through the input handler when an editor has it.
                let has_input = self.active_tab().is_some_and(|t| t.buf().is_some());
                let Popover::Pick { query, sel, .. } = &mut self.popover else { return false };
                match ev.keystroke.key_char.as_deref() {
                    Some(ch) if !has_input && !ev.keystroke.modifiers.control => {
                        query.push_str(ch);
                        *sel = 0;
                    }
                    _ => return false,
                }
            }
        }
        true
    }

    fn pick_card(&self, what: remote::Pick, query: &str, sel: usize, items: &[(String, String)], cx: &mut Context<Self>) -> AnyElement {
        let rows = Self::pick_rows(what, query, items);
        let secret = what == remote::Pick::SshPassword || self.ext_pick_secret();
        let dots = |t: &str| if secret { "•".repeat(t.chars().count()) } else { t.to_string() };
        let query = dots(query);
        let query = query.as_str();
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
                            .child(icon(if matches!(what, remote::Pick::ExtPick | remote::Pick::ExtInput) { "command" } else { "remote" }, FOCUS))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .min_w_0()
                                    .text_color(rgba(if query.is_empty() { TEXT_3 } else { TEXT_STRONG }))
                                    .when(!query.is_empty(), |d| d.child(clip(query.to_string())))
                                    .child(div().w(u(2.)).h(u(20.)).flex_none().bg(rgba(TEXT_STRONG)))
                                    .when(query.is_empty(), |d| d.child(clip(self.pick_title(what)))),
                            ),
                    )
                    .child(
                        div()
                            .p(u(6.))
                            .when(rows.is_empty(), |d| {
                                d.child(
                                    div()
                                        .h(u(ITEM_H))
                                        .px(u(10.))
                                        .flex()
                                        .items_center()
                                        .text_color(rgba(TEXT_3))
                                        .child(if what.free() { "Type or paste it, then press Enter" } else { "Nothing matches" }),
                                )
                            })
                            .children(rows.into_iter().enumerate().take(MAX_RESULTS).map(|(i, (label, detail))| {
                                let on = i == sel;
                                let choice = label.clone();
                                let ticked = self.ext_pick_ticked(&label);
                                let label = if matches!(what, remote::Pick::ExtInput | remote::Pick::SshPassword) { dots(&label) } else { label };
                                div()
                                    .id(ElementId::NamedInteger("pick".into(), i as u64))
                                    .h(u(ITEM_H))
                                    .px(u(10.))
                                    .flex()
                                    .items_center()
                                    .gap(u(12.))
                                    .rounded(u(R_ROW))
                                    .cursor_pointer()
                                    .whitespace_nowrap()
                                    .text_color(rgba(if on { TEXT_STRONG } else { TEXT }))
                                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                                    .when(on, |d| d.bg(rgba(SELECT)))
                                    .when_some(ticked, |d, t| {
                                        d.child(
                                            div()
                                                .size(u(16.))
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .justify_center()
                                                .rounded(u(4.))
                                                .border_1()
                                                .border_color(rgba(if t { FOCUS } else { LINE_STRONG }))
                                                .when(t, |d| d.bg(rgba(FOCUS)).child(icon_sized("check", ON_ACCENT, 12.))),
                                        )
                                    })
                                    .child(clip(label))
                                    .child(div().flex_1().min_w_0().text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_3)).child(clip(detail)))
                                    .when(on, |d| d.child(kbd("Enter")))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.pick_commit(what, choice.clone(), window, cx);
                                        cx.notify();
                                    }))
                            })),
                    ),
            )
            .into_any_element()
    }

    fn terminal_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.term_focus;
        let bounds = self.term_bounds.clone();
        let (focus, view) = (self.focus.clone(), cx.entity());
        let (body, footer): (AnyElement, AnyElement) = match &self.shell {
            None => (
                note(
                    "terminal",
                    "The terminal didn't start",
                    "Press Enter here to try again.",
                )
                .child(
                    div()
                        .text_size(u(TINY_SIZE))
                        .text_color(rgba(TEXT_3))
                        .child(self.shell_err.clone().unwrap_or_default()),
                )
                .into_any_element(),
                div().into_any_element(),
            ),
            Some(sh) => {
                let alt = sh.screen.alt_screen();
                let range = if alt {
                    sh.screen.screen_range()
                } else {
                    0..sh.screen.rows()
                };
                let base = range.start;
                let list = uniform_list(
                    "term-rows",
                    range.len(),
                    cx.processor(move |this, r: Range<usize>, _, cx| {
                        r.map(|i| this.term_row(base + i, cx)).collect()
                    }),
                )
                .track_scroll(&self.term_scroll)
                .size_full()
                .font_family(term_font())
                .text_size(u(term_size()));
                let running = sh.screen.running();
                let footer = if sh.exited {
                    div()
                        .text_color(rgba(TEXT_2))
                        .child("The shell has exited. Press Enter to start a new one.")
                        .into_any_element()
                } else if alt {
                    div().into_any_element()
                } else if running {
                    let cmd = sh
                        .screen
                        .blocks
                        .last()
                        .filter(|b| !b.done)
                        .map_or(String::new(), |b| b.command.clone());
                    div()
                        .flex()
                        .items_center()
                        .gap(u(8.))
                        .text_color(rgba(TEXT_2))
                        .child(div().size(u(8.)).rounded_full().bg(rgba(FOCUS)))
                        .child(clip(format!("Running {cmd}")))
                        .child(kbd("Ctrl C"))
                        .child("stops it")
                        .into_any_element()
                } else {
                    let (a, b) = self.term_input.split_at(self.term_cur);
                    div()
                        .flex()
                        .flex_col()
                        .gap(u(4.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(u(6.))
                                .text_size(u(TINY_SIZE))
                                .text_color(rgba(TEXT_3))
                                .child(icon_sized("folder", TEXT_3, 13.))
                                .child(clip_path(tilde(&sh.screen.cwd)))
                                .child(div().flex_1())
                                .child(sh.name),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .id("term-input")
                                .font_family(term_font())
                                .text_size(u(term_size()))
                                .min_h(u(24.))
                                .cursor(CursorStyle::IBeam)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                        this.term_input_mouse(ev);
                                        cx.stop_propagation();
                                        cx.notify();
                                    }),
                                )
                                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                                    if this.term_in_drag && ev.pressed_button == Some(MouseButton::Left) {
                                        let i = this.term_input_hit(ev.position.x);
                                        if i != this.term_cur {
                                            this.term_cur = i;
                                            cx.notify();
                                        }
                                    }
                                }))
                                .child(div().pr(u(8.)).text_color(rgba(FOCUS)).child("❯"))
                                .children({
                                    // before | selection | after, the caret at its end of the selection
                                    let seg = |t: &str| div().whitespace_nowrap().text_color(rgba(TEXT_STRONG)).child(t.to_string());
                                    let caret = || div().w(u(2.)).h(u(18.)).flex_none().bg(rgba(TEXT_STRONG));
                                    let cur = a.len();
                                    let (lo, hi) = self.term_isel().unwrap_or((cur, cur));
                                    let input = &self.term_input;
                                    let mut v: Vec<Div> = vec![seg(&input[..lo])];
                                    if focused && cur == lo {
                                        v.push(caret());
                                    }
                                    if hi > lo {
                                        v.push(seg(&input[lo..hi]).bg(rgba(CODE_SELECT)));
                                    }
                                    if focused && cur != lo {
                                        v.push(caret());
                                    }
                                    v.push(seg(&input[hi..]));
                                    let _ = b;
                                    v
                                })
                                .when(self.term_input.is_empty(), |d| {
                                    d.child(
                                        div().pl(u(2.)).text_color(rgba(TEXT_3)).child(
                                            "Type a command · ↑ for history · Ctrl L clears",
                                        ),
                                    )
                                }),
                        )
                        .into_any_element()
                };
                let bar = self.scrollbar("term-bar", self.term_scroll.0.borrow().base_handle.clone(), cx);
                (div().relative().size_full().child(list).child(bar).into_any_element(), footer)
            }
        };
        div()
            .id("terminal")
            .h(u(self.term_h))
            .flex_none()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(u(R_CARD))
            .bg(rgba(CARD))
            .border_1()
            .border_color(rgba(if focused { LINE_STRONG } else { LINE }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.term_focus = true;
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui::MouseUpEvent, _, cx| {
                    let input_drag = std::mem::take(&mut this.term_in_drag);
                    if std::mem::take(&mut this.term_selecting) {
                        let b = this.term_bounds.get();
                        let base = this.shell.as_ref().map_or(0, |s| s.screen.screen_range().start);
                        let row = (f32::from((ev.position.y - b.origin.y) / u(term_line()))).max(0.) as usize;
                        let reported = this.term_report(0, base + row, ev.position.x, false);
                        if !reported
                            && this.settings.on(settings::Key::CopyOnSelect)
                            && let Some(t) = this.term_sel_text()
                        {
                            cx.write_to_clipboard(ClipboardItem::new_string(t));
                            this.status = Some("Copied from the terminal".into());
                        }
                        cx.notify();
                    }
                    if input_drag
                        && this.settings.on(settings::Key::CopyOnSelect)
                        && let Some((lo, hi)) = this.term_isel()
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(this.term_input[lo..hi].to_string()));
                    }
                }),
            )
            .child(
                div()
                    .h(u(34.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(8.))
                    .pl(u(6.))
                    .pr(u(4.))
                    .border_b_1()
                    .border_color(rgba(LINE))
                    .child(self.term_tab_strip(cx))
                    .children(self.hint(Cmd::Terminal))
                    .child(
                        icon_button("term-split", "split")
                            .when(self.term_split, |d| d.bg(rgba(SELECT)))
                            .tooltip(tip(if self.term_split { "One terminal" } else { "Split terminal" }, self.keys(Cmd::SplitTerminal)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.run(Cmd::SplitTerminal, window, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("term-clear")
                            .h(u(26.))
                            .px(u(8.))
                            .flex()
                            .items_center()
                            .rounded(u(6.))
                            .cursor_pointer()
                            .text_size(u(SMALL_SIZE))
                            .text_color(rgba(TEXT_2))
                            .hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT_STRONG)))
                            .child("Clear")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(s) = &mut this.shell {
                                    s.clear();
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        icon_button("term-close", "x")
                            .tooltip(tip("Close terminal", self.keys(Cmd::Terminal)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_term = false;
                                this.term_focus = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div().flex().flex_1().min_h_0().child(
                div()
                    .id("term-body")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .pt(u(4.))
                    .cursor(CursorStyle::IBeam)
                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                        if this.term_wheel(ev, window) {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            this.term_right_click(ev.position, cx);
                            cx.notify();
                        }),
                    )
                    .child(body)
                    .child(
                        canvas(
                            move |b, _, _| bounds.set(b),
                            move |b, _, window, cx| {
                                if focused {
                                    window.handle_input(
                                        &focus,
                                        ElementInputHandler::new(b, view),
                                        cx,
                                    )
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
                )
                .children(self.term_partner().map(|k| self.term_peek(k, cx))),
            )
            .child(
                div()
                    .flex_none()
                    .px(u(14.))
                    .py(u(10.))
                    .border_t_1()
                    .border_color(rgba(LINE))
                    .child(footer),
            )
    }

    /// One row of terminal output, dressed as part of its block.
    fn term_row(&self, abs: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(sh) = &self.shell else {
            return div().into_any_element();
        };
        let (text, runs) = sh.screen.row(abs);
        let runs: Vec<TextRun> = runs
            .into_iter()
            .map(|(r, fg, bg, bold)| TextRun {
                len: r.len(),
                font: Font {
                    weight: if bold {
                        FontWeight::BOLD
                    } else {
                        FontWeight::NORMAL
                    },
                    ..font(term_font())
                },
                color: rgba(fg).into(),
                background_color: bg.map(|b| rgba(b).into()),
                underline: None,
                strikethrough: None,
            })
            .collect();
        let block = sh
            .screen
            .blocks
            .iter()
            .enumerate()
            .rev()
            .find(|&(i, b)| b.start <= abs && abs < sh.screen.block_end(i));
        let stripe = block.map(|(_, b)| match (b.done, b.exit) {
            (false, _) => FOCUS,
            // Command Prompt can't report exit codes: neutral, not failed.
            (_, Some(0) | None) => 0xffffff1f,
            _ => GIT_DELETED,
        });
        let header = block.filter(|(_, b)| b.start == abs);
        let picked = block.is_some_and(|(i, _)| self.term_pick == Some(i));
        let cursor = (sh.screen.running() || sh.screen.alt_screen())
            .then(|| sh.screen.cursor())
            .filter(|c| c.0 == abs && !sh.exited);
        let cw = self.term_cw;
        let band = self.term_sel_range().and_then(|((r0, c0), (r1, c1))| {
            (r0..=r1).contains(&abs).then(|| {
                let a = if abs == r0 { c0 } else { 0 };
                let b = if abs == r1 { c1 } else { text.chars().count().max(a) + 1 };
                (a, b.max(a))
            })
        });
        div()
            .id(ElementId::NamedInteger("term-row".into(), abs as u64))
            .group("term-row")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| this.term_mouse_down(abs, ev, cx)),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| this.term_mouse_move(abs, ev, cx)))
            .relative()
            .w_full()
            .h(u(term_line()))
            .flex()
            .items_center()
            .pl(u(12.))
            .pr(u(12.))
            .whitespace_nowrap()
            .text_color(rgba(terminal::DEFAULT_FG))
            .when_some(stripe, |d, c| d.border_l_2().border_color(rgba(c)))
            .when(picked, |d| d.bg(rgba(SELECT)))
            .when(header.is_some(), |d| {
                d.bg(rgba(if picked { SELECT } else { 0xffffff08 }))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .child(
                div()
                    .relative()
                    .when_some(band, |d, (a, b)| {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .left(cw * a as f32)
                                .w(cw * (b - a) as f32)
                                .h(u(term_line()))
                                .bg(rgba(CODE_SELECT)),
                        )
                    })
                    .child(StyledText::new(text).with_runs(runs))
                    .when_some(cursor, |d, (_, col)| {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .left(cw * col as f32)
                                .w(cw)
                                .h(u(term_line()) - u(2.))
                                .bg(rgba(0x8fa3c466)),
                        )
                    }),
            )
            .when_some(header, |d, (bi, b)| {
                let status = match (b.done, b.exit, b.took) {
                    (false, ..) => "running".to_string(),
                    (_, Some(0), Some(t)) => format!("✓ {}", took(t)),
                    (_, Some(c), Some(t)) => format!("✗ {c} · {}", took(t)),
                    (_, None, Some(t)) => took(t),
                    _ => String::new(),
                };
                let ok = matches!(b.exit, Some(0) | None) || !b.done;
                let (start, command) = (b.start, b.command.clone());
                d.child(
                    div()
                        .absolute()
                        .right(u(8.))
                        .top_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(u(4.))
                        .font_family(UI_FONT)
                        .text_size(u(TINY_SIZE))
                        .font_weight(FontWeight::NORMAL)
                        .child(
                            div()
                                .flex()
                                .gap(u(2.))
                                .invisible()
                                .group_hover("term-row", |s| s.visible())
                                .child(
                                    icon_button(
                                        ElementId::NamedInteger("blk-copy".into(), bi as u64),
                                        "files",
                                    )
                                    .size(u(22.))
                                    .tooltip(tip("Copy output", None))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let Some(s) = &this.shell {
                                                let stop = s.screen.block_end(bi);
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    s.screen.text(start + 1, stop),
                                                ));
                                                this.status = Some("Copied the output".into());
                                            }
                                        },
                                    )),
                                )
                                .child(
                                    icon_button(
                                        ElementId::NamedInteger("blk-rerun".into(), bi as u64),
                                        "rotate-ccw",
                                    )
                                    .size(u(22.))
                                    .tooltip(tip("Run again", None))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.term_run(&command, cx);
                                            cx.notify();
                                        },
                                    )),
                                ),
                        )
                        .child(
                            div()
                                .px(u(6.))
                                .text_color(rgba(if ok { TEXT_2 } else { GIT_DELETED }))
                                .child(status),
                        ),
                )
            })
            .when_some(block.map(|(i, _)| i), |d, bi| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.term_pick = (this.term_pick != Some(bi)).then_some(bi);
                    cx.notify();
                }))
            })
            .into_any_element()
    }

    // ---------- sidebar panels ----------

    fn show_panel(&mut self, p: Panel) {
        self.panel = p;
        self.show_sidebar = true;
        match p {
            Panel::Git => self.git = git::status(&self.root),
            Panel::Profile => {
                self.profile = git::profile(&self.root);
                self.hub_want = true;
            }
            Panel::Extensions => self.ext_refresh(),
            Panel::History => {
                self.git = git::status(&self.root);
                self.history = git::log(&self.root, 200, self.history_file.as_deref());
            }
            _ => {}
        }
        self.field = (p == Panel::Search).then_some(Field::Search);
    }

    fn field_text(&mut self, f: Field) -> &mut String {
        match f {
            Field::Agent => &mut self.agent.input,
            Field::AgentTitle => &mut self.agent.title,
            Field::Search => &mut self.query,
            Field::Commit => &mut self.commit_msg,
            Field::Find => &mut self.find_query,
            Field::Replace => &mut self.find_with,
            Field::Rename => &mut self.intel.rename_to,
            Field::Settings => &mut self.set_query,
            Field::TreeName => &mut self.tree_name,
            Field::ExtQuery => &mut self.ext_query,
            Field::WebUrl => &mut self.web_url,
            Field::RepoQuery => &mut self.repo_query,
            Field::SearchWith => &mut self.search_with,
            Field::SearchInc => &mut self.search_inc,
            Field::SearchExc => &mut self.search_exc,
            Field::BpEdit => &mut self.bp_draft,
            Field::WatchAdd => &mut self.watch_draft,
            Field::DebugEval => &mut self.dbg_eval,
            Field::AiEdit => &mut self.ai_edit,
            Field::SetText(_) => &mut self.set_draft,
        }
    }

    fn field_str(&self, f: Field) -> &str {
        match f {
            Field::Agent => &self.agent.input,
            Field::AgentTitle => &self.agent.title,
            Field::Search => &self.query,
            Field::Commit => &self.commit_msg,
            Field::Find => &self.find_query,
            Field::Replace => &self.find_with,
            Field::Rename => &self.intel.rename_to,
            Field::Settings => &self.set_query,
            Field::TreeName => &self.tree_name,
            Field::ExtQuery => &self.ext_query,
            Field::WebUrl => &self.web_url,
            Field::RepoQuery => &self.repo_query,
            Field::SearchWith => &self.search_with,
            Field::SearchInc => &self.search_inc,
            Field::SearchExc => &self.search_exc,
            Field::BpEdit => &self.bp_draft,
            Field::WatchAdd => &self.watch_draft,
            Field::DebugEval => &self.dbg_eval,
            Field::AiEdit => &self.ai_edit,
            Field::SetText(_) => &self.set_draft,
        }
    }

    /// The focused box's (caret, selection end), kept inside its text.
    fn fc_get(&self) -> (usize, usize) {
        let Some(f) = self.field else { return (0, 0) };
        let s = self.field_str(f);
        if self.fc_of != Some(f) {
            return (s.len(), s.len());
        }
        let fix = |i: usize| {
            let mut i = i.min(s.len());
            while !s.is_char_boundary(i) {
                i -= 1;
            }
            i
        };
        (fix(self.fc.0), fix(self.fc.1))
    }

    fn fc_set(&mut self, caret: usize, anchor: usize) {
        self.fc = (caret, anchor);
        self.fc_of = self.field;
    }

    /// Types `t` over the selection of the focused box `f`.
    fn field_insert(&mut self, f: Field, t: &str) {
        let (c, a) = self.fc_get();
        let (lo, hi) = (c.min(a), c.max(a));
        // A word typed letter by letter is one undo step.
        let word = t.chars().count() == 1 && t.chars().all(char::is_alphanumeric) && lo == hi;
        let last_word = self.field_undo.last().is_some_and(|u| u.0 == f && u.2.0 + 1 == c && self.field_str(f)[..c].ends_with(char::is_alphanumeric));
        if !(word && last_word) {
            let old = self.field_str(f).to_string();
            self.field_undo.push((f, old, (c, a)));
            if self.field_undo.len() > 200 {
                self.field_undo.remove(0);
            }
        } else if let Some(u) = self.field_undo.last_mut() {
            u.2.0 += 1; // where the word has got to
        }
        self.field_redo.clear();
        self.field_text(f).replace_range(lo..hi, t);
        self.fc_set(lo + t.len(), lo + t.len());
        self.field_changed(f);
    }

    fn field_selection(&self) -> Option<String> {
        let f = self.field?;
        let (c, a) = self.fc_get();
        (c != a).then(|| self.field_str(f)[c.min(a)..c.max(a)].to_string())
    }

    /// Moves the caret of `f` to `to`, carrying the selection along with Shift.
    fn field_move(&mut self, to: usize, shift: bool) {
        self.agent.at = None;
        let (_, a) = self.fc_get();
        self.fc_set(to, if shift { a } else { to });
    }

    /// The byte offset under a mouse position in box `f`, from its last painted layout.
    fn field_hit(&self, f: Field, p: Point<Pixels>) -> Option<usize> {
        let layouts = self.field_layouts.borrow();
        let (_, l, ready) = layouts.iter().find(|x| x.0 == f)?;
        if !ready.get() {
            return None;
        }
        let i = match l.index_for_position(p) {
            Ok(i) | Err(i) => i,
        };
        let s = self.field_str(f);
        let mut i = i.min(s.len());
        while !s.is_char_boundary(i) {
            i -= 1;
        }
        Some(i)
    }

    /// Mouse down in box `f`: focus it and put the caret where it was clicked; a double
    /// click takes the word, a triple click everything, Shift extends the selection.
    fn field_click(&mut self, f: Field, ev: &MouseDownEvent) {
        let was = self.field == Some(f);
        self.field = Some(f);
        let len = self.field_str(f).len();
        let i = self.field_hit(f, ev.position).unwrap_or(len);
        let (_, a) = if was { self.fc_get() } else { (i, i) };
        match ev.click_count {
            2 => {
                let (x, y) = word_at(self.field_str(f), i);
                self.fc_set(y, x);
            }
            n if n >= 3 => self.fc_set(len, 0),
            _ => self.fc_set(i, if ev.modifiers.shift { a } else { i }),
        }
    }

    /// Mouse drag in box `f`: stretches the selection.
    fn field_drag(&mut self, f: Field, ev: &MouseMoveEvent) -> bool {
        if self.field != Some(f) || ev.pressed_button != Some(MouseButton::Left) {
            return false;
        }
        let Some(i) = self.field_hit(f, ev.position) else { return false };
        let (c, a) = self.fc_get();
        if c == i {
            return false;
        }
        self.fc_set(i, a);
        true
    }

    /// The text of box `f` as it is drawn: the selection tinted and the caret painted where
    /// it is, laid out so mouse clicks find their character. `key` names its scroll.
    fn field_view(&self, f: Field, key: &'static str, placeholder: SharedString, multi: bool) -> AnyElement {
        let focused = self.field == Some(f);
        let value = self.field_str(f).to_string();
        if value.is_empty() {
            self.field_layouts.borrow_mut().retain(|x| x.0 != f);
            return div()
                .flex()
                .items_center()
                .min_w_0()
                .when(focused, |d| d.child(div().w(u(2.)).h(u(18.)).flex_none().bg(rgba(TEXT_STRONG))))
                .child(clip(placeholder).text_color(rgba(TEXT_3)))
                .into_any_element();
        }
        let (c, a) = if focused { self.fc_get() } else { (0, 0) };
        let (lo, hi) = (c.min(a), c.max(a));
        let sel = HighlightStyle { background_color: Some(rgba(CODE_SELECT).into()), ..Default::default() };
        let text = StyledText::new(value.clone()).with_highlights((lo < hi).then_some((lo..hi, sel)));
        let layout = text.layout().clone();
        let ready = Rc::new(Cell::new(false));
        {
            let mut v = self.field_layouts.borrow_mut();
            v.retain(|x| x.0 != f);
            v.push((f, layout.clone(), ready.clone()));
        }
        let caret = rgba(TEXT_STRONG);
        let painted = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                ready.set(true);
                if focused && let Some(p) = layout.position_for_index(c) {
                    let h = layout.line_height();
                    window.paint_quad(gpui::fill(Bounds::new(p, size(u(2.), h)), caret));
                }
            },
        )
        .absolute()
        .inset_0();
        let body = div().relative().text_color(rgba(TEXT_STRONG)).child(text).child(painted);
        if multi {
            return body.min_w_0().into_any_element();
        }
        // One line: it scrolls sideways; typing at the end keeps the end in view.
        let h = self.sh(key);
        if focused && c == value.len() {
            h.set_offset(point(px(-100_000.), px(0.)));
        } else if !focused {
            h.set_offset(point(px(0.), px(0.)));
        }
        div()
            .id(SharedString::from(format!("{key}-text")))
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&h)
            .whitespace_nowrap()
            .child(body.flex_none())
            .into_any_element()
    }

    fn submit_field(&mut self, f: Field) {
        match f {
            Field::Search | Field::SearchInc | Field::SearchExc | Field::SearchWith => {
                self.search_due = true;
            }
            Field::Commit => self.commit(),
            Field::BpEdit => {
                if let Some((p, r, log)) = self.bp_edit.take() {
                    let e = self.bp_extra.entry((p.clone(), r)).or_default();
                    let text = std::mem::take(&mut self.bp_draft).trim().to_string();
                    if log { e.1 = text } else { e.0 = text }
                    if e.0.is_empty() && e.1.is_empty() {
                        self.bp_extra.remove(&(p.clone(), r));
                    }
                    self.bp_sync(&p);
                }
                self.field = None;
            }
            Field::WatchAdd => {
                let w = std::mem::take(&mut self.watch_draft).trim().to_string();
                if !w.is_empty() {
                    self.watches.push(w);
                    if let Some(s) = &mut self.debug {
                        s.set_watches(&self.watches);
                    }
                }
                self.field = None;
            }
            Field::DebugEval => {
                let e = std::mem::take(&mut self.dbg_eval).trim().to_string();
                if let Some(s) = self.debug.as_mut().filter(|_| !e.is_empty()) {
                    s.evaluate(&e, None);
                }
            }
            Field::Agent => self.agent_send(),
            Field::AgentTitle => self.agent_rename(),
            Field::Find => self.find_step(1, false),
            Field::Replace => self.replace_one(),
            Field::Rename => self.do_rename(),
            Field::AiEdit => {}
            Field::Settings | Field::ExtQuery | Field::RepoQuery => self.field = None,
            Field::WebUrl => self.web_submit(),
            Field::TreeName => self.tree_commit(),
            Field::SetText(k) => {
                let v = self.set_draft.trim().to_string();
                let id = settings::DEFS[k as usize].id;
                // The default is kept as "no value", so it follows KI's default later.
                let default = matches!(settings::DEFS[k as usize].kind, settings::Kind::Text(d) if d == v);
                if self.set_project {
                    let r = self.settings.set_project(&self.root, id, Some(v.into()));
                    if let Err(e) = r {
                        self.status = Some(format!("Could not save this project's settings: {e}").into());
                    }
                } else {
                    self.settings.set_text(id, if default { "" } else { &v });
                    self.save_settings();
                }
                self.apply_setting(k);
                self.field = None;
            }
        }
    }

    /// Keys for a focused sidebar text box. None: not ours, let the keymap have it.
    fn field_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> Option<bool> {
        let f = self.field?;
        let ks = &ev.keystroke;
        let key = ks.key.as_str();
        let shift = ks.modifiers.shift;
        let (c, a) = self.fc_get();
        if ks.modifiers.control {
            let s = self.field_str(f);
            return match key {
                "v" => {
                    if f == Field::Agent && self.agent_paste_image(cx) {
                        return Some(true);
                    }
                    let t = cx.read_from_clipboard().and_then(|c| c.text())?;
                    let t = if f == Field::Agent { t.as_str() } else { t.lines().next().unwrap_or("") };
                    self.field_insert(f, t);
                    Some(true)
                }
                "a" => {
                    let len = s.len();
                    self.fc_set(len, 0);
                    Some(true)
                }
                "c" | "x" => {
                    if let Some(t) = self.field_selection() {
                        cx.write_to_clipboard(ClipboardItem::new_string(t));
                        if key == "x" {
                            self.field_insert(f, "");
                        }
                    }
                    Some(true)
                }
                "left" => {
                    let to = prev_word(s, c);
                    self.field_move(to, shift);
                    Some(true)
                }
                "right" => {
                    let to = next_word(s, c);
                    self.field_move(to, shift);
                    Some(true)
                }
                "backspace" | "delete" => {
                    if c == a {
                        let to = if key == "delete" { next_word(s, c) } else { prev_word(s, c) };
                        self.fc_set(to, c);
                    }
                    self.field_insert(f, "");
                    Some(true)
                }
                "z" | "y" => {
                    let undo = key == "z" && !shift;
                    let from = if undo { &mut self.field_undo } else { &mut self.field_redo };
                    if let Some(i) = from.iter().rposition(|u| u.0 == f) {
                        let (_, text, (c2, a2)) = from.remove(i);
                        let now = std::mem::replace(self.field_text(f), text);
                        let len = self.field_str(f).len();
                        let to = if undo { &mut self.field_redo } else { &mut self.field_undo };
                        to.push((f, now, (c, a)));
                        self.fc_set(c2.min(len), a2.min(len));
                        self.field_changed(f);
                    }
                    Some(true)
                }
                _ => None,
            };
        }
        {
            let s = self.field_str(f);
            let moved = match key {
                "left" if c != a && !shift => Some(c.min(a)),
                "right" if c != a && !shift => Some(c.max(a)),
                "left" => Some(prev_char(s, c)),
                "right" => Some(next_char(s, c)),
                "home" => Some(if f == Field::Agent { s[..c].rfind('\n').map_or(0, |i| i + 1) } else { 0 }),
                "end" => Some(if f == Field::Agent { s[c..].find('\n').map_or(s.len(), |i| c + i) } else { s.len() }),
                _ => None,
            };
            if let Some(to) = moved {
                self.field_move(to, shift);
                return Some(true);
            }
        }
        let finding = matches!(f, Field::Find | Field::Replace);
        if f == Field::Agent && self.agent_at_key(key) {
            return Some(true);
        }
        match key {
            "escape" if f == Field::Settings && !self.set_query.is_empty() => {
                self.set_query.clear();
                self.set_sel = 0;
            }
            "down" if f == Field::Settings => {
                self.field = None;
                self.set_sel = 0;
            }
            "escape" if finding => self.close_find(),
            "escape" if f == Field::AiEdit => {
                self.field = None;
                self.ai_edit_task = None;
            }
            "escape" if f == Field::TreeName => {
                self.field = None;
                self.tree_edit = None;
                self.tree_focus = true;
            }
            "escape" => self.field = None,
            "backspace" | "delete" => {
                if c == a {
                    let s = self.field_str(f);
                    let to = if key == "delete" { next_char(s, c) } else { prev_char(s, c) };
                    self.fc_set(to, c);
                }
                self.field_insert(f, "");
            }
            "enter" if f == Field::Agent && shift => self.field_insert(f, "\n"),
            "enter" if f == Field::Find && ks.modifiers.shift => self.find_step(-1, false),
            "enter" if f == Field::AiEdit => self.ai_edit_run(cx),
            "enter" => self.submit_field(f),
            "tab" if finding && self.find_replace => {
                self.field = Some(if f == Field::Find {
                    Field::Replace
                } else {
                    Field::Find
                });
            }
            "f3" if finding => self.find_step(if ks.modifiers.shift { -1 } else { 1 }, false),
            _ => {
                let Some(ch) = ks.key_char.as_deref() else {
                    return Some(true); // arrows and the like do nothing here
                };
                // With a file open, typed text arrives through the input handler.
                if self.active_tab().is_some_and(|t| t.buf().is_some()) {
                    return Some(false);
                }
                self.field_insert(f, ch);
            }
        }
        Some(true)
    }

    /// Opens a file with the cursor at `row` and byte column `col`.
    fn open_at(&mut self, path: PathBuf, row: usize, col: usize) {
        self.remember();
        self.open(path);
        self.field = None;
        if let Some(b) = self.buf_mut() {
            let col = b
                .lines
                .get(row)
                .map_or(0, |l| l.text[..col.min(l.text.len())].chars().count());
            b.move_to(Pos { row, col }, false);
            self.reveal_cursor();
        }
    }

    fn git_do(&mut self, r: Result<(), String>) {
        if let Err(e) = r {
            self.status = Some(e.into());
        }
        self.git = git::status(&self.root);
        self.blame = None;
    }

    /// Has the user's coding agent write a commit message for the staged changes (or
    /// all of them when nothing is staged) into the message box.
    fn ai_commit(&mut self, cx: &mut Context<Self>) {
        if self.commit_ai.is_some() {
            return;
        }
        let Some((p, exe, model)) = self.ai_agent() else {
            self.status = Some("AI commit messages come from your coding agent: install and sign in to one in Settings, Agents".into());
            return;
        };
        let root = self.root.clone();
        self.status = Some(format!("{} is writing a commit message…", p.name()).into());
        let task = cx.background_executor().spawn(async move {
            let staged = git::git(&root, &["diff", "--cached", "--stat", "--patch"]).unwrap_or_default();
            let diff = if staged.trim().is_empty() { git::git(&root, &["diff", "--stat", "--patch"]).unwrap_or_default() } else { staged };
            if diff.trim().is_empty() {
                return Err("There are no changes to describe".to_string());
            }
            // ponytail: the diff is cut at 20k characters; big changes get their start only.
            let diff: String = diff.chars().take(20_000).collect();
            let recent = git::git(&root, &["log", "-8", "--format=%s"]).unwrap_or_default();
            let prompt = format!(
                "Write a git commit message for the diff below. Reply with the message only: a subject line of at most 72 characters in the imperative mood, then, only if the change needs it, a blank line and a short body. No quotes, no code fences, no preamble. Match the style of these recent subjects:\n{recent}\nDiff:\n{diff}"
            );
            agent::ask(p, &exe, &root, &model, &prompt).map(|s| agent::unfence(&s))
        });
        self.commit_ai = Some(cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                this.commit_ai = None;
                match r {
                    Ok(m) if !m.is_empty() => {
                        this.commit_msg = m;
                        this.field = Some(Field::Commit);
                        this.status = None;
                    }
                    Ok(_) => this.status = Some("The agent gave no message".into()),
                    Err(e) => this.status = Some(format!("No commit message: {e}").into()),
                }
                cx.notify();
            });
        }));
    }

    /// Looks for tests again every 10 s while the Run panel shows.
    fn tests_tick(&mut self, cx: &mut Context<Self>) -> bool {
        if self.panel != Panel::Debug || self.tests_task.is_some() || self.no_folder || self.tests_at.is_some_and(|t| t.elapsed().as_secs() < 10) {
            return false;
        }
        self.tests_at = Some(Instant::now());
        let root = self.root.clone();
        // ponytail: walks and reads the test files each time; a watcher would do less.
        let task = cx.background_executor().spawn(async move { testing::find(&root, &walk(&root)) });
        self.tests_task = Some(cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                this.tests_task = None;
                if this.tests != found {
                    this.tests = found;
                    cx.notify();
                }
            });
        }));
        false
    }

    /// Ctrl+I: asks what to change in the selection, or what to write at the caret.
    fn ai_edit_open(&mut self) {
        if self.active_tab().and_then(Tab::buf).is_none_or(|b| b.readonly) {
            return;
        }
        self.ai_edit.clear();
        self.field = Some(Field::AiEdit);
    }

    /// Sends the Ctrl+I request with the file around it; the answer replaces the
    /// selection as one undo step.
    fn ai_edit_run(&mut self, cx: &mut Context<Self>) {
        let ask = self.ai_edit.trim().to_string();
        if ask.is_empty() || self.ai_edit_task.is_some() {
            return;
        }
        let Some((p, exe, model)) = self.ai_agent() else {
            self.status = Some("AI edits come from your coding agent: install and sign in to one in Settings, Agents".into());
            return;
        };
        let (Some(path), Some(b)) = (self.active_tab().and_then(Tab::path).map(Path::to_path_buf), self.active_tab().and_then(Tab::buf)) else {
            return;
        };
        let (a, z) = b.sel().unwrap_or((b.cur, b.cur));
        let last = b.lines.len() - 1;
        let end = Pos { row: last, col: b.lines[last].text.chars().count() };
        let picked = b.slice(a, z);
        let before = b.slice(Pos { row: 0, col: 0 }, a);
        let after = b.slice(z, end);
        let edits = b.edits;
        // ponytail: 12k characters before and 8k after; enough for most files.
        let before: String = before.chars().rev().take(12_000).collect::<Vec<_>>().into_iter().rev().collect();
        let after: String = after.chars().take(8_000).collect();
        let name = path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let prompt = if a == z {
            format!("You are editing {name}. Write the code to insert at <cursor/>: {ask}\nReply with only that code, ready to insert, indented to fit: no explanation, no code fences. Do not change or repeat any other code.\n\n{before}<cursor/>{after}")
        } else {
            format!("You are editing {name}. Change the code between <selection> and </selection>: {ask}\nReply with only the new code that replaces the selection, indented like it: no explanation, no code fences. Do not repeat code outside the selection.\n\n{before}<selection>{picked}</selection>{after}")
        };
        let root = self.root.clone();
        let task = cx.background_executor().spawn(async move { agent::ask(p, &exe, &root, &model, &prompt).map(|s| agent::code_reply(&s)) });
        self.ai_edit_task = Some(cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                this.ai_edit_task = None;
                this.field = None;
                let mut code = match r {
                    Ok(c) if !c.trim().is_empty() => c,
                    Ok(_) => return this.status = Some("The agent gave no code".into()),
                    Err(e) => return this.status = Some(format!("No AI edit: {e}").into()),
                };
                if picked.ends_with('\n') && !code.ends_with('\n') {
                    code.push('\n');
                }
                let buf = this.tabs.iter_mut().find(|t| t.path() == Some(&path)).and_then(|t| match &mut t.doc {
                    Doc::File { buf, .. } => Some(buf),
                    _ => None,
                });
                let Some(b) = buf.filter(|b| b.edits == edits) else {
                    return this.status = Some("The file changed while the agent worked, so nothing was replaced".into());
                };
                b.replace_text(a, z, &code);
                let n = code.split('\n').count();
                let tail = code.rsplit('\n').next().unwrap_or("").chars().count();
                let to = if n == 1 { Pos { row: a.row, col: a.col + tail } } else { Pos { row: a.row + n - 1, col: tail } };
                b.select(a, to);
                this.status = Some("AI edit done; Ctrl+Z undoes it".into());
                cx.notify();
            });
        }));
    }

    /// The box Ctrl+I opens.
    fn ai_edit_bar(&self, cx: &mut Context<Self>) -> Div {
        let label = if self.ai_edit_task.is_some() {
            let who = self.ai_agent().map_or("The agent", |(p, ..)| p.name());
            format!("{who} is working on it · Esc to stop")
        } else if self.active_tab().and_then(Tab::buf).is_some_and(|b| b.sel().is_some()) {
            "Edit the selection with AI · Enter to send, Esc to cancel".to_string()
        } else {
            "Write code at the cursor with AI · Enter to send, Esc to cancel".to_string()
        };
        div()
            .absolute()
            .top(u(8.))
            .right(u(16.))
            .w(u(420.))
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
            .child(label)
            .child(self.text_field("ai-edit", Field::AiEdit, "Describe the change", cx))
    }

    fn commit(&mut self) {
        let msg = self.commit_msg.trim().to_string();
        if msg.is_empty() || !self.git.changes.iter().any(|c| c.staged.is_some()) {
            return;
        }
        match git::commit(&self.root, &msg) {
            Ok(summary) => {
                self.status = Some(summary.into());
                self.commit_msg.clear();
                self.field = None;
            }
            Err(e) => self.status = Some(e.into()),
        }
        self.git = git::status(&self.root);
        self.blame = None;
    }

    /// Runs git with `args` off the UI thread ("Pulling…", then "Pulled"); `push_after`
    /// pushes when it worked (Sync).
    fn git_bg(&mut self, args: &'static [&'static str], busy: &str, done: &'static str, push_after: bool, cx: &mut Context<Self>) {
        let root = self.root.clone();
        self.status = Some(busy.to_string().into());
        let task = cx.background_executor().spawn(async move { git::git(&root, args) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                this.status = Some(match &r {
                    Ok(_) => done.into(),
                    Err(e) => e.clone().into(),
                });
                this.git = git::status(&this.root);
                if r.is_ok() && push_after {
                    this.push(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A Source control menu row or button: `i` is the change it is about.
    /// The Source control rows in the order shown: (kind, path), kind 2 merge conflict,
    /// 0 staged, 1 changed.
    fn git_rows(&self) -> Vec<(u8, String)> {
        [2u8, 0, 1]
            .into_iter()
            .flat_map(|k| {
                self.git
                    .changes
                    .iter()
                    .filter(move |c| match k {
                        2 => c.conflict(),
                        0 => c.staged.is_some() && !c.conflict(),
                        _ => c.unstaged.is_some() && !c.conflict(),
                    })
                    .map(move |c| (k, c.path.clone()))
            })
            .collect()
    }

    /// Keys in the Source control list: Up and Down move (Shift adds), Space stages or
    /// unstages, Enter opens the file, Delete discards, Esc leaves.
    fn git_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let ks = &ev.keystroke;
        let m = &ks.modifiers;
        if m.control || m.alt || m.platform {
            return false;
        }
        let rows = self.git_rows();
        let cur = self.git_sel.last().and_then(|k| rows.iter().position(|r| r == k));
        let ix = |this: &Self| this.git_sel.last().and_then(|k| this.git.changes.iter().position(|c| c.path == k.1)).map(|i| i as u16);
        match ks.key.as_str() {
            "up" | "down" if !rows.is_empty() => {
                let i = match (cur, ks.key.as_str()) {
                    (None, _) => 0,
                    (Some(i), "up") => i.saturating_sub(1),
                    (Some(i), _) => (i + 1).min(rows.len() - 1),
                };
                let key = rows[i].clone();
                let at = rows.iter().filter(|r| r.0 == key.0).position(|r| *r == key).unwrap_or(0);
                if m.shift {
                    self.git_sel.retain(|k| *k != key);
                    self.git_sel.push(key);
                } else {
                    self.git_sel = vec![key.clone()];
                    self.git_anchor = Some((key.0, at));
                    if key.0 == 2 {
                        self.open(self.root.join(&key.1));
                    } else {
                        self.open_diff(&key.1);
                    }
                }
            }
            "space" => {
                let (Some(k), Some(i)) = (self.git_sel.last().cloned(), ix(self)) else { return true };
                let at = cur.unwrap_or(0);
                self.git_act(if k.0 == 0 { GitAct::Unstage } else { GitAct::Stage }, i, window, cx);
                // The keyboard stays on the list, on the row now in that place.
                let rows = self.git_rows();
                self.git_sel = rows.get(at.min(rows.len().saturating_sub(1))).cloned().into_iter().collect();
            }
            "enter" => {
                if let Some(i) = ix(self) {
                    self.git_act(GitAct::OpenFile, i, window, cx);
                }
            }
            "delete" => {
                if let (Some(k), Some(i)) = (self.git_sel.last().cloned(), ix(self))
                    && k.0 == 1
                {
                    self.git_act(GitAct::Discard, i, window, cx);
                }
            }
            "escape" => {
                self.git_sel.clear();
                self.git_focus = false;
            }
            _ => {
                self.git_focus = false;
                return false;
            }
        }
        true
    }

    fn git_act(&mut self, a: GitAct, i: u16, _window: &mut Window, cx: &mut Context<Self>) {
        let c = self.git.changes.get(i as usize).cloned();
        let ok = |r: Result<String, String>| r.map(drop);
        // Stage, unstage and discard take every picked row when this one is among them.
        let many: Vec<git::Change> = match &c {
            Some(c) if self.git_sel.len() > 1 && self.git_sel.iter().any(|k| k.1 == c.path) => {
                self.git.changes.iter().filter(|x| self.git_sel.iter().any(|k| k.1 == x.path)).cloned().collect()
            }
            _ => c.iter().cloned().collect(),
        };
        match a {
            GitAct::OpenChanges => c.inspect(|c| self.open_diff(&c.path)).map_or((), drop),
            GitAct::OpenFile => {
                if let Some(c) = c {
                    self.open(self.root.join(&c.path));
                }
            }
            GitAct::Stage | GitAct::Unstage => {
                let r = many.iter().try_for_each(|c| match a {
                    GitAct::Stage => git::stage(&self.root, &c.path),
                    _ => git::unstage(&self.root, &c.path),
                });
                self.git_sel.clear();
                self.git_do(r);
            }
            GitAct::History => {
                if let Some(c) = c {
                    self.history_file = Some(c.path);
                    self.show_panel(Panel::History);
                }
            }
            GitAct::Ignore => c.map_or((), |c| self.git_do(git::ignore(&self.root, &c.path))),
            GitAct::Reveal => self.tree_act(TreeAct::Reveal, c.map(|c| self.root.join(c.path)), cx),
            GitAct::CopyPath => {
                if let Some(c) = c {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.root.join(c.path).display().to_string()));
                }
            }
            GitAct::Discard | GitAct::DiscardAll => {
                let list: Vec<git::Change> = match a {
                    GitAct::Discard => many.into_iter().filter(|c| c.unstaged.is_some() && !c.conflict()).collect(),
                    _ => self.git.changes.iter().filter(|c| c.unstaged.is_some() && !c.conflict()).cloned().collect(),
                };
                if list.is_empty() {
                    return;
                }
                let msg = match list.as_slice() {
                    [c] => format!("Discard the changes to {}?", c.path),
                    v => format!("Discard the changes to {} files?", v.len()),
                };
                let new = list.iter().any(|c| c.unstaged == Some('U'));
                let detail = if new { "Changes are lost; new files go to the bin." } else { "These changes are lost." };
                self.ask(msg, Some(detail), vec!["Discard", "Cancel"], true, cx, move |this, answer, _, _| {
                    if answer == 0 {
                        let r = list.iter().try_for_each(|c| git::discard(&this.root, c));
                        this.git_sel.clear();
                        this.git_do(r);
                    }
                });
            }
            GitAct::Pull => self.git_bg(&["pull"], "Pulling…", "Pulled", false, cx),
            GitAct::Fetch => self.git_bg(&["fetch", "--prune"], "Fetching…", "Fetched", false, cx),
            GitAct::Sync => self.git_bg(&["pull"], "Pulling…", "Pulled", true, cx),
            GitAct::Push => self.push(cx),
            GitAct::StageAll => self.git_do(git::stage_all(&self.root)),
            GitAct::UnstageAll => self.git_do(ok(git::git(&self.root, &["reset", "-q"]))),
            GitAct::Amend => {
                let msg = self.commit_msg.trim().to_string();
                let r = if msg.is_empty() {
                    git::git(&self.root, &["commit", "--amend", "--no-edit"])
                } else {
                    git::git(&self.root, &["commit", "--amend", "-m", &msg])
                };
                if r.is_ok() {
                    self.commit_msg.clear();
                    self.status = Some("Amended the last commit".into());
                }
                self.git_do(ok(r));
            }
            GitAct::UndoCommit => {
                // Its message comes back to the box, its changes stay staged.
                let msg = git::git(&self.root, &["log", "-1", "--format=%B"]).unwrap_or_default();
                let r = git::git(&self.root, &["reset", "--soft", "HEAD~1"]);
                if r.is_ok() {
                    self.commit_msg = msg.trim().to_string();
                    self.status = Some("Undid the last commit; its changes are staged".into());
                }
                self.git_do(ok(r));
            }
            GitAct::Stash => {
                let r = git::git(&self.root, &["stash", "push", "-u"]);
                self.git_do(ok(r));
            }
            GitAct::StashPop => {
                let r = git::git(&self.root, &["stash", "pop"]);
                self.git_do(ok(r));
            }
        }
    }

    fn push(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        self.status = Some("Pushing…".into());
        let task = cx
            .background_executor()
            .spawn(async move { git::push(&root) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                this.status = Some(match &r {
                    Ok(()) => "Pushed".into(),
                    Err(e) => e.clone().into(),
                });
                this.git = git::status(&this.root);
                cx.notify();
            });
        })
        .detach();
    }

    /// Commands matching what follows the palette's ">", in list order until something is typed.
    fn palette_results(&self, query: &str) -> Vec<(Cmd, SharedString, Vec<usize>)> {
        let cargo = self.root.join("Cargo.toml").exists();
        let mut hits: Vec<(u32, Cmd, SharedString, Vec<usize>)> = COMMANDS
            .iter()
            .filter(|c| c.0 != Cmd::Palette && (c.0 != Cmd::CargoRun || cargo))
            .filter_map(|c| fuzzy::score(query.trim(), c.2).map(|(s, p)| (s, c.0, c.2.into(), p)))
            .collect();
        // What the installed extensions add.
        hits.extend(self.exthost.commands.iter().enumerate().filter_map(|(i, (_, title))| {
            fuzzy::score(query.trim(), title).map(|(s, p)| (s, Cmd::Ext(i as u16), title.clone().into(), p))
        }));
        if !query.trim().is_empty() {
            hits.sort_by_key(|h| h.0);
        }
        hits.into_iter().map(|(_, c, l, p)| (c, l, p)).collect()
    }

    /// Go to file, or the command palette when `prefix` is ">".
    fn open_quick_open(&mut self, prefix: &str) {
        if self.files.is_empty() {
            self.files = self.walk_all();
        }
        self.popover = Popover::QuickOpen {
            query: prefix.into(),
            sel: 0,
        };
    }

    // ---------- keyboard ----------

    /// Every key press lands here: recording a shortcut, then popovers, then
    /// shortcuts from the keymap, then the shortcuts list or the editor.
    /// Unhandled presses that type a character go on to the input handler.
    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.modifiers.secondary(cx)
            && ev.keystroke.key == "c"
            && let Some(t) = self.hover_selection()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(t));
            cx.stop_propagation();
            return;
        }
        self.hide_hover();
        if let Some(c) = &self.confirm {
            // A question is open: Enter takes the first answer, Esc the last; nothing else gets through.
            let last = c.buttons.len() - 1;
            match ev.keystroke.key.as_str() {
                "enter" => self.answer(0, window, cx),
                "escape" => self.answer(last, window, cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        let handled = if self.shortcuts.recording && self.on_shortcuts_tab() {
            self.record_key(ev);
            true
        } else if self.popover_key(ev, window, cx) {
            true
        } else if let Some(h) = (self.popover == Popover::None && self.term_active())
            .then(|| self.term_key(ev, cx))
            .flatten()
        {
            h
        } else if let Some(h) = (self.popover == Popover::None)
            .then(|| self.field_key(ev, cx))
            .flatten()
        {
            h
        } else if self.popover == Popover::None && self.field.is_none() && self.tree_focus && self.tree_key(ev, cx) {
            true
        } else if self.popover == Popover::None && self.field.is_none() && self.git_focus && self.panel == Panel::Git && self.git_key(ev, window, cx) {
            true
        } else if let Some(s) = keymap::stroke(&ev.keystroke)
            && self.keymap_key(s, window, cx)
        {
            true
        } else if self.popover != Popover::None {
            // Swallow everything but typing, which goes on to the input handler and the query.
            let m = &ev.keystroke.modifiers;
            ev.keystroke.key_char.is_none() || m.control || m.alt
        } else if self.on_shortcuts_tab() {
            self.shortcuts_key(ev.keystroke.key.as_str())
        } else if self.on_settings_tab() {
            self.settings_key(ev.keystroke.key.as_str())
        } else {
            self.editor_key(ev)
        };
        if handled {
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Runs the command bound to this press, or to this press after a chord's first one.
    fn keymap_key(&mut self, stroke: String, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let pending = self.pending_chord.take();
        let seq = match &pending {
            Some(p) => format!("{p} {stroke}"),
            None => stroke,
        };
        if let Some(cmd) = self.keymap.lookup(&seq) {
            if pending.is_some() {
                self.status = None;
            }
            self.run(cmd, window, cx);
        } else if self.keymap.is_prefix(&seq) {
            self.status = Some(
                format!(
                    "{} pressed. Waiting for the next key…",
                    keymap::pretty(&seq)
                )
                .into(),
            );
            self.pending_chord = Some(seq);
        } else if let Some(ran) = self.ext_key(&seq) {
            // An extension's shortcut (KI's own win), or the first press of one of its chords.
            if ran {
                self.status = None;
            } else {
                self.status = Some(format!("{} pressed. Waiting for the next key…", keymap::pretty(&seq)).into());
                self.pending_chord = Some(seq);
            }
        } else if pending.is_some() {
            self.status = Some(format!("{} is not a shortcut", keymap::pretty(&seq)).into());
        } else {
            return false;
        }
        true
    }

    fn popover_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = ev.keystroke.key.as_str();
        let plain = !ev.keystroke.modifiers.control && !ev.keystroke.modifiers.alt;
        if key == "escape" && self.agent_pick_shut() {
            return true;
        }
        if key == "escape" && (self.ctx_menu.is_some() || self.dock_more) {
            (self.ctx_menu, self.dock_more) = (None, false);
            return true;
        }
        if key == "escape" && self.popover != Popover::None {
            self.popover = Popover::None;
            return true;
        }
        if let Popover::Menu { menu, sel } = self.popover {
            let n = MENUS.len();
            let to = |menu, sel| Popover::Menu { menu, sel };
            match (key, sel) {
                ("down", None) => self.popover = to((menu + 1) % n, None),
                ("up", None) => self.popover = to((menu + n - 1) % n, None),
                ("right" | "enter" | "space", None) => self.open_menu(menu),
                ("down", Some(i)) => self.popover = to(menu, Some(self.menu_step(menu, i, 1))),
                ("up", Some(i)) => self.popover = to(menu, Some(self.menu_step(menu, i, -1))),
                ("left", Some(_)) => self.popover = to(menu, None),
                ("enter" | "space", Some(i)) => {
                    if let Some(cmd) = MENUS[menu].1[i].filter(|&c| self.enabled(c)) {
                        self.run(cmd, window, cx);
                    }
                }
                _ => return false,
            }
            return true;
        }
        // Alt and a menu's first letter opens it (Alt F for File).
        let m = &ev.keystroke.modifiers;
        if m.alt && !m.control && !m.shift && self.popover == Popover::None {
            if let Some(i) = MENUS
                .iter()
                .position(|(name, _)| name[..1].eq_ignore_ascii_case(key))
            {
                self.open_menu(i);
                return true;
            }
        }
        if matches!(self.popover, Popover::Pick { .. }) {
            return self.pick_key(ev, window, cx);
        }
        let len = match &self.popover {
            Popover::None | Popover::Menu { .. } | Popover::Pick { .. } => return false,
            Popover::Project { .. } => self.project_items().len(),
            Popover::QuickOpen { query, .. } if is_symbol_query(query) => {
                self.symbol_results(query).len()
            }
            Popover::QuickOpen { query, .. } if query.starts_with('~') => {
                self.branch_results(&query[1..]).len()
            }
            Popover::QuickOpen { query, .. } => match query.strip_prefix('>') {
                Some(q) => self.palette_results(q).len(),
                None => self.quick_open_results(query).len(),
            },
        };
        // With a file open, the editor's input handler delivers typed characters.
        let has_input = self.active_tab().is_some_and(|t| t.buf().is_some());
        let mut chosen = None;
        match &mut self.popover {
            Popover::Project { sel } | Popover::QuickOpen { sel, .. } if key == "down" => {
                *sel = (*sel + 1).min(len.saturating_sub(1));
                self.qo_scroll.scroll_to_item(*sel);
            }
            Popover::Project { sel } | Popover::QuickOpen { sel, .. } if key == "up" => {
                *sel = sel.saturating_sub(1);
                self.qo_scroll.scroll_to_item(*sel);
            }
            Popover::Project { sel } | Popover::QuickOpen { sel, .. } if key == "enter" => {
                chosen = Some(*sel)
            }
            Popover::QuickOpen { query, sel } if key == "backspace" => {
                query.pop();
                *sel = 0;
            }
            // Characters for the query arrive through the input handler when the editor
            // has one; without it (no file open) they are taken from the key press.
            Popover::QuickOpen { query, sel } if plain && !has_input => {
                let Some(ch) = ev.keystroke.key_char.as_deref() else {
                    return false;
                };
                query.push_str(ch);
                *sel = 0;
            }
            _ => return false,
        }
        if let Some(i) = chosen {
            match &self.popover {
                Popover::Project { .. } => {
                    if let Some(a) = self.project_items().get(i).map(|x| x.0) {
                        self.run(a, window, cx);
                    }
                }
                Popover::QuickOpen { query, .. } if is_symbol_query(query) => {
                    if let Some((s, _)) = self.symbol_results(query).get(i) {
                        self.go_to_symbol(*s);
                    }
                }
                Popover::QuickOpen { query, .. } if query.starts_with('~') => {
                    if let Some((b, create)) = self.branch_results(&query[1..]).into_iter().nth(i) {
                        self.choose_branch(&b, create);
                    }
                }
                Popover::QuickOpen { query, .. } if query.starts_with(':') => {
                    if let Some((row, col)) = line_target(&query[1..]) {
                        self.popover = Popover::None;
                        if let Some(b) = self.buf_mut() {
                            let row = row.min(b.lines.len() - 1);
                            let col = col.min(b.lines[row].len());
                            b.move_to(Pos::new(row, col), false);
                        }
                        self.reveal_cursor();
                    }
                }
                Popover::QuickOpen { query, .. } if query.starts_with('>') => {
                    if let Some((cmd, ..)) = self.palette_results(&query[1..]).into_iter().nth(i) {
                        self.run(cmd, window, cx);
                    }
                }
                Popover::QuickOpen { query, .. } => {
                    if let Some((rel, _)) = self.quick_open_results(query).into_iter().nth(i) {
                        let path = self.root.join(rel);
                        self.popover = Popover::None;
                        self.open(path);
                    }
                }
                Popover::None | Popover::Menu { .. } | Popover::Pick { .. } => {}
            }
        }
        true
    }

    /// Movement and editing keys. Typed characters are not handled here: they reach
    /// the input handler (see `EntityInputHandler for Ki`), which also serves IMEs.
    fn editor_key(&mut self, ev: &KeyDownEvent) -> bool {
        let ks = &ev.keystroke;
        let (shift, ctrl) = (ks.modifiers.shift, ks.modifiers.control);
        if !ctrl && self.completion_key(ks.key.as_str()) {
            self.reveal_cursor();
            return true;
        }
        if !ctrl && !shift && ((ks.key == "tab" && self.copilot_accept()) || (ks.key == "escape" && self.copilot_dismiss())) {
            return true;
        }
        if ks.key == "escape" && self.find {
            self.close_find();
            return true;
        }
        if (ks.key == "up" || ks.key == "down")
            && !ctrl
            && let Some(p) = self.wrap_vertical(ks.key == "down")
        {
            self.buf_mut().unwrap().move_to(p, shift);
            self.follow_completion();
            self.reveal_cursor();
            return true;
        }
        let Some(b) = self.buf_mut() else {
            return false;
        };
        if b.marked.is_some() {
            return false; // the input method owns the keys while composing
        }
        let key = ks.key.as_str();
        let ours = matches!(
            key,
            "left" | "right" | "up" | "down" | "pageup" | "pagedown" | "home" | "end"
                | "backspace" | "delete" | "enter" | "escape"
        ) || (key == "tab" && !ctrl);
        if !ours {
            return false;
        }
        if key == "escape" && !b.extra.is_empty() {
            b.extra.clear(); // Esc: back to one caret
        } else if (key == "pageup" || key == "pagedown" || (ctrl && (key == "home" || key == "end")))
            && !b.extra.is_empty()
        {
            b.extra.clear(); // big jumps leave the other carets behind
        }
        // Every caret does the same thing.
        b.each(|b| match key {
            "left" if ctrl => b.word(false, shift),
            "right" if ctrl => b.word(true, shift),
            "left" => b.left(shift),
            "right" => b.right(shift),
            "up" => b.vertical(-1, shift),
            "down" => b.vertical(1, shift),
            // ponytail: a page is a fixed 30 lines; measure the viewport if it feels off.
            "pageup" => b.vertical(-30, shift),
            "pagedown" => b.vertical(30, shift),
            "home" if ctrl => b.doc_edge(false, shift),
            "end" if ctrl => b.doc_edge(true, shift),
            "home" => b.home(shift),
            "end" => b.end(shift),
            "backspace" => b.backspace(ctrl),
            "delete" => b.delete(ctrl),
            "enter" => b.newline(),
            "tab" => b.tab_key(shift),
            _ => b.move_to(b.cur, false), // escape
        });
        if b.dirty() {
            self.status = None;
        }
        self.follow_completion();
        self.reveal_cursor();
        true
    }

    // ---------- keyboard shortcuts tab ----------

    fn on_shortcuts_tab(&self) -> bool {
        self.on_settings_tab()
            && self.set_cat == settings::Cat::Shortcuts
            && self.set_query.trim().is_empty()
    }

    fn shortcuts_key(&mut self, key: &str) -> bool {
        let s = &mut self.shortcuts;
        match key {
            "up" | "down" => {
                s.sel = if key == "up" {
                    s.sel.saturating_sub(1)
                } else {
                    (s.sel + 1).min(COMMANDS.len() - 1)
                };
                // Title and description come before the rows, then the notice if shown.
                s.scroll
                    .scroll_to_item(s.sel + 2 + s.notice.is_some() as usize);
            }
            "enter" | "space" => self.start_recording(self.shortcuts.sel),
            "backspace" | "delete" => {
                let cmd = COMMANDS[s.sel].0;
                if let Some(last) = self.keymap.get(cmd).last().cloned() {
                    self.keymap.remove(cmd, &last);
                    self.save_keymap(None);
                }
            }
            _ => return false,
        }
        true
    }

    fn start_recording(&mut self, i: usize) {
        let s = &mut self.shortcuts;
        s.sel = i;
        s.recording = true;
        s.keys.clear();
        s.notice = None;
    }

    /// While recording: one press, or two for a chord. Enter saves, Esc cancels.
    fn record_key(&mut self, ev: &KeyDownEvent) {
        let s = &mut self.shortcuts;
        match ev.keystroke.key.as_str() {
            "escape" => {
                s.recording = false;
                return;
            }
            "enter" if !s.keys.is_empty() && !ev.keystroke.modifiers.control => {
                return self.finish_recording();
            }
            _ => {}
        }
        let Some(stroke) = keymap::stroke(&ev.keystroke) else {
            return; // a modifier on its own: wait for the real key
        };
        if s.keys.is_empty() && !keymap::bindable(&stroke) {
            s.notice = Some(
                "Start with Ctrl, Alt or Win and a key, or an F key, so typing still works.".into(),
            );
            return;
        }
        s.notice = None;
        s.keys.push(stroke);
        if s.keys.len() == 2 {
            self.finish_recording();
        }
    }

    fn finish_recording(&mut self) {
        let s = &mut self.shortcuts;
        s.recording = false;
        let keys = std::mem::take(&mut s.keys).join(" ");
        let cmd = COMMANDS[s.sel].0;
        let lost = self.keymap.add(cmd, &keys);
        self.save_keymap(Some((&keys, lost)));
    }

    /// Saves the keymap and says which commands lost `keys`, if any.
    fn save_keymap(&mut self, taken: Option<(&str, Vec<Cmd>)>) {
        let label = |c: &Cmd| COMMANDS.iter().find(|x| x.0 == *c).unwrap().2;
        self.shortcuts.notice = taken
            .filter(|(_, lost)| !lost.is_empty())
            .map(|(keys, lost)| {
                let names: Vec<&str> = lost.iter().map(label).collect();
                format!(
                    "{} is now {}'s. It was removed from {}.",
                    keymap::pretty(keys),
                    label(&COMMANDS[self.shortcuts.sel].0),
                    names.join(", ")
                )
            });
        if let Err(e) = self.keymap.save() {
            self.shortcuts.notice = Some(format!("Could not save shortcuts: {e}"));
        }
    }

    fn reset_shortcuts(&mut self) {
        self.keymap = Keymap::default();
        self.save_keymap(None);
        if self.shortcuts.notice.is_none() {
            self.shortcuts.notice = Some("All shortcuts are back to their defaults.".into());
        }
    }

    // ---------- mouse and scrolling in the editor ----------

    fn code_pos(&self, row: usize, x: Pixels, window: &Window) -> Option<Pos> {
        let t = self.active_tab()?;
        let l = t.buf()?.lines.get(row)?;
        let x = (x - self.code_bounds.get().origin.x - self.gutter_w() + t.hscroll).max(px(0.));
        Some(Pos::new(row, l.col_at_dbyte(caret(window, l).index_at(x))))
    }

    /// Like `code_pos`, but None in the gutter and past the end of the line.
    fn code_over(&self, row: usize, x: Pixels, window: &Window) -> Option<Pos> {
        self.code_over_in(self.active?, row, x, window)
    }

    /// `code_over` for tab `ti`, in whichever pane shows it.
    fn code_over_in(&self, ti: usize, row: usize, x: Pixels, window: &Window) -> Option<Pos> {
        let t = self.tabs.get(ti)?;
        let origin = match self.other_pane(ti) {
            Some(k) if self.active != Some(ti) => self.panes[k].bounds.get().origin.x,
            _ => self.code_bounds.get().origin.x,
        };
        let l = t.buf()?.lines.get(row)?;
        let in_line = x - origin - self.gutter_w() + t.hscroll;
        let shaped = caret(window, l);
        (in_line >= px(0.) && in_line <= shaped.width()).then(|| Pos::new(row, l.col_at_dbyte(shaped.index_at(in_line))))
    }

    /// Right click: the caret goes there, so the menu acts on what was clicked. A selection
    /// under the mouse stays.
    fn code_right_down(&mut self, row: usize, x: Pixels, window: &Window) {
        self.hide_hover();
        self.intel_close_completion();
        let Some(p) = self.code_pos(row, x, window) else { return };
        let Some(b) = self.buf_mut() else { return };
        if !b.sel().is_some_and(|(a, z)| a <= p && p <= z) {
            b.extra.clear();
            b.move_to(p, false);
        }
    }

    fn code_mouse_down(&mut self, row: usize, ev: &MouseDownEvent, dx: Pixels, window: &Window, cx: &mut Context<Self>) {
        self.field = None;
        self.hide_hover();
        self.intel_close_completion();
        let Some(p) = self.code_pos(row, ev.position.x + dx, window) else {
            return;
        };
        self.hunk_card = None;
        let b = self.buf_mut().unwrap();
        if ev.modifiers.alt && ev.click_count == 1 {
            b.add_caret(p);
            return;
        }
        b.extra.clear();
        if ev.modifiers.secondary(cx) && ev.click_count == 1 {
            b.move_to(p, false);
            match self.url_at(p) {
                Some((_, url)) => cx.open_url(&url),
                None => self.go_to_definition(),
            }
            return;
        }
        match ev.click_count {
            2 => b.select_word(p),
            3 => {
                b.move_to(Pos::new(row, 0), false);
                b.move_to(Pos::new(row + 1, 0), true);
                if b.cur.row == row {
                    b.end(true);
                }
            }
            _ => b.move_to(p, ev.modifiers.shift),
        }
        self.dragging = ev.click_count == 1;
    }

    fn code_mouse_drag(&mut self, row: usize, ev: &MouseMoveEvent, dx: Pixels, window: &Window) {
        if !self.dragging || ev.pressed_button != Some(MouseButton::Left) {
            return;
        }
        if let Some(p) = self.code_pos(row, ev.position.x + dx, window) {
            self.buf_mut().unwrap().move_to(p, true);
            self.reveal_cursor();
        }
    }

    /// Width of the code area right of the gutter.
    fn code_view_w(&self) -> Pixels {
        self.code_bounds.get().size.width - self.gutter_w() - self.minimap_w()
    }

    fn minimap_w(&self) -> Pixels {
        if self.settings.on(settings::Key::Minimap) { u(MINIMAP_W) } else { px(0.) }
    }

    /// The focused file's outline at the right edge, with the part on screen marked.
    fn minimap(&self, ti: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.tabs[ti];
        let spans: Vec<(u16, u16)> = t.buf().map_or(vec![], |b| {
            b.lines
                .iter()
                .map(|l| {
                    let indent = l.display.len() - l.display.trim_start().len();
                    (indent.min(400) as u16, l.width.min(400) as u16)
                })
                .collect()
        });
        // Each screen row's file row, so the view box is exact through folds and wrap.
        let to_row: Vec<usize> = match (self.wrap_of(ti), t.buf()) {
            (Some(w), _) => w.segs.iter().map(|s| s.0).collect(),
            (None, Some(b)) => (0..b.screen_len()).map(|i| b.screen_to_row(i)).collect(),
            _ => vec![0],
        };
        let scroll = t.scroll.clone();
        let (view_h, line_px) = (self.code_bounds.get().size.height, u(code_line()));
        let mini = self.mini_bounds.clone();
        div()
            .id("minimap")
            .absolute()
            .top(u(10.))
            .bottom_0()
            .right_0()
            .w(u(MINIMAP_W))
            .cursor_pointer()
            .child(
                canvas(
                    move |b, _, _| mini.set(b),
                    move |b, _, window, _| {
                        let n = spans.len().max(1);
                        let h = f32::from(b.size.height);
                        let lh = (h / n as f32).min(2.);
                        let step = if lh >= 1. { 1 } else { (n as f32 / h).ceil() as usize };
                        let x0 = b.origin.x + px(6.);
                        for i in (0..spans.len()).step_by(step) {
                            let (a, w) = spans[i];
                            if w <= a {
                                continue;
                            }
                            let y = b.origin.y + px(i as f32 * lh);
                            let len = (w - a).min(58) as f32;
                            window.paint_quad(gpui::fill(
                                Bounds::new(point(x0 + px(a.min(58) as f32), y), size(px(len), px((lh * 0.75).max(1.)))),
                                rgba(MINIMAP_LINE),
                            ));
                        }
                        // The file rows on screen, in the same scale as the lines.
                        let offset = -f32::from(scroll.0.borrow().base_handle.offset().y);
                        let first = (offset / f32::from(line_px)).max(0.) as usize;
                        let last = first + (f32::from(view_h) / f32::from(line_px)) as usize;
                        let row = |i: usize| to_row.get(i.min(to_row.len().max(1) - 1)).copied().unwrap_or(0);
                        let (top, end) = (row(first), row(last) + 1);
                        let lh_all = if lh >= 1. { lh } else { h / n as f32 };
                        window.paint_quad(gpui::fill(
                            Bounds::new(
                                point(b.origin.x, b.origin.y + px(top as f32 * lh_all)),
                                size(b.size.width, px(((end - top) as f32 * lh_all).max(8.))),
                            ),
                            rgba(MINIMAP_VIEW),
                        ));
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.minimap_jump(ti, ev.position.y);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    this.minimap_jump(ti, ev.position.y);
                    cx.notify();
                }
            }))
    }

    /// Scrolls tab `ti` so the line under `y` on its minimap is in the middle.
    fn minimap_jump(&mut self, ti: usize, y: Pixels) {
        let b = self.mini_bounds.get();
        let Some(t) = self.tabs.get(ti) else { return };
        let Some(buf) = t.buf() else { return };
        let n = buf.lines.len();
        let h = f32::from(b.size.height).max(1.);
        let lh = (h / n as f32).min(2.);
        let line = ((f32::from(y - b.origin.y) / lh).max(0.) as usize).min(n - 1);
        let item = match self.wrap_of(ti) {
            Some(_) => self.wrap_seg(line, 0).unwrap_or(0),
            None => buf.row_to_screen(line),
        };
        t.scroll.scroll_to_item(item, ScrollStrategy::Center);
    }

    /// Sets the horizontal scroll, kept between 0 and the widest line.
    fn set_hscroll(&mut self, x: Pixels, window: &Window) {
        let (cw, view) = (self.cw, self.code_view_w());
        let Some(t) = self.active.map(|i| &mut self.tabs[i]) else {
            return;
        };
        let Some(b) = t.buf() else { return };
        // ASCII lines are exact in a monospace font; others are measured once per zoom.
        let widest = b
            .lines
            .iter()
            .map(|l| {
                if l.display.is_ascii() {
                    return cw * l.width as f32;
                }
                match l.measured.get() {
                    Some((z, w)) if z == layout_key() => px(w),
                    _ => {
                        let w = shape(window, l).width;
                        l.measured.set(Some((layout_key(), f32::from(w))));
                        w
                    }
                }
            })
            .fold(px(0.), Pixels::max);
        let max = (widest + cw * 4. - view).max(px(0.));
        t.hscroll = x.clamp(px(0.), max);
    }

    /// Shift + wheel, or a sideways trackpad swipe, scrolls sideways.
    fn code_wheel(&mut self, ev: &ScrollEvent, window: &Window) -> bool {
        if self.wrap_fresh() {
            return false;
        }
        let d = ev.delta.pixel_delta(u(code_line()));
        let dx = if d.x != px(0.) {
            d.x
        } else if ev.modifiers.shift {
            d.y
        } else {
            return false;
        };
        let h = self.active_tab().map_or(px(0.), |t| t.hscroll);
        self.set_hscroll(h - dx, window);
        true
    }

    // ---------- smooth scrolling ----------

    /// A scroll handle kept by name, for a list that needs one only to scroll smoothly.
    fn sh(&self, key: &'static str) -> ScrollHandle {
        self.scrolls.borrow_mut().entry(key).or_insert_with(ScrollHandle::new).clone()
    }

    /// `list` (scrolled through `handle`) with mouse-wheel steps eased instead of jumping,
    /// and a scrollbar.
    fn smooth(&self, key: &'static str, handle: ScrollHandle, list: impl IntoElement, cx: &mut Context<Self>) -> Div {
        let bar = self.scrollbar(SharedString::from(format!("bar-{key}")), handle.clone(), cx);
        div().relative().flex_1().min_h_0().min_w_0().flex().flex_col().child(list).child(
            div()
                .id(SharedString::from(format!("smooth-{key}")))
                .absolute()
                .inset_0()
                .on_scroll(cx.listener(move |this, ev: &ScrollEvent, window, cx| {
                    if this.smooth_wheel(key.into(), &handle, ev, window) {
                        cx.stop_propagation();
                        cx.notify();
                    }
                })),
        ).child(bar)
    }

    /// A thin scrollbar over the right edge of the list `handle` scrolls, drawn as it
    /// paints so it follows every scroll; only there when the list runs past its view.
    /// A press on it jumps there, and dragging moves the list.
    fn scrollbar(&self, id: impl Into<ElementId>, handle: ScrollHandle, cx: &mut Context<Self>) -> Stateful<Div> {
        let h = handle.clone();
        div()
            .id(id)
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(u(10.))
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, window, _| {
                        let max = f32::from(h.max_offset().y);
                        let view = f32::from(b.size.height);
                        if max <= 0.5 || view <= 0. {
                            return;
                        }
                        let len = (view * view / (view + max)).clamp(24_f32.min(view), view);
                        let at = (-f32::from(h.offset().y) / max).clamp(0., 1.) * (view - len);
                        let thumb = Bounds::new(point(b.origin.x + px(3.), b.origin.y + px(at)), size(px(5.), px(len)));
                        window.paint_quad(gpui::fill(thumb, rgba(MINIMAP_LINE)).corner_radii(px(2.5)));
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    if handle.max_offset().y <= px(0.5) {
                        return;
                    }
                    cx.stop_propagation();
                    this.smooth.retain(|s| s.1.offset() != handle.offset() || s.1.bounds() != handle.bounds());
                    this.bar_drag = Some(handle.clone());
                    this.bar_to(ev.position.y);
                    cx.notify();
                }),
            )
    }

    /// Moves the dragged scrollbar's list so the spot at height `y` is in view.
    fn bar_to(&self, y: Pixels) {
        let Some(h) = &self.bar_drag else { return };
        let b = h.bounds();
        let max = h.max_offset().y;
        let f = (f32::from(y - b.origin.y) / f32::from(b.size.height).max(1.)).clamp(0., 1.);
        h.set_offset(point(h.offset().x, -max * f));
    }

    /// Starts (or extends) an eased scroll for a mouse wheel step. Trackpads and Shift
    /// (sideways) are left to GPUI: they already move smoothly.
    fn smooth_wheel(&mut self, key: SharedString, handle: &ScrollHandle, ev: &ScrollEvent, window: &Window) -> bool {
        let gpui::ScrollDelta::Lines(l) = ev.delta else { return false };
        let max = handle.max_offset().y;
        if ev.modifiers.shift || l.y == 0. || max <= px(0.) {
            return false;
        }
        let from = self.smooth.iter().find(|s| s.0 == key).map_or(handle.offset().y, |s| s.2);
        let to = (from + window.line_height() * l.y).max(-max).min(px(0.));
        match self.smooth.iter_mut().find(|s| s.0 == key) {
            Some(s) => s.2 = to,
            None => self.smooth.push((key, handle.clone(), to)),
        }
        true // the caller's notify draws a frame, and render keeps them coming
    }

    /// One frame of every eased scroll. True while any is still moving.
    fn smooth_step(&mut self) -> bool {
        self.smooth.retain(|(_, h, to)| {
            let cur = h.offset();
            let to = (*to).max(-h.max_offset().y).min(px(0.));
            let next = cur.y + (to - cur.y) * 0.3;
            let done = (to - next).abs() < px(0.5);
            h.set_offset(point(cur.x, if done { to } else { next }));
            !done
        });
        !self.smooth.is_empty()
    }

    // ---------- sidebar ----------

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .w(u(self.sidebar_w))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .pl(u(8.))
            .pr(u(8.))
            // Drag the right edge to resize; double-click puts the width back.
            .child(
                div()
                    .id("sidebar-resize")
                    .absolute()
                    .top(u(BAR_H))
                    .bottom(u(STATUS_H)) // ends with the editor card
                    .right_0()
                    .w(u(8.))
                    .flex()
                    .justify_center()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .child(
                        div()
                            .w(u(2.))
                            .rounded_full()
                            .h_full()
                            .when(self.side_drag.is_some(), |d| d.bg(rgba(FOCUS)))
                            .when(self.side_drag.is_none(), |d| {
                                d.group_hover("sidebar-resize", |s| s.bg(rgba(LINE_STRONG)))
                            }),
                    )
                    .group("sidebar-resize")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if ev.click_count >= 2 {
                                this.change_setting(settings::Key::SidebarWidth, SIDEBAR_W);
                                this.side_drag = None;
                            } else {
                                this.side_drag = Some((ev.position.x, this.sidebar_w));
                            }
                            cx.notify();
                        }),
                    ),
            )
            // top row: menus, hide sidebar, and room to drag the window
            .child(
                div()
                    .h(u(BAR_H))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(2.))
                    .pl(MAC_LIGHTS)
                    .child(self.menu_button(cx))
                    .child(
                        bar_button("toggle-sidebar", "panel-left")
                            .tooltip(tip("Hide sidebar", self.keys(Cmd::ToggleSidebar)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_sidebar = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .window_control_area(WindowControlArea::Drag),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .px(u(2.))
                            .gap(u(2.))
                            .map(|d| match self.panel {
                                Panel::Files => self.files_panel(d, cx),
                                Panel::Search => self.search_panel(d, cx),
                                Panel::Git => self.git_panel(d, cx),
                                Panel::Extensions => self.extensions_panel(d, cx),
                                Panel::Profile => self.profile_panel(d, cx),
                                Panel::Problems => self.problems_panel(d, cx),
                                Panel::Debug => self.debug_panel(d, cx),
                                Panel::History => self.history_panel(d, cx),
                                Panel::Ext(i) => self.ext_panel(d, i as usize, cx),
                            }),
                    )
                    .child(self.sidebar_dock(cx)),
            )
            .child(self.git_footer(cx))
    }

    /// Under the dock: the branch and what git has to say about it.
    /// The remote button: lists the Remote commands; inside a remote it names it.
    fn remote_chip(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let label = remote::label(&self.root);
        let on = label.is_some();
        div()
            .id("status-remote")
            .h(u(STATUS_H - 6.))
            .px(u(6.))
            .flex()
            .flex_none()
            .items_center()
            .gap(u(5.))
            .rounded(u(R_ROW))
            .cursor_pointer()
            .when(on, |d| d.bg(rgba(ACCENT_SOFT)).text_color(rgba(FOCUS)))
            .hover(|s| s.bg(rgba(ACCENT_LINE)).text_color(rgba(TEXT_STRONG)))
            .child(icon_sized("remote", if on { FOCUS } else { TEXT_2 }, 13.))
            .children(label)
            .tooltip(tip("Open a remote: WSL, SSH, dev container, codespace, or clone a repository", None))
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_quick_open(">Remote: ");
                cx.notify();
            }))
    }

    fn git_footer(&self, cx: &mut Context<Self>) -> Div {
        let changes = self.git.changes.len();
        div()
            .h(u(STATUS_H))
            .flex()
            .flex_none()
            .items_center()
            .gap(u(12.))
            .px(u(6.))
            .text_size(u(TINY_SIZE))
            .text_color(rgba(TEXT_3))
            .child(self.remote_chip(cx))
            .when_some(self.branch.clone(), |d, b| {
                d.child(
                    div()
                        .id("footer-branch")
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap(u(5.))
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgba(TEXT)))
                        .child(icon_sized("git-branch", TEXT_3, 14.))
                        .child(clip(b))
                        .tooltip(tip("Switch branch", None))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_branches();
                            cx.notify();
                        })),
                )
            })
            .when(changes > 0, |d| d.child(format!("{changes} changed")))
            .when_some(self.git.ahead.filter(|&a| a > 0), |d, a| {
                d.child(format!("↑ {a} to push"))
            })
    }

    fn files_panel(&self, d: Div, cx: &mut Context<Self>) -> Div {
        if self.no_folder {
            return d.child(
                div()
                    .px(u(10.))
                    .pt(u(14.))
                    .flex()
                    .flex_col()
                    .gap(u(10.))
                    .text_size(u(SMALL_SIZE))
                    .text_color(rgba(TEXT_2))
                    .child("No folder open")
                    .child(pill_button("side-open", "Open folder…", true).on_click(cx.listener(|this, _, window, cx| {
                        this.run(Cmd::OpenFolder, window, cx);
                        cx.notify();
                    }))),
            );
        }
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
                .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                .when(selected, |d| d.bg(rgba(SELECT)))
        };
        let project_open = matches!(self.popover, Popover::Project { .. });

        d
            // project card -> project popover
            .child(
                div()
                    .id("project")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(10.))
                    .p(u(8.))
                    .mb(u(4.))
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
                            .child(self.project_mark(20.)),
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
                                    .child(clip(self.root_name())),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(u(4.))
                                    .text_size(u(TINY_SIZE))
                                    .text_color(rgba(TEXT_2))
                                    .whitespace_nowrap()
                                    .child(clip_path(self.root.display().to_string())),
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
            // open editors: folded by default, at most six rows tall when open
            .when(!self.tabs.is_empty(), |d| {
                let n = self.tabs.len();
                d.child(
                    section(
                        "Open editors",
                        div()
                            .flex()
                            .items_center()
                            .gap(u(6.))
                            .text_size(u(TINY_SIZE))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(rgba(TEXT_3))
                            .child(n.to_string())
                            .child(icon_sized(if self.open_eds { "chevron-down" } else { "chevron-right" }, TEXT_2, ICON_SM))
                            .into_any_element(),
                    )
                    .id("open-head")
                    .cursor_pointer()
                    .rounded(u(R_ROW))
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_eds = !this.open_eds;
                            cx.notify();
                        })),
                )
                .when(self.open_eds, |d| {
                    d.child(
                        div()
                            .id("open-list")
                            .flex_none()
                            .max_h(u(ROW_H * 6.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .children(self.tabs.iter().enumerate().map(|(i, t)| {
                                row(ElementId::NamedInteger("open".into(), i as u64), self.active == Some(i))
                                    .group("open-row")
                                    .child(if t.path().is_some() {
                                        file_mark(&t.title, TEXT_3)
                                    } else {
                                        icon("settings", TEXT_3).into_any_element()
                                    })
                                    .child(clip(t.title.clone()))
                                    .child(div().flex_1())
                                    .when(t.dirty() || self.ext_tab_dirty(i), |d| d.child(dot().group_hover("open-row", |s| s.invisible())))
                                    .child(
                                        div()
                                            .id(ElementId::NamedInteger("open-x".into(), i as u64))
                                            .size(u(20.))
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .justify_center()
                                            .rounded(u(6.))
                                            .invisible()
                                            .group_hover("open-row", |s| s.visible())
                                            .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                                            .child(icon_sized("x", TEXT_2, 13.))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.request_close(i, window, cx);
                                                cx.notify();
                                            })),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                            this.ctx_menu = Some((Self::tab_menu_items(i), ev.position));
                                            cx.stop_propagation();
                                            cx.notify();
                                        }),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Middle,
                                        cx.listener(move |this, _, window, cx| {
                                            this.request_close(i, window, cx);
                                            cx.notify();
                                        }),
                                    )
                                    .on_drag(DragTab(i, t.title.clone()), |d, _, _, cx| {
                                        let name = d.1.clone();
                                        cx.new(|_| DragGhost(name))
                                    })
                                    .drag_over::<DragTab>(|s, _, _, _| s.bg(rgba(SELECT)))
                                    .on_drop(cx.listener(move |this, d: &DragTab, _, cx| {
                                        this.move_tab(d.0, i);
                                        cx.notify();
                                    }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if i < this.tabs.len() {
                                            this.show_tab(i);
                                            cx.notify();
                                        }
                                    }))
                            })),
                    )
                })
            })
            // files
            .child(section(
                "Files",
                div()
                    .flex()
                    .gap(u(2.))
                    .child(
                        bar_button("files-new", "file-plus")
                            .tooltip(tip("New file", None))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tree_act(TreeAct::NewFile, this.tree_sel.clone(), cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        bar_button("files-new-folder", "folder-plus")
                            .tooltip(tip("New folder", None))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tree_act(TreeAct::NewFolder, this.tree_sel.clone(), cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        bar_button("files-refresh", "refresh")
                            .tooltip(tip("Refresh", None))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tree_refresh();
                                this.files.clear();
                                cx.notify();
                            })),
                    )
                    .child(
                        bar_button("files-collapse", "collapse")
                            .tooltip(tip("Collapse folders", None))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tree_collapse();
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            ))
            .child(
                div()
                    .id("tree-area")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            this.tree_menu = Some((None, ev.position));
                            this.tree_focus = true;
                            cx.notify();
                        }),
                    )
                    .drag_over::<DragEntry>(|s, _, _, _| s.bg(rgba(ACCENT_HOVER)))
                    .on_drop(cx.listener(|this, d: &DragEntry, _, cx| {
                        this.tree_drop(std::slice::from_ref(&d.0), None, false);
                        cx.notify();
                    }))
                    .on_drop(cx.listener(|this, d: &ExternalPaths, _, cx| {
                        this.tree_drop(d.paths(), None, true);
                        cx.notify();
                    }))
                    .child(uniform_list(
                    "tree",
                    self.entries.len() + usize::from(self.tree_new_at().is_some()),
                    cx.processor(move |this, range: Range<usize>, _window, cx| {
                        let open = this
                            .active_tab()
                            .and_then(|t| t.path().map(Path::to_path_buf));
                        let marked = this.tree_sel.clone().or(open.clone());
                        let new_at = this.tree_new_at();
                        range
                            .map(|row| {
                                // The new-name box sits among the rows, before entry `at`.
                                let ix = match new_at {
                                    Some((at, _)) if row == at => return this.tree_name_row(new_at.unwrap().1, cx),
                                    Some((at, _)) if row > at => row - 1,
                                    _ => row,
                                };
                                let e = &this.entries[ix];
                                let renaming = this.field == Some(Field::TreeName)
                                    && this.tree_edit == Some(TreeEdit::Rename(e.path.clone()));
                                if renaming {
                                    return this.tree_name_row(e.depth, cx);
                                }
                                let path = e.path.clone();
                                let cut = this.tree_clip.as_ref().is_some_and(|(p, c)| *c && p.contains(&e.path));
                                let picked = marked.as_ref() == Some(&e.path) || this.tree_more.contains(&e.path);
                                let change = this.tree_change(&e.path, e.is_dir);
                                let lead = if e.is_dir {
                                    let chevron = icon(if e.expanded { "chevron-down" } else { "chevron-right" }, TEXT_2);
                                    match openvsx::folder_icon(&e.name, e.expanded) {
                                        // An icon theme: VS Code's twistie and folder picture.
                                        Some(f) => div()
                                            .flex()
                                            .items_center()
                                            .gap(u(2.))
                                            .child(chevron.size(u(14.)))
                                            .child(img(f).size(u(16.)).flex_none())
                                            .into_any_element(),
                                        None => chevron.into_any_element(),
                                    }
                                } else if openvsx::folder_icon("", false).is_some() {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(u(2.))
                                        .child(div().w(u(14.)).flex_none())
                                        .child(file_mark(&e.name, TEXT_3))
                                        .into_any_element()
                                } else {
                                    file_mark(&e.name, TEXT_3)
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
                                    .text_color(rgba(match change {
                                        _ if cut => TEXT_3,
                                        Some((_, c)) => c,
                                        None if picked => TEXT_STRONG,
                                        None => TEXT,
                                    }))
                                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                                    .when(picked, |d| {
                                        d.bg(rgba(SELECT)).when(this.tree_focus && marked.as_ref() == Some(&e.path), |d| d.border_1().border_color(rgba(FOCUS)))
                                    })
                                    .on_drag(DragEntry(path.clone()), {
                                        let name = e.name.clone();
                                        move |_, _, _, cx| cx.new(|_| DragGhost(name.clone()))
                                    })
                                    .drag_over::<DragEntry>(|s, _, _, _| s.bg(rgba(SELECT)))
                                    .on_drop({
                                        let path = path.clone();
                                        cx.listener(move |this, d: &DragEntry, _, cx| {
                                            this.tree_drop(std::slice::from_ref(&d.0), Some(&path), false);
                                            cx.stop_propagation();
                                            cx.notify();
                                        })
                                    })
                                    .on_drop({
                                        let path = path.clone();
                                        cx.listener(move |this, d: &ExternalPaths, _, cx| {
                                            this.tree_drop(d.paths(), Some(&path), true);
                                            cx.stop_propagation();
                                            cx.notify();
                                        })
                                    })
                                    .on_mouse_down(MouseButton::Right, {
                                        let path = path.clone();
                                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                            // On a picked row the menu acts on all of them.
                                            if let Some(k) = this.tree_more.iter().position(|q| *q == path) {
                                                this.tree_more.remove(k);
                                                if let Some(s) = this.tree_sel.take() {
                                                    this.tree_more.push(s);
                                                }
                                            } else if this.tree_sel.as_ref() != Some(&path) {
                                                this.tree_more.clear();
                                            }
                                            this.tree_sel = Some(path.clone());
                                            this.tree_focus = true;
                                            this.tree_menu = Some((Some(path.clone()), ev.position));
                                            cx.stop_propagation();
                                            cx.notify();
                                        })
                                    })
                                    .when(e.depth == 0 && !this.folders.is_empty(), |d| {
                                        d.font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_STRONG))
                                    })
                                    .child(lead)
                                    .child(clip(e.name.clone()))
                                    .child(div().flex_1())
                                    .when_some(change, |d, (l, _)| {
                                        d.child(div().flex_none().text_size(u(TINY_SIZE)).child(
                                            if e.is_dir {
                                                "•".into()
                                            } else {
                                                l.to_string()
                                            },
                                        ))
                                    })
                                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                                        if this.field == Some(Field::TreeName) {
                                            this.field = None;
                                            this.tree_edit = None;
                                        }
                                        let p = this.entries[ix].path.clone();
                                        let m = ev.modifiers();
                                        this.tree_focus = true;
                                        if m.control || m.platform {
                                            // Ctrl+click picks or drops a row.
                                            if this.tree_sel.as_ref() == Some(&p) {
                                                this.tree_sel = this.tree_more.pop();
                                            } else if let Some(k) = this.tree_more.iter().position(|q| *q == p) {
                                                this.tree_more.remove(k);
                                            } else {
                                                this.tree_more.extend(this.tree_sel.replace(p));
                                            }
                                            cx.notify();
                                            return;
                                        }
                                        let anchor = this.tree_sel.as_ref().and_then(|s| this.entries.iter().position(|e| &e.path == s));
                                        if let (true, Some(a)) = (m.shift, anchor) {
                                            // Shift+click picks every row from the selected one.
                                            let (lo, hi) = (a.min(ix), a.max(ix));
                                            this.tree_more = (lo..=hi).filter(|&i| i != a).map(|i| this.entries[i].path.clone()).collect();
                                            cx.notify();
                                            return;
                                        }
                                        this.tree_more.clear();
                                        this.tree_sel = Some(p);
                                        if ev.click_count() >= 2 {
                                            // A double click keeps the file's tab.
                                            if let Some(a) = this.active {
                                                this.tabs[a].transient = false;
                                            }
                                        } else {
                                            this.click_entry(ix);
                                        }
                                        cx.notify();
                                    }))
                                    .into_any_element()
                            })
                            .collect()
                    }),
                )
                .track_scroll(&self.tree_scroll)
                .flex_1())
                .child(self.scrollbar("tree-bar", self.tree_scroll.0.borrow().base_handle.clone(), cx))
                .child({
                    let h = self.tree_scroll.0.borrow().base_handle.clone();
                    div().id("tree-smooth").absolute().inset_0().on_scroll(cx.listener(move |this, ev: &ScrollEvent, window, cx| {
                        if this.smooth_wheel("tree".into(), &h, ev, window) {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                }),
            )
            .children(self.tree_menu.clone().map(|(target, at)| self.tree_menu_card(target, at, cx)))
    }

    /// Where the new-name box goes: (row before which it sits, its depth).
    fn tree_new_at(&self) -> Option<(usize, usize)> {
        if self.field != Some(Field::TreeName) {
            return None;
        }
        let Some(TreeEdit::New { dir, .. }) = &self.tree_edit else { return None };
        if *dir == self.root {
            return Some((0, 0));
        }
        let i = self.entries.iter().position(|e| &e.path == dir)?;
        Some((i + 1, self.entries[i].depth + 1))
    }

    /// The one-line name box shown in the tree while creating or renaming.
    fn tree_name_row(&self, depth: usize, _cx: &mut Context<Self>) -> AnyElement {
        let folder = matches!(self.tree_edit, Some(TreeEdit::New { folder: true, .. }));
        let lead = if folder {
            icon("chevron-right", TEXT_2).into_any_element()
        } else {
            file_mark(&self.tree_name, TEXT_3)
        };
        div()
            .id("tree-name")
            .w_full()
            .h(u(ROW_H))
            .flex()
            .items_center()
            .gap(u(6.))
            .pl(u(10. + depth as f32 * 14.))
            .pr(u(10.))
            .child(lead)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(u(ROW_H - 4.))
                    .px(u(6.))
                    .flex()
                    .items_center()
                    .rounded(u(4.))
                    .bg(rgba(OVERLAY))
                    .border_1()
                    .border_color(rgba(FOCUS))
                    .text_color(rgba(TEXT_STRONG))
                    .child(clip_path(self.tree_name.clone()))
                    .child(div().w(u(2.)).h(u(16.)).flex_none().bg(rgba(TEXT_STRONG))),
            )
            .into_any_element()
    }

    /// The file tree's right-click menu.
    fn tree_menu_card(&self, target: Option<PathBuf>, at: Point<Pixels>, cx: &mut Context<Self>) -> impl IntoElement {
        let reveal = if cfg!(windows) {
            "Reveal in File Explorer"
        } else if cfg!(target_os = "macos") {
            "Reveal in Finder"
        } else {
            "Open containing folder"
        };
        let root = target.as_ref().is_some_and(|p| self.is_root(p));
        let added = target.as_ref().is_some_and(|p| self.folders.contains(p));
        let on_item = target.is_some() && !root;
        let paste = self.tree_clip.is_some();
        let mut items: Vec<Option<(TreeAct, &str, &str, bool)>> = vec![
            Some((TreeAct::NewFile, "New file…", "", true)),
            Some((TreeAct::NewFolder, "New folder…", "", true)),
            None,
            Some((TreeAct::Cut, "Cut", "Ctrl X", on_item)),
            Some((TreeAct::Copy, "Copy", "Ctrl C", on_item)),
            Some((TreeAct::Paste, "Paste", "Ctrl V", paste)),
            Some((TreeAct::Duplicate, "Duplicate", "Ctrl D", on_item)),
            None,
            Some((TreeAct::Rename, "Rename…", "F2", on_item)),
            Some((TreeAct::Delete, "Delete", "Del", on_item)),
            None,
            Some((TreeAct::CopyPath, "Copy path", "", true)),
            Some((TreeAct::CopyRelPath, "Copy relative path", "", on_item)),
            Some((TreeAct::Reveal, reveal, "", true)),
            Some((TreeAct::Terminal, "Open in terminal", "", true)),
        ];
        if added {
            items.extend([None, Some((TreeAct::RemoveFolder, "Remove folder from workspace", "", true))]);
        }
        deferred(
            anchored().position(at).snap_to_window().child(
                Self::popover_card()
                    .id("tree-menu")
                    .occlude()
                    .min_w(u(240.))
                    .p(u(6.))
                    .text_size(u(SMALL_SIZE))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.tree_menu = None;
                        cx.notify();
                    }))
                    .children(items.into_iter().enumerate().map(|(i, item)| match item {
                        None => div().h_px().mx(u(4.)).my(u(5.)).bg(rgba(LINE)).into_any_element(),
                        Some((act, label, keys, on)) => {
                            let target = target.clone();
                            div()
                                .id(("tree-act", i))
                                .h(u(28.))
                                .px(u(10.))
                                .flex()
                                .items_center()
                                .gap(u(24.))
                                .rounded(u(6.))
                                .text_color(rgba(if on { TEXT } else { TEXT_3 }))
                                .when(on, |d| {
                                    d.cursor_pointer().hover(|s| s.bg(rgba(ACCENT_HOVER))).on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.tree_act(act, target.clone(), cx);
                                            cx.notify();
                                        },
                                    ))
                                })
                                .child(div().flex_1().child(label))
                                .when(!keys.is_empty(), |d| d.child(div().text_color(rgba(TEXT_3)).child(keys)))
                                .into_any_element()
                        }
                    })),
            ),
        )
    }

    // ---------- context menus (editor, tabs, open editors) ----------

    /// The editor's right-click menu: extensions' navigation rows, KI's own, then the
    /// extensions' other rows.
    fn editor_menu_items(&mut self) -> Vec<MenuItem> {
        use MenuItem::{Cmd as C, Sep};
        // Their commands get the file, as in VS Code.
        let file: Vec<serde_json::Value> = self.active_tab().and_then(Tab::path).map(exthost::uri).into_iter().collect();
        self.ext_menu_target(&[], file);
        let mut v = self.ext_menu("editor/context", &[], &|g| g == "navigation");
        if !v.is_empty() {
            v.push(Sep);
        }
        v.extend([
            C(Cmd::GoToDefinition),
            C(Cmd::GoToTypeDefinition),
            C(Cmd::GoToImplementation),
            C(Cmd::FindReferences),
            C(Cmd::ShowCallers),
            C(Cmd::Rename),
            C(Cmd::QuickFix),
            C(Cmd::Format),
            Sep,
            C(Cmd::Cut),
            C(Cmd::Copy),
            C(Cmd::Paste),
            Sep,
            C(Cmd::SelectAll),
            C(Cmd::AddNextOccurrence),
            Sep,
            C(Cmd::SplitEditor),
            C(Cmd::FileHistory),
            C(Cmd::Palette),
        ]);
        let rest = self.ext_menu("editor/context", &[], &|g| g != "navigation");
        if !rest.is_empty() {
            v.push(Sep);
            v.extend(rest);
        }
        v
    }

    fn tab_menu_items(i: usize) -> Vec<MenuItem> {
        use MenuItem::{Sep, Tab};
        vec![
            Tab(TabAct::Close, i),
            Tab(TabAct::CloseOthers, i),
            Tab(TabAct::CloseRight, i),
            Tab(TabAct::CloseSaved, i),
            Tab(TabAct::CloseAll, i),
            Sep,
            Tab(TabAct::SplitRight, i),
            Sep,
            Tab(TabAct::CopyPath, i),
            Tab(TabAct::CopyRelPath, i),
            Tab(TabAct::RevealInTree, i),
            Tab(TabAct::Reveal, i),
        ]
    }

    /// Closes the tabs `pick` chooses, from the right; ones with unsaved changes stay open.
    fn close_where(&mut self, pick: impl Fn(usize, &Tab) -> bool) {
        let mut kept = 0;
        for j in (0..self.tabs.len()).rev() {
            if !pick(j, &self.tabs[j]) {
                continue;
            }
            if self.tabs[j].dirty() || self.ext_tab_dirty(j) {
                kept += 1;
            } else {
                self.close(j);
            }
        }
        if kept > 0 {
            self.status = Some(format!("Kept {kept} with unsaved changes open").into());
        }
    }

    fn tab_act(&mut self, act: TabAct, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        let path = self.tabs[i].path().map(Path::to_path_buf);
        match act {
            TabAct::Close => self.request_close(i, window, cx),
            TabAct::CloseOthers => self.close_where(|j, _| j != i),
            TabAct::CloseRight => self.close_where(|j, _| j > i),
            TabAct::CloseSaved => self.close_where(|_, t| !t.dirty()),
            TabAct::CloseAll => self.close_where(|_, _| true),
            TabAct::SplitRight => self.split_right(Some(i)),
            TabAct::CopyPath => self.tree_act(TreeAct::CopyPath, path, cx),
            TabAct::CopyRelPath => self.tree_act(TreeAct::CopyRelPath, path, cx),
            TabAct::Reveal => self.tree_act(TreeAct::Reveal, path, cx),
            TabAct::RevealInTree => {
                if let Some(p) = path {
                    self.show_panel(Panel::Files);
                    self.show_sidebar = true;
                    if let Some(d) = p.parent() {
                        self.tree_expand(d);
                    }
                    self.tree_sel = Some(p);
                }
            }
        }
    }

    /// Moves tab `from` to where tab `to` is; panes keep their files.
    fn move_tab(&mut self, from: usize, to: usize) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let t = self.tabs.remove(from);
        self.tabs.insert(to, t);
        let map = |x: usize| match x {
            _ if x == from => to,
            _ if from < to && x > from && x <= to => x - 1,
            _ if from > to && x >= to && x < from => x + 1,
            _ => x,
        };
        self.active = self.active.map(map);
        for p in &mut self.panes {
            if p.tab != usize::MAX {
                p.tab = map(p.tab);
            }
        }
    }

    fn ctx_menu_card(&self, items: Vec<MenuItem>, at: Point<Pixels>, cx: &mut Context<Self>) -> impl IntoElement {
        let tab_on = |a: TabAct, i: usize| -> bool {
            let has_path = self.tabs.get(i).is_some_and(|t| t.path().is_some());
            match a {
                TabAct::CloseRight => i + 1 < self.tabs.len(),
                TabAct::CloseOthers | TabAct::SplitRight => self.tabs.len() > 1,
                TabAct::CopyPath | TabAct::CopyRelPath | TabAct::Reveal | TabAct::RevealInTree => has_path,
                _ => true,
            }
        };
        let reveal = if cfg!(windows) {
            "Reveal in File Explorer"
        } else if cfg!(target_os = "macos") {
            "Reveal in Finder"
        } else {
            "Open containing folder"
        };
        deferred(
            anchored().position(at).snap_to_window().child(
                Self::popover_card()
                    .id("ctx-menu")
                    .occlude()
                    .min_w(u(240.))
                    .p(u(6.))
                    .text_size(u(SMALL_SIZE))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.ctx_menu = None;
                        cx.notify();
                    }))
                    .children(items.into_iter().enumerate().map(|(n, item)| {
                        let (label, keys, on): (String, String, bool) = match item {
                            MenuItem::Sep => {
                                return div().h_px().mx(u(4.)).my(u(5.)).bg(rgba(LINE)).into_any_element();
                            }
                            MenuItem::Cmd(c) => (
                                keymap::COMMANDS.iter().find(|x| x.0 == c).map_or("", |x| x.2).to_string(),
                                self.keys(c).unwrap_or_default(),
                                self.enabled(c),
                            ),
                            MenuItem::Ext(i) => {
                                let (l, k) = self.ext_menu_row(i);
                                (l, k, true)
                            }
                            MenuItem::Term(a) => (
                                match a {
                                    TermAct::Copy => "Copy",
                                    TermAct::Paste => "Paste",
                                    TermAct::SelectAll => "Select all",
                                    TermAct::Clear => "Clear",
                                }
                                .to_string(),
                                match a {
                                    TermAct::Copy => "Ctrl C",
                                    TermAct::Paste => "Ctrl V",
                                    TermAct::Clear => "Ctrl L",
                                    TermAct::SelectAll => "",
                                }
                                .to_string(),
                                a != TermAct::Copy || self.term_sel_range().is_some() || self.term_isel().is_some(),
                            ),
                            MenuItem::Git(a, _) => (
                                match a {
                                    GitAct::OpenChanges => "Open changes",
                                    GitAct::OpenFile => "Open file",
                                    GitAct::Stage => "Stage",
                                    GitAct::Unstage => "Unstage",
                                    GitAct::Discard => "Discard changes",
                                    GitAct::Ignore => "Add to .gitignore",
                                    GitAct::Reveal => reveal,
                                    GitAct::CopyPath => "Copy path",
                                    GitAct::Pull => "Pull",
                                    GitAct::Push => "Push",
                                    GitAct::Fetch => "Fetch",
                                    GitAct::Sync => "Sync (pull, then push)",
                                    GitAct::StageAll => "Stage all changes",
                                    GitAct::UnstageAll => "Unstage all",
                                    GitAct::DiscardAll => "Discard all changes",
                                    GitAct::Amend => "Commit staged, amending the last commit",
                                    GitAct::UndoCommit => "Undo last commit",
                                    GitAct::Stash => "Stash changes",
                                    GitAct::StashPop => "Pop latest stash",
                                    GitAct::History => "File history",
                                }
                                .to_string(),
                                String::new(),
                                true,
                            ),
                            MenuItem::Eol(crlf) => {
                                let now = self.active_tab().and_then(Tab::buf).is_some_and(|b| b.crlf == crlf);
                                (format!("{}{}", if crlf { "CRLF (Windows)" } else { "LF (macOS, Linux)" }, if now { "  (now)" } else { "" }), String::new(), !now)
                            }
                            MenuItem::Enc(i) => {
                                let e = ENCODINGS[i as usize];
                                let now = self.active_tab().and_then(Tab::buf).is_some_and(|b| b.encoding == e);
                                (format!("Save as {e}{}", if now { "  (now)" } else { "" }), String::new(), !now)
                            }
                            MenuItem::Bp(a) => (
                                ["Edit condition…", "Edit log message…", "Remove breakpoint"][a as usize].to_string(),
                                String::new(),
                                true,
                            ),
                            MenuItem::Gh(a) => (
                                match a {
                                    GhAct::Open => "Open on GitHub",
                                    GhAct::Diff => "View changes",
                                    GhAct::Checkout => "Check out (in the terminal)",
                                    GhAct::CopyLink => "Copy link",
                                }
                                .to_string(),
                                String::new(),
                                true,
                            ),
                            MenuItem::Tab(a, i) => (
                                match a {
                                    TabAct::Close => "Close",
                                    TabAct::CloseOthers => "Close others",
                                    TabAct::CloseRight => "Close to the right",
                                    TabAct::CloseSaved => "Close saved",
                                    TabAct::CloseAll => "Close all",
                                    TabAct::SplitRight => "Open to the side",
                                    TabAct::CopyPath => "Copy path",
                                    TabAct::CopyRelPath => "Copy relative path",
                                    TabAct::RevealInTree => "Reveal in file tree",
                                    TabAct::Reveal => reveal,
                                }
                                .to_string(),
                                match a {
                                    TabAct::Close => self.keys(Cmd::CloseTab).unwrap_or_default(),
                                    _ => String::new(),
                                },
                                tab_on(a, i),
                            ),
                        };
                        div()
                            .id(("ctx-item", n))
                            .h(u(28.))
                            .px(u(10.))
                            .flex()
                            .items_center()
                            .gap(u(24.))
                            .rounded(u(6.))
                            .text_color(rgba(if on { TEXT } else { TEXT_3 }))
                            .when(on, |d| {
                                d.cursor_pointer().hover(|s| s.bg(rgba(ACCENT_HOVER))).on_click(cx.listener(move |this, _, window, cx| {
                                    this.ctx_menu = None;
                                    match item {
                                        MenuItem::Cmd(c) => this.run(c, window, cx),
                                        MenuItem::Tab(a, i) => this.tab_act(a, i, window, cx),
                                        MenuItem::Term(a) => this.term_act(a, cx),
                                        MenuItem::Git(a, i) => this.git_act(a, i, window, cx),
                                        MenuItem::Gh(a) => this.gh_act(a, cx),
                                        MenuItem::Bp(a) => this.bp_act(a),
                                        MenuItem::Eol(crlf) => this.resave(|b| b.crlf = crlf),
                                        MenuItem::Enc(i) => this.resave(|b| b.encoding = ENCODINGS[i as usize]),
                                        MenuItem::Ext(i) => this.ext_menu_pick(i, at),
                                        MenuItem::Sep => {}
                                    }
                                    cx.notify();
                                }))
                            })
                            .child(div().flex_1().child(label))
                            .when(!keys.is_empty(), |d| d.child(div().text_color(rgba(TEXT_3)).child(keys)))
                            .into_any_element()
                    })),
            ),
        )
    }

    // ---------- main area ----------

    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let control = |id: &'static str, name: &str, area: WindowControlArea| {
            div()
                .id(id)
                .size(u(BAR_BUTTON))
                .flex()
                .items_center()
                .justify_center()
                .rounded(u(R_ROW))
                .window_control_area(area)
                .hover(|s| s.bg(rgba(HOVER)))
                .child(icon_sized(name, TEXT_2, ICON_SM))
        };
        let crumbs: Vec<String> = match self.active_tab() {
            Some(t) => match t.path() {
                Some(p) => std::iter::once(self.root_name())
                    .chain(
                        p.strip_prefix(&self.root)
                            .unwrap_or(p)
                            .components()
                            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
                    )
                    .collect(),
                None => vec![self.root_name(), t.title.to_string()],
            },
            None if self.no_folder => vec![],
            None => vec![self.root_name()],
        };
        let n = crumbs.len();
        div()
            .h(u(BAR_H))
            .flex()
            .flex_none()
            .whitespace_nowrap()
            .items_center()
            .gap(u(6.))
            .pl(if self.show_sidebar { u(8.) } else { u(8.) + MAC_LIGHTS })
            .pr(u(6.))
            .when(!self.show_sidebar, |d| {
                d.child(self.menu_button(cx)).child(
                    bar_button("show-sidebar", "panel-left")
                        .mr(u(10.)) // breathing room before the breadcrumbs
                        .tooltip(tip("Show sidebar", self.keys(Cmd::ToggleSidebar)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_sidebar = true;
                            cx.notify();
                        })),
                )
            })
            .children(crumbs.into_iter().enumerate().flat_map(move |(i, c)| {
                let last = i + 1 == n;
                let mut v = vec![
                    div()
                        .text_color(rgba(if last { TEXT_STRONG } else { TEXT_2 }))
                        .when(last, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .min_w_0()
                        .truncate()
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
            .when_some(self.update.clone(), |d, (tag, _)| {
                d.child(
                    div()
                        .id("top-update")
                        .h(u(BAR_BUTTON))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(u(5.))
                        .pl(u(8.))
                        .pr(u(10.))
                        .mr(u(6.))
                        .rounded(u(R_ROW))
                        .bg(rgba(ACCENT_SOFT))
                        .border_1()
                        .border_color(rgba(ACCENT_LINE))
                        .text_color(rgba(FOCUS))
                        .text_size(u(SMALL_SIZE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(ACCENT_LINE)))
                        .child(icon_sized("arrow-down", FOCUS, 13.))
                        .child(if self.updating { "Updating…" } else { "Update" })
                        .tooltip(tip(format!("KI {tag} is out. Download it and restart (open tabs come back)"), None))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.apply_update(window, cx);
                            cx.notify();
                        })),
                )
            })
            .child(
                bar_button("top-search", "search")
                    .tooltip(tip("Go to file", self.keys(Cmd::QuickOpen)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_quick_open("");
                        cx.notify();
                    })),
            )
            .child(
                bar_button("top-agent", "sparkles")
                    .tooltip(tip("Agent", self.keys(Cmd::ToggleAgent)))
                    .when(self.show_agent, |d| d.bg(rgba(SELECT)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_agent = !this.show_agent;
                        cx.notify();
                    })),
            )
            .child(
                bar_button("top-terminal", "terminal")
                    .tooltip(tip("Terminal", self.keys(Cmd::Terminal)))
                    .when(self.show_term, |d| d.bg(rgba(SELECT)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_terminal(cx);
                        cx.notify();
                    })),
            )
            .child({
                let me = self.show_sidebar && self.panel == Panel::Profile;
                let who = self
                    .profile
                    .name
                    .clone()
                    .unwrap_or_else(|| "Profile".into());
                div()
                    .id("top-profile")
                    .size(u(BAR_BUTTON))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(u(R_ROW))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                    .when(me, |d| d.bg(rgba(SELECT)))
                    .relative()
                    .when(self.account_menu, |d| d.bg(rgba(SELECT)))
                    .child(match self.hub.as_ref().and_then(|h| h.account.as_ref()) {
                        Some(a) => account_pic(&a.login, a.avatar.as_ref(), 20.),
                        None => div()
                            .size(u(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(rgba(RAISED))
                            .border_1()
                            .border_color(rgba(LINE_STRONG))
                            .child(icon_sized("circle-user", if me { TEXT_STRONG } else { TEXT_2 }, 14.))
                            .into_any_element(),
                    })
                    .when(!self.account_menu, |d| d.tooltip(tip(who, None)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let just_shut = this.account_shut.is_some_and(|t| t.elapsed() < Duration::from_millis(250));
                        this.account_menu = !this.account_menu && !just_shut;
                        this.account_shut = None;
                        cx.notify();
                    }))
                    .when(self.account_menu, |d| d.child(self.account_menu_card(cx)))
            })
            .child(
                bar_button("top-settings", "settings")
                    .tooltip(tip("Settings", self.keys(Cmd::Settings)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_settings(None);
                        cx.notify();
                    })),
            )
            // A Mac has its own buttons at the top left; KI draws these elsewhere.
            .when(!cfg!(target_os = "macos"), |d| {
                d.child(div().w(u(8.)))
                    .child(control("win-min", "minus", WindowControlArea::Min))
                    .child(control("win-max", "square", WindowControlArea::Max))
                    .child(control("win-close", "x", WindowControlArea::Close))
            })
    }

    /// A one-line text box in the sidebar. Click to type; Enter submits, Esc leaves.
    fn text_field(
        &self,
        id: &'static str,
        f: Field,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let focused = self.field == Some(f);
        div()
            .id(id)
            .h(u(34.))
            .flex()
            .flex_none()
            .items_center()
            .px(u(10.))
            .rounded(u(R_ROW))
            .bg(rgba(OVERLAY))
            .border_1()
            .border_color(rgba(if focused { FOCUS } else { LINE_STRONG }))
            .when(!focused, |d| d.hover(|s| s.border_color(rgba(ACCENT_LINE))))
            .cursor_text()
            .child(self.field_view(f, id, placeholder.into(), false))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.field_click(f, ev);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                if this.field_drag(f, ev) {
                    cx.notify();
                }
            }))
    }

    fn search_panel(&self, d: Div, cx: &mut Context<Self>) -> Div {
        let summary = match &self.hits {
            _ if self.hits_note.is_some() => self.hits_note.clone().unwrap_or_default(),
            None if self.query.trim().is_empty() => "Results appear as you type".to_string(),
            None => "Searching…".to_string(),
            Some((h, cut)) => {
                let n: usize = h.iter().flat_map(|f| &f.1).map(|l| l.1.len()).sum();
                match n {
                    0 => "No results".to_string(),
                    _ => format!(
                        "{n}{} {} in {} {}",
                        if *cut { "+" } else { "" },
                        if n == 1 { "result" } else { "results" },
                        h.len(),
                        if h.len() == 1 { "file" } else { "files" }
                    ),
                }
            }
        };
        let mut k = 0u64;
        let rows = self
            .hits
            .iter()
            .flat_map(|(h, _)| h)
            .flat_map(|(rel, found)| {
                let name_start = rel.rfind('/').map_or(0, |p| p + 1);
                let head = div()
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
                            .child(found.iter().map(|l| l.1.len()).sum::<usize>().to_string()),
                    )
                    .into_any_element();
                let lines = found.iter().map(|(row, ranges, line)| {
                    k += 1;
                    let col = &ranges.first().map_or(0, |r| r.start);
                    // A match far along the line starts the line near it, so it shows.
                    let indent = line.len() - line.trim_start().len();
                    let cut = line[..*col]
                        .char_indices()
                        .rev()
                        .nth(11)
                        .filter(|_| line[indent.min(*col)..*col].chars().count() > 24)
                        .map_or(indent, |(i, _)| i);
                    let shown = &line[cut..];
                    let hl: Vec<(Range<usize>, HighlightStyle)> = ranges
                        .iter()
                        .filter(|r| r.start >= cut && r.end <= line.len())
                        .map(|r| {
                            (
                                r.start - cut..r.end - cut,
                                HighlightStyle {
                                    color: Some(rgba(TEXT_STRONG).into()),
                                    background_color: Some(rgba(CODE_SELECT).into()),
                                    ..Default::default()
                                },
                            )
                        })
                        .collect();
                    let (path, row, col) = (self.root.join(rel), *row, *col);
                    div()
                        .id(ElementId::NamedInteger("hit".into(), k))
                        .h(u(26.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(u(8.))
                        .pl(u(32.))
                        .pr(u(10.))
                        .rounded(u(R_ROW))
                        .cursor_pointer()
                        .text_size(u(SMALL_SIZE))
                        .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                        .child(
                            div()
                                .flex_none()
                                .text_size(u(TINY_SIZE))
                                .text_color(rgba(TEXT_3))
                                .child((row + 1).to_string()),
                        )
                        .child(clip(StyledText::new(shown.to_string()).with_highlights(hl)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_at(path.clone(), row, col);
                            cx.notify();
                        }))
                        .into_any_element()
                });
                std::iter::once(head).chain(lines.collect::<Vec<_>>())
            });
        let rows: Vec<AnyElement> = rows.collect();
        let toggle = |id: &'static str, ic: &'static str, label: &'static str, on: bool, cx: &mut Context<Self>, flip: fn(&mut Ki)| {
            icon_button(id, ic)
                .size(u(24.))
                .flex_none()
                .when(on, |d| d.bg(rgba(SELECT)))
                .tooltip(tip(label, None))
                .on_click(cx.listener(move |this, _, _, cx| {
                    flip(this);
                    this.search_due = true;
                    cx.notify();
                }))
        };
        let can_replace = self.hits_note.is_none() && self.hits.as_ref().is_some_and(|h| !h.0.is_empty());
        d.child(
            div()
                .flex()
                .items_start()
                .gap(u(2.))
                .pt(u(4.))
                .child(
                    toggle("search-replace-toggle", if self.search_replace { "chevron-down" } else { "chevron-right" }, "Toggle replace", false, cx, |t| t.search_replace = !t.search_replace)
                        .mt(u(5.)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(u(4.))
                        .child(
                            self.text_field("search-box", Field::Search, "Search in files", cx)
                                .pr(u(4.))
                                .when(self.hits_note.as_deref() == Some("Not a valid regular expression"), |d| d.border_color(rgba(GIT_DELETED)))
                                .child(toggle("search-case", "case-sensitive", "Match case", self.search_case, cx, |t| t.search_case = !t.search_case))
                                .child(toggle("search-word", "whole-word", "Match whole word", self.search_word, cx, |t| t.search_word = !t.search_word))
                                .child(toggle("search-regex", "regex", "Use regular expression", self.search_regex, cx, |t| t.search_regex = !t.search_regex)),
                        )
                        .when(self.search_replace, |d| {
                            d.child(
                                self.text_field("search-with", Field::SearchWith, "Replace", cx).pr(u(4.)).child(
                                    icon_button("search-replace-all", "replace-all")
                                        .size(u(24.))
                                        .flex_none()
                                        .tooltip(tip("Replace all", None))
                                        .when(!can_replace, |d| d.opacity(0.4))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.replace_in_files(window, cx);
                                            cx.notify();
                                        })),
                                ),
                            )
                        })
                        .when(self.search_opts, |d| {
                            d.child(self.text_field("search-inc", Field::SearchInc, "Files to include (*.rs, src/*)", cx))
                                .child(self.text_field("search-exc", Field::SearchExc, "Files to exclude", cx))
                        }),
                ),
        )
        .child(
            div()
                .pl(u(10.))
                .pr(u(2.))
                .py(u(2.))
                .flex()
                .items_center()
                .justify_between()
                .text_size(u(TINY_SIZE))
                .text_color(rgba(TEXT_3))
                .child(summary)
                .child(toggle(
                    "search-opts",
                    "ellipsis",
                    "Files to include and exclude",
                    self.search_opts || !self.search_inc.is_empty() || !self.search_exc.is_empty(),
                    cx,
                    |t| t.search_opts = !t.search_opts,
                )),
        )
        .child(
            {
            let h = self.sh("search-results");
            self.smooth("search-results", h.clone(), div()
                .id("search-results")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(rows).track_scroll(&h), cx)
        },
        )
    }

    fn git_panel(&self, d: Div, cx: &mut Context<Self>) -> Div {
        if !self.git.repo {
            return d.child(
                note(
                    "git-branch",
                    "Not a git repository",
                    "Start tracking changes to this folder with git.",
                )
                .child(
                    pill_button("git-init", "Initialize repository", true).on_click(cx.listener(
                        |this, _, _, cx| {
                            let r = git::init(&this.root);
                            this.git_do(r);
                            this.branch = git_branch(&this.root);
                            cx.notify();
                        },
                    )),
                ),
            );
        }
        let staged: Vec<&git::Change> = self
            .git
            .changes
            .iter()
            .filter(|c| c.staged.is_some() && !c.conflict())
            .collect();
        let changed: Vec<&git::Change> = self
            .git
            .changes
            .iter()
            .filter(|c| c.unstaged.is_some() && !c.conflict())
            .collect();
        let merging: Vec<&git::Change> = self.git.changes.iter().filter(|c| c.conflict()).collect();
        let can_commit = !staged.is_empty() && !self.commit_msg.trim().is_empty();
        let ahead = self.git.ahead.unwrap_or(0);
        // kind: 0 staged, 1 changed, 2 merge conflict.
        let rows = |list: &[&git::Change], kind: u8, cx: &mut Context<Self>| {
            let is_staged = kind == 0;
            let id = |names: [&'static str; 3]| names[kind as usize];
            let paths: std::rc::Rc<Vec<String>> = std::rc::Rc::new(list.iter().map(|c| c.path.clone()).collect());
            list.iter()
                .enumerate()
                .map(|(i, c)| {
                    let conflict = kind == 2;
                    let letter = if conflict { '!' } else { if is_staged { c.staged } else { c.unstaged }.unwrap_or('M') };
                    let colour = if conflict { DIAG_ERROR } else { letter_colour(letter) };
                    let picked = self.git_sel.iter().any(|k| k.0 == kind && k.1 == c.path);
                    let paths = paths.clone();
                    let name_start = c.path.rfind('/').map_or(0, |p| p + 1);
                    let path = c.path.clone();
                    let full = self.root.join(&c.path);
                    // Its place in `git.changes`, for the menus.
                    let ix = self.git.changes.iter().position(|x| x.path == c.path).unwrap_or(0) as u16;
                    div()
                        .id(ElementId::NamedInteger(id(["staged", "changed", "merge"]).into(), i as u64))
                        .group("git-row")
                        .h(u(ROW_H))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(u(6.))
                        .px(u(10.))
                        .rounded(u(R_ROW))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                        .when(picked, |d| d.bg(rgba(SELECT)))
                        .child(file_mark(&c.path[name_start..], TEXT_3))
                        .child(clip(c.path[name_start..].to_string()))
                        .child(
                            clip_path(c.path[..name_start].trim_end_matches('/').to_string())
                                .flex_1()
                                .text_size(u(TINY_SIZE))
                                .text_color(rgba(TEXT_3)),
                        )
                        .when(letter != 'D', |d| {
                            d.child(
                                div()
                                    .id(ElementId::NamedInteger(id(["open-s", "open-c", "open-m"]).into(), i as u64))
                                    .size(u(22.))
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .rounded(u(6.))
                                    .invisible()
                                    .group_hover("git-row", |s| s.visible())
                                    .hover(|s| s.bg(rgba(SELECT)))
                                    .tooltip(tip("Open file", None))
                                    .child(icon_sized("file", TEXT, 14.))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.open(full.clone());
                                        this.field = None;
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(kind == 1, |d| {
                            d.child(
                                div()
                                    .id(ElementId::NamedInteger("discard".into(), i as u64))
                                    .size(u(22.))
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .rounded(u(6.))
                                    .invisible()
                                    .group_hover("git-row", |s| s.visible())
                                    .hover(|s| s.bg(rgba(SELECT)))
                                    .tooltip(tip("Discard changes", None))
                                    .child(icon_sized("rotate-ccw", TEXT, 14.))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.git_act(GitAct::Discard, ix, window, cx);
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            div()
                                .id(ElementId::NamedInteger(id(["unstage", "stage", "resolved"]).into(), i as u64))
                                .size(u(22.))
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .rounded(u(6.))
                                .invisible()
                                .group_hover("git-row", |s| s.visible())
                                .hover(|s| s.bg(rgba(SELECT)))
                                .tooltip(tip(["Unstage", "Stage", "Mark resolved (stage)"][kind as usize], None))
                                .child(icon_sized(
                                    if is_staged { "minus" } else if conflict { "check" } else { "plus" },
                                    TEXT,
                                    14.,
                                ))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let r = if is_staged {
                                        git::unstage(&this.root, &path)
                                    } else {
                                        git::stage(&this.root, &path)
                                    };
                                    this.git_do(r);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .w(u(12.))
                                .flex_none()
                                .text_size(u(SMALL_SIZE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgba(colour))
                                .child(letter.to_string()),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener({
                                let path = c.path.clone();
                                move |this, ev: &MouseDownEvent, _, cx| {
                                use GitAct::*;
                                // A menu on a row outside the picked ones is for that row alone.
                                if !this.git_sel.iter().any(|k| k.0 == kind && k.1 == path) {
                                    this.git_sel = vec![(kind, path.clone())];
                                    this.git_anchor = Some((kind, i));
                                }
                                let g = |a| MenuItem::Git(a, ix);
                                let mut items = vec![g(OpenChanges), g(OpenFile), MenuItem::Sep];
                                match kind {
                                    0 => items.push(g(Unstage)),
                                    1 => items.extend([g(Stage), g(Discard)]),
                                    _ => items.push(g(Stage)),
                                }
                                items.push(MenuItem::Sep);
                                if letter == 'U' {
                                    items.push(g(Ignore));
                                }
                                items.extend([g(History), g(Reveal), g(CopyPath)]);
                                this.ctx_menu = Some((items, ev.position));
                                cx.notify();
                            }}),
                        )
                        .on_click({
                            let rel = c.path.clone();
                            cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                                let m = ev.modifiers();
                                let key = (kind, rel.clone());
                                if m.secondary(cx) {
                                    match this.git_sel.iter().position(|k| *k == key) {
                                        Some(p) => drop(this.git_sel.remove(p)),
                                        None => this.git_sel.push(key),
                                    }
                                    this.git_anchor = Some((kind, i));
                                } else if let Some((_, a)) = this.git_anchor.filter(|a| m.shift && a.0 == kind) {
                                    let (lo, hi) = (a.min(i), a.max(i).min(paths.len().saturating_sub(1)));
                                    this.git_sel = paths[lo..=hi].iter().map(|p| (kind, p.clone())).collect();
                                } else {
                                    this.git_sel = vec![key];
                                    this.git_anchor = Some((kind, i));
                                    if kind == 2 { this.open(this.root.join(&rel)) } else { this.open_diff(&rel) }
                                }
                                this.field = None;
                                this.git_focus = true;
                                cx.notify();
                            })
                        })
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        };
        let staged_rows = rows(&staged, 0, cx);
        let changed_rows = rows(&changed, 1, cx);
        let merge_rows = rows(&merging, 2, cx);
        d.child(
            div()
                .h(u(30.))
                .flex()
                .flex_none()
                .items_center()
                .gap(u(6.))
                .px(u(8.))
                .text_size(u(SMALL_SIZE))
                .text_color(rgba(TEXT_2))
                .child(icon_sized("git-branch", TEXT_2, 14.))
                .child(
                    div()
                        .id("panel-branch")
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgba(TEXT)))
                        .tooltip(tip("Switch branch", None))
                        .child(clip(self.branch.clone().unwrap_or_else(|| "No branch".into())))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_branches();
                            cx.notify();
                        })),
                )
                .when(ahead > 0 || self.git.behind > 0, |d| {
                    let behind = self.git.behind;
                    let n = |i: &'static str, v: u32| div().flex().items_center().gap(u(2.)).child(icon_sized(i, ON_ACCENT, 13.)).child(v.to_string());
                    d.child(
                        pill_button("git-sync", "", true)
                            .h(u(26.))
                            .px(u(8.))
                            .when(behind > 0, |d| d.child(n("arrow-down", behind)))
                            .when(ahead > 0, |d| d.child(n("arrow-up", ahead)))
                            .tooltip(tip(format!("Sync: pull {behind}, push {ahead}"), None))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if behind > 0 {
                                    this.git_bg(&["pull"], "Pulling…", "Pulled", ahead > 0, cx);
                                } else {
                                    this.push(cx);
                                }
                                cx.notify();
                            })),
                    )
                })
                .child(
                    icon_button("git-refresh", "refresh")
                        .tooltip(tip("Refresh", None))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.git = git::status(&this.root);
                            cx.notify();
                        })),
                )
                .child(
                    icon_button("git-more", "ellipsis")
                        .tooltip(tip("More actions", None))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                use GitAct::*;
                                let g = |a| MenuItem::Git(a, u16::MAX);
                                let s = MenuItem::Sep;
                                this.ctx_menu = Some((
                                    vec![g(Pull), g(Push), g(Fetch), g(Sync), s, g(StageAll), g(UnstageAll), g(DiscardAll), s, g(Amend), g(UndoCommit), s, g(Stash), g(StashPop)],
                                    // Below the button, clear of its tooltip.
                                    ev.position + point(px(0.), u(18.)),
                                ));
                                cx.notify();
                            }),
                        ),
                ),
        )
        .child(
            div()
                .relative()
                .px(u(2.))
                .pt(u(4.))
                .child(self.text_field("commit-box", Field::Commit, "Message (Enter to commit)", cx))
                .child(
                    div().absolute().top(u(4.)).bottom_0().right(u(4.)).flex().items_center().child(
                        icon_button("commit-ai", "sparkles")
                            .when(self.commit_ai.is_some(), |d| d.opacity(0.4))
                            .tooltip(tip(if self.commit_ai.is_some() { "Writing a commit message…" } else { "Write the message with AI" }, None))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.ai_commit(cx);
                                cx.notify();
                            })),
                    ),
                ),
        )
        .child(
            div().px(u(2.)).pt(u(6.)).child(
                pill_button(
                    "git-commit",
                    if staged.is_empty() {
                        "Stage changes to commit".to_string()
                    } else {
                        format!(
                            "Commit {} file{}",
                            staged.len(),
                            if staged.len() == 1 { "" } else { "s" }
                        )
                    },
                    can_commit,
                )
                .w_full()
                .when(can_commit, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.commit();
                        cx.notify();
                    }))
                }),
            ),
        )
        .child(
            {
            let h = self.sh("git-list");
            self.smooth("git-list", h.clone(), div()
                .id("git-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .when(!merge_rows.is_empty(), |d| {
                    d.child(section_head(format!("Merge conflicts  {}", merge_rows.len()))).children(merge_rows)
                })
                .when(!staged_rows.is_empty(), |d| {
                    d.child(section_head(format!(
                        "Staged changes  {}",
                        staged_rows.len()
                    )))
                    .children(staged_rows)
                })
                .child(
                    section_head(format!("Changes  {}", changed_rows.len())).when(
                        !changed_rows.is_empty(),
                        |d| {
                            d.child(
                                div()
                                    .id("stage-all")
                                    .flex()
                                    .items_center()
                                    .gap(u(4.))
                                    .px(u(6.))
                                    .py(u(2.))
                                    .rounded(u(6.))
                                    .cursor_pointer()
                                    .font_weight(FontWeight::NORMAL)
                                    .hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT_STRONG)))
                                    .child(icon_sized("plus", TEXT_2, 13.))
                                    .child("Stage all")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let r = git::stage_all(&this.root);
                                        this.git_do(r);
                                        cx.notify();
                                    })),
                            )
                        },
                    ),
                )
                .children(changed_rows)
                .when(self.git.changes.is_empty(), |d| {
                    d.child(
                        div()
                            .px(u(10.))
                            .py(u(6.))
                            .text_size(u(SMALL_SIZE))
                            .text_color(rgba(TEXT_3))
                            .child("No changes. Everything is committed."),
                    )
                }).track_scroll(&h), cx)
        },
        )
    }

    // ---------- extensions ----------

    /// Language servers turned off in the Extensions panel.
    fn ext_off(&self, name: &str) -> bool {
        self.settings.text("extensions.disabled").split(',').any(|n| n == name)
    }

    fn ext_set_off(&mut self, name: &str, off: bool) {
        let mut v: Vec<String> = self
            .settings
            .text("extensions.disabled")
            .split(',')
            .filter(|n| !n.is_empty() && *n != name)
            .map(String::from)
            .collect();
        if off {
            v.push(name.into());
        }
        self.settings.set_text("extensions.disabled", &v.join(","));
        self.save_settings();
        if off {
            // Stop it now; turning it back on starts it with the next file.
            self.stop_server(name);
        }
    }

    /// Works out every row's state (runs a few quick checks, so not every frame).
    fn ext_refresh(&mut self) {
        let mut rows = vec![];
        self.vsx_installed = openvsx::installed();
        for k in 0..self.vsx_installed.len() {
            let it = self.vsx_installed[k].item.clone();
            self.vsx_add(it);
        }
        let has = |exts: &[&str], counts: &Option<HashMap<String, usize>>| {
            counts.as_ref().is_some_and(|c| exts.iter().any(|e| c.contains_key(*e)))
        };
        for (i, sv) in servers::SERVERS.iter().enumerate() {
            let (state, ready) = if self.ext_off(sv.name) {
                ("Turned off", false)
            } else if sv.on_path() {
                ("On PATH", true)
            } else if sv.downloaded() {
                ("Installed", true)
            } else {
                ("Downloads on first use", false)
            };
            let exts: Vec<String> = sv.exts().iter().take(4).map(|e| format!(".{e}")).collect();
            rows.push(ExtRow {
                ext: Ext::Server(i),
                name: sv.name.into(),
                about: format!("Language support · {}", exts.join(" ")),
                state: if ready { state.into() } else { "Not installed".into() },
                ready,
                removable: sv.downloaded(),
                pic: None,
                swatch: None,
                rec: !ready && has(sv.exts(), &self.proj_exts) && !self.ext_ignored(sv.name),
            });
        }
        let lldb = servers::codelldb_ready();
        rows.push(ExtRow {
            ext: Ext::CodeLldb,
            name: "CodeLLDB".into(),
            about: "Debugger · Rust, C, C++".into(),
            state: if lldb { "Installed" } else { "Not installed" }.into(),
            ready: lldb,
            removable: lldb,
            pic: None,
            swatch: None,
            rec: !lldb && has(&["rs", "c", "cpp"], &self.proj_exts) && !self.ext_ignored("CodeLLDB"),
        });
        let py = dap::python();
        let debugpy = py.as_ref().is_some_and(|p| {
            let mut c = Command::new(p);
            c.args(["-c", "import debugpy"]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000);
            }
            c.status().is_ok_and(|s| s.success())
        });
        rows.push(ExtRow {
            ext: Ext::Debugpy,
            name: "debugpy".into(),
            about: "Debugger · Python".into(),
            state: match (&py, debugpy) {
                (None, _) => "Needs Python",
                (_, true) => "Installed",
                _ => "Not installed",
            }
            .into(),
            ready: debugpy,
            removable: false,
            pic: None,
            swatch: None,
            rec: !debugpy && py.is_some() && has(&["py"], &self.proj_exts) && !self.ext_ignored("debugpy"),
        });
        self.ext_rows = rows;
    }

    /// Language support the user said not to suggest again.
    fn ext_ignored(&self, name: &str) -> bool {
        self.settings.text("extensions.ignored").split(',').any(|n| n == name)
    }

    /// Counts the project's files by extension (once per folder) and, if it uses languages
    /// whose support is not installed, offers it in the corner, like VS Code's recommendations.
    fn recommend_tick(&mut self) -> bool {
        if self.proj_exts.is_some() || self.no_folder {
            return false;
        }
        let mut counts: HashMap<String, usize> = HashMap::new();
        for f in self.walk_all() {
            if let Some(e) = Path::new(&f).extension().and_then(|e| e.to_str()) {
                *counts.entry(e.to_ascii_lowercase()).or_default() += 1;
            }
        }
        self.proj_exts = Some(counts);
        self.ext_refresh();
        let recs: Vec<(Ext, String)> = self.ext_rows.iter().filter(|r| r.rec).map(|r| (r.ext, r.name.clone())).collect();
        if recs.is_empty() || self.notice.is_some() {
            return true;
        }
        let names: Vec<String> = recs.iter().map(|r| r.1.clone()).collect();
        self.notice = Some(Notice {
            text: format!(
                "This project has {} files. Install the recommended language support ({})?",
                if names.len() == 1 { "these".to_string() } else { "several kinds of".to_string() },
                names.join(", ")
            ),
            install: recs.iter().map(|r| r.0).collect(),
            names: recs.iter().filter_map(|r| self.ext_static_name(r.0)).collect(),
        });
        true
    }

    /// The fixed name an extension is remembered by in settings.
    fn ext_static_name(&self, ext: Ext) -> Option<&'static str> {
        match ext {
            Ext::Server(i) => Some(servers::SERVERS[i].name),
            Ext::CodeLldb => Some("CodeLLDB"),
            Ext::Debugpy => Some("debugpy"),
            _ => None,
        }
    }

    /// Opening a file whose language support is missing: ask, once, instead of downloading.
    fn recommend_server(&mut self, s: &'static servers::Server) {
        if self.notice.is_some() || self.ext_ignored(s.name) || self.ext_jobs.iter().any(|j| j.0 == Ext::Server(servers::SERVERS.iter().position(|x| x.name == s.name).unwrap_or(0))) {
            return;
        }
        let Some(i) = servers::SERVERS.iter().position(|x| x.name == s.name) else { return };
        let what = s.exts().first().map_or(String::new(), |e| format!(".{e} "));
        self.notice = Some(Notice {
            text: format!("Install {} for {what}files? It adds completions, errors, go to definition and formatting.", s.name),
            install: vec![Ext::Server(i)],
            names: vec![s.name],
        });
    }

    fn notice_card(&self, n: &Notice, cx: &mut Context<Self>) -> impl IntoElement {
        let quiet = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .h(u(26.))
                .px(u(10.))
                .flex()
                .items_center()
                .rounded(u(R_ROW))
                .cursor_pointer()
                .text_color(rgba(TEXT_2))
                .hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT)))
                .child(label)
        };
        div()
            .absolute()
            .bottom(u(STATUS_H + 14.))
            // Over the editor, never over the agent panel's message box.
            .right(u(18. + if self.show_agent { self.agent_w } else { 0. }))
            .w(u(400.))
            .occlude()
            .child(
                Self::popover_card()
                    .relative()
                    .p(u(14.))
                    .flex()
                    .flex_col()
                    .gap(u(12.))
                    .text_size(u(SMALL_SIZE))
                    .child(
                        div()
                            .flex()
                            .gap(u(10.))
                            .child(div().pt(u(1.)).child(icon_sized("info", FOCUS, 16.)))
                            .child(div().flex_1().min_w_0().text_color(rgba(TEXT)).child(n.text.clone()))
                            .child(icon_button("notice-x", "x").size(u(22.)).on_click(cx.listener(|this, _, _, cx| {
                                this.notice = None;
                                cx.notify();
                            }))),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .items_center()
                            .gap(u(4.))
                            .child(quiet("notice-never", "Don't ask again").on_click(cx.listener(|this, _, _, cx| {
                                if let Some(n) = this.notice.take() {
                                    let mut v: Vec<String> = this.settings.text("extensions.ignored").split(',').filter(|x| !x.is_empty()).map(String::from).collect();
                                    v.extend(n.names.iter().map(|x| x.to_string()));
                                    this.settings.set_text("extensions.ignored", &v.join(","));
                                    this.save_settings();
                                    this.ext_refresh();
                                }
                                cx.notify();
                            })))
                            .child(quiet("notice-show", "Show").on_click(cx.listener(|this, _, _, cx| {
                                this.notice = None;
                                this.show_panel(Panel::Extensions);
                                cx.notify();
                            })))
                            .child(pill_button("notice-install", if n.install.len() > 1 { "Install all" } else { "Install" }, true).h(u(28.)).on_click(cx.listener(|this, _, _, cx| {
                                if let Some(n) = this.notice.take() {
                                    for e in n.install {
                                        this.ext_install(e);
                                    }
                                    this.ext_refresh();
                                }
                                cx.notify();
                            }))),
                    ),
            )
    }

    /// Adds (or refreshes) an Open VSX theme in `vsx`, returning its index.
    fn vsx_add(&mut self, it: openvsx::Item) -> usize {
        match self.vsx.iter().position(|v| v.id == it.id) {
            Some(i) => {
                let old = &mut self.vsx[i];
                if !it.download.is_empty() {
                    let icon = it.icon.clone().or(old.icon.take());
                    *old = openvsx::Item { icon, ..it };
                }
                i
            }
            None => {
                self.vsx.push(it);
                self.vsx.len() - 1
            }
        }
    }

    /// Puts installed Open VSX theme `i` on: its variant `label`, else its first.
    fn vsx_use(&mut self, i: usize, label: Option<String>) {
        let id = self.vsx[i].id.clone();
        let Some(ins) = self.vsx_installed.iter().find(|x| x.item.id == id) else { return };
        let label = label.or_else(|| ins.themes.first().map(|t| t.0.clone()));
        let (key, label) = match label {
            Some(l) if ins.themes.iter().any(|t| t.0 == l) => ("appearance.customTheme", l),
            Some(l) if ins.icons.iter().any(|t| t.0 == l) => ("appearance.iconTheme", l),
            _ => match ins.icons.first() {
                Some(t) => ("appearance.iconTheme", t.0.clone()),
                None => return,
            },
        };
        self.settings.set_text(key, &format!("{id}#{label}"));
        self.save_settings();
        self.apply_setting(settings::Key::Theme);
        self.ext_refresh();
    }

    /// Whether Open VSX theme `id` is the colour or icon theme in use.
    fn vsx_in_use(&self, id: &str) -> bool {
        let of = |k: &str| self.settings.text(k).split('#').next() == Some(id);
        of("appearance.iconTheme") || theme::custom_on() && of("appearance.customTheme")
    }

    /// The Open VSX theme variant in use, as "id#label".
    fn vsx_choice(&self) -> &str {
        if theme::custom_on() { self.settings.text("appearance.customTheme") } else { "" }
    }

    /// Rows for Open VSX themes: installed ones, then the last search's.
    fn vsx_rows(&self) -> Vec<ExtRow> {
        let mut ids: Vec<usize> = self.vsx_installed.iter().filter_map(|x| self.vsx.iter().position(|v| v.id == x.item.id)).collect();
        ids.extend(self.vsx_hits.iter().filter(|i| !ids.contains(i)).copied().collect::<Vec<_>>());
        ids.into_iter()
            .filter(|&i| self.vsx_all || !matches!(self.vsx[i].fit, openvsx::Fit::No(_)) || self.vsx_installed.iter().any(|x| x.item.id == self.vsx[i].id))
            .map(|i| {
                let it = &self.vsx[i];
                let ins = self.vsx_installed.iter().find(|x| x.item.id == it.id);
                // Code-only extensions are on once installed; themes once chosen.
                let on = ins.is_some_and(|x| x.code && x.themes.is_empty() && x.icons.is_empty()) || ins.is_some() && self.vsx_in_use(&it.id);
                let usable = ins.is_some() || it.theme;
                let mut about = format!("{} · {} downloads", it.publisher, openvsx::count(it.downloads));
                if let Some(r) = it.rating.filter(|r| *r > 0.) {
                    about.push_str(&format!(" · rated {r:.1}"));
                }
                ExtRow {
                    ext: Ext::Vsx(i),
                    name: it.name.clone(),
                    about,
                    state: match (on, ins) {
                        (true, Some(x)) if x.themes.is_empty() && x.icons.is_empty() => "Installed".into(),
                        (true, _) => "In use".into(),
                        (_, Some(x)) if x.themes.len() + x.icons.len() > 1 => format!("Installed · {} variants", x.themes.len() + x.icons.len()),
                        (_, Some(_)) => "Installed".into(),
                        _ if !usable => format!("Can't run in KI · v{}", it.version),
                        _ if matches!(it.fit, openvsx::Fit::Partly(_)) => format!("Partly works · v{}", it.version),
                        _ => format!("v{}", it.version),
                    },
                    ready: on,
                    removable: ins.is_some(),
                    pic: it.icon.clone(),
                    swatch: ins.and_then(|x| x.themes.first()).map(|t| t.1.swatch()),
                    rec: false,
                }
            })
            .collect()
    }

    /// Every row: KI's own, then Open VSX themes.
    fn all_ext_rows(&self) -> Vec<ExtRow> {
        let mut v = self.ext_rows.clone();
        v.extend(self.vsx_rows());
        v
    }

    fn ext_row_of(&self, ext: Ext) -> Option<ExtRow> {
        match ext {
            Ext::Vsx(_) => self.vsx_rows().into_iter().find(|r| r.ext == ext),
            _ => self.ext_rows.iter().find(|r| r.ext == ext).cloned(),
        }
    }

    /// Searches Open VSX a moment after the search box stops changing (and lists the most
    /// popular themes when the panel first opens), and takes in answers. True if any came.
    fn vsx_tick(&mut self) -> bool {
        let mut got = false;
        let mut i = 0;
        while i < self.vsx_rx.len() {
            match self.vsx_rx[i].try_recv() {
                Ok(VsxMsg::Hits(q, r)) => {
                    self.vsx_rx.remove(i);
                    got = true;
                    if self.vsx_sent.as_deref() != Some(q.as_str()) {
                        continue; // an older search
                    }
                    self.vsx_busy = false;
                    match r {
                        Ok(items) => {
                            self.vsx_error = None;
                            self.vsx_hits = items.into_iter().map(|it| self.vsx_add(it)).collect();
                        }
                        Err(e) => self.vsx_error = Some(e),
                    }
                }
                Ok(VsxMsg::Details(id, d)) => {
                    self.vsx_rx.remove(i);
                    self.vsx_details.insert(id, d);
                    got = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.vsx_rx.remove(i);
                    got = true;
                }
                Err(mpsc::TryRecvError::Empty) => i += 1,
            }
        }
        if !(self.show_sidebar && self.panel == Panel::Extensions) {
            return got;
        }
        let q = self.ext_query.trim().to_string();
        if self.vsx_sent.as_deref() == Some(q.as_str()) {
            self.vsx_typed = None;
            return got;
        }
        let wait = self.vsx_sent.is_some() && self.vsx_typed.is_none_or(|t| t.elapsed() < Duration::from_millis(400));
        if self.vsx_typed.is_none() {
            self.vsx_typed = Some(Instant::now());
        }
        if wait {
            return got;
        }
        self.vsx_typed = None;
        self.vsx_sent = Some(q.clone());
        self.vsx_busy = true;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let r = openvsx::search(&q);
            let _ = tx.send(VsxMsg::Hits(q, r));
        });
        self.vsx_rx.push(rx);
        true
    }

    /// Gets `ext` in the background (or, for agents, in a terminal the user can watch).
    fn ext_install(&mut self, ext: Ext) {
        let root = self.root.clone();
        let job: Box<dyn FnOnce() -> Result<(), String> + Send> = match ext {
            Ext::Server(i) => Box::new(move || servers::SERVERS[i].command(&root).map(|_| ())),
            Ext::CodeLldb => Box::new(|| servers::codelldb().map(|_| ())),
            Ext::Debugpy => {
                let Some(py) = dap::python() else {
                    self.status = Some("Install Python first (python.org), then debugpy".into());
                    return;
                };
                Box::new(move || {
                    let mut c = Command::new(py);
                    c.args(["-m", "pip", "install", "--user", "--quiet", "debugpy"]);
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        c.creation_flags(0x0800_0000);
                    }
                    let out = c.output().map_err(|e| e.to_string())?;
                    if out.status.success() {
                        Ok(())
                    } else {
                        Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("pip failed").to_string())
                    }
                })
            }
            Ext::Vsx(i) => {
                let it = self.vsx[i].clone();
                Box::new(move || openvsx::install(&it).map(|_| ()))
            }
        };
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || tx.send(job()));
        self.ext_jobs.push((ext, rx));
    }

    fn ext_remove(&mut self, ext: Ext) {
        let r = match ext {
            Ext::Server(i) => {
                let sv = &servers::SERVERS[i];
                self.stop_server(sv.name);
                sv.remove()
            }
            Ext::CodeLldb => servers::remove_codelldb(),
            Ext::Vsx(i) => {
                let id = self.vsx[i].id.clone();
                for key in ["appearance.customTheme", "appearance.iconTheme"] {
                    if self.settings.text(key).split('#').next() == Some(id.as_str()) {
                        self.settings.set_text(key, "");
                        self.save_settings();
                        self.apply_setting(settings::Key::Theme);
                    }
                }
                self.exthost.want = true;
                openvsx::uninstall(&id)
            }
            _ => Ok(()),
        };
        if let Err(e) = r {
            self.status = Some(format!("Could not remove it: {e}").into());
        }
        self.ext_refresh();
    }

    /// Finished installs. True if any ended.
    fn ext_tick(&mut self) -> bool {
        let mut ended = false;
        let mut i = 0;
        while i < self.ext_jobs.len() {
            match self.ext_jobs[i].1.try_recv() {
                Ok(r) => {
                    let ext = self.ext_jobs.remove(i).0;
                    let name = self.ext_row_of(ext).map_or(String::new(), |r| r.name);
                    if let (Ext::Vsx(k), Ok(())) = (ext, &r) {
                        // Put a new theme on straight away, as VS Code offers to; start new code.
                        self.ext_refresh();
                        let ins = self.vsx_installed.iter().find(|x| x.item.id == self.vsx[k].id);
                        let (looks, code) = ins.map_or((false, false), |x| (x.themes.len() + x.icons.len() > 0, x.code));
                        if looks {
                            self.vsx_use(k, None);
                        }
                        if code {
                            self.exthost.want = true;
                        }
                    }
                    self.status = Some(match r {
                        Ok(()) => format!("{name} is installed"),
                        Err(e) => format!("Could not install {name}: {e}"),
                    }
                    .into());
                    ended = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.ext_jobs.remove(i);
                    ended = true;
                }
                Err(mpsc::TryRecvError::Empty) => i += 1,
            }
        }
        if ended {
            self.ext_refresh();
        }
        ended
    }

    /// What can be done to an extension now: (label, filled). The first is the main one.
    fn ext_actions(&self, r: &ExtRow) -> Vec<(&'static str, bool)> {
        if self.ext_jobs.iter().any(|j| j.0 == r.ext) {
            return vec![];
        }
        match r.ext {
            Ext::Vsx(_) if r.ready => vec![("Uninstall", false)],
            Ext::Vsx(_) if r.removable => vec![("Use", true), ("Uninstall", false)],
            Ext::Vsx(i) if matches!(self.vsx[i].fit, openvsx::Fit::No(_)) => vec![],
            Ext::Vsx(_) => vec![("Install", true)],
            Ext::Server(i) if self.ext_off(servers::SERVERS[i].name) => vec![("Enable", true)],
            Ext::Server(_) if r.removable => vec![("Disable", false), ("Uninstall", false)],
            Ext::Server(_) if r.ready => vec![("Disable", false)],
            Ext::Server(_) => vec![("Install", true), ("Disable", false)],
            Ext::CodeLldb if r.removable => vec![("Uninstall", false)],
            Ext::Debugpy if r.state == "Needs Python" => vec![],
            _ if !r.ready => vec![("Install", true)],
            _ => vec![],
        }
    }

    /// An extension button: View opens its Open VSX page, the rest act in KI.
    fn ext_do_ui(&mut self, ext: Ext, label: &str, cx: &mut Context<Self>) {
        match (ext, label) {
            (Ext::Vsx(i), "View") => {
                let id = self.vsx[i].id.replacen('.', "/", 1);
                cx.open_url(&format!("https://open-vsx.org/extension/{id}"));
            }
            _ => self.ext_do(ext, label),
        }
    }

    fn ext_do(&mut self, ext: Ext, label: &str) {
        match (ext, label) {
            (Ext::Server(i), "Enable") => {
                self.ext_set_off(servers::SERVERS[i].name, false);
                self.ext_refresh();
            }
            (Ext::Server(i), "Disable") => {
                self.ext_set_off(servers::SERVERS[i].name, true);
                self.ext_refresh();
            }
            (_, "Uninstall") => self.ext_remove(ext),
            (Ext::Vsx(i), "Use") => self.vsx_use(i, None),
            _ => self.ext_install(ext),
        }
    }

    /// Opens an extension's page in a tab (or goes to it).
    fn open_ext(&mut self, ext: Ext) {
        if let Some(i) = self.tabs.iter().position(|t| matches!(t.doc, Doc::Extension(e) if e == ext)) {
            self.show_tab(i);
            return;
        }
        let name = self.ext_row_of(ext).map_or_else(String::new, |r| r.name);
        if let Ext::Vsx(i) = ext {
            let id = self.vsx[i].id.clone();
            if !self.vsx_details.contains_key(&id) {
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    if let Ok(d) = openvsx::details(&id) {
                        let _ = tx.send(VsxMsg::Details(id, d));
                    }
                });
                self.vsx_rx.push(rx);
            }
        }
        self.push_tab(name.into(), Doc::Extension(ext));
    }

    fn extensions_panel(&self, d: Div, cx: &mut Context<Self>) -> Div {
        let q = self.ext_query.trim().to_lowercase();
        let hit = |r: &&ExtRow| q.is_empty() || r.name.to_lowercase().contains(&q) || r.about.to_lowercase().contains(&q);
        let searching_q = !q.is_empty();
        // VS Code's order: what this project wants, what is installed, then the marketplace.
        let sections: [(&str, fn(&ExtRow) -> bool); 4] = [
            ("Recommended", |r| r.rec),
            ("Installed", |r| r.ready && !matches!(r.ext, Ext::Vsx(_)) || matches!(r.ext, Ext::Vsx(_)) && r.removable),
            ("Language support", |r| !r.ready && !r.rec && !matches!(r.ext, Ext::Vsx(_))),
            ("Marketplace", |r| matches!(r.ext, Ext::Vsx(_)) && !r.removable),
        ];
        let all = self.all_ext_rows();
        let searching = self.vsx_sent.as_deref() != Some(self.ext_query.trim()) || self.vsx_busy;
        let mut list = div().id("ext-list").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().pb(u(12.));
        let mut any = false;
        for (title, is) in sections {
            let market = title == "Marketplace";
            // Uninstalled language support is a list to search, not to scroll past.
            if title == "Language support" && !searching_q {
                continue;
            }
            let title = if market && !searching_q { "Popular themes" } else { title };
            // Open VSX already searched for the query: its answers are not filtered again.
            let rows: Vec<(usize, &ExtRow)> = all.iter().enumerate().filter(|(_, r)| is(r) && (market || hit(r))).collect();
            if market {
                any = true;
                let note = if searching {
                    Some("Searching the marketplace…".to_string())
                } else if let Some(e) = &self.vsx_error {
                    Some(format!("The marketplace did not answer: {e}"))
                } else if rows.is_empty() {
                    Some("Nothing on Open VSX matches. Language support is listed above.".to_string())
                } else {
                    None
                };
                // Results that can't work here are hidden; say how many, and let them show.
                let hidden = self.vsx_hits.iter().filter(|&&i| matches!(self.vsx[i].fit, openvsx::Fit::No(_))).count();
                list = list.child(section_head(title.into()).child(
                    div().text_size(u(TINY_SIZE)).font_weight(FontWeight::NORMAL).text_color(rgba(TEXT_3)).child(if rows.is_empty() { String::new() } else { rows.len().to_string() }),
                ));
                if let Some(n) = note {
                    list = list.child(div().px(u(10.)).py(u(8.)).text_size(u(SMALL_SIZE)).text_color(rgba(if searching { FOCUS } else { TEXT_3 })).child(n));
                }
                if hidden > 0 && !searching {
                    let all = self.vsx_all;
                    let text = if all {
                        format!("{hidden} of these can't run in KI. Hide them")
                    } else if hidden == 1 {
                        "1 result is hidden: it can't run in KI. Show it".to_string()
                    } else {
                        format!("{hidden} results are hidden: they can't run in KI. Show them")
                    };
                    list = list.child(
                        div()
                            .id("vsx-hidden")
                            .px(u(10.))
                            .py(u(6.))
                            .text_size(u(SMALL_SIZE))
                            .text_color(rgba(TEXT_3))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgba(TEXT)))
                            .child(text)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.vsx_all = !all;
                                cx.notify();
                            })),
                    );
                }
                for (k, r) in rows {
                    list = list.child(self.ext_row(k, r, cx));
                }
                continue;
            }
            if rows.is_empty() {
                continue;
            }
            any = true;
            list = list.child(section_head(title.into()).child(
                div().text_size(u(TINY_SIZE)).font_weight(FontWeight::NORMAL).text_color(rgba(TEXT_3)).child(rows.len().to_string()),
            ));
            for (k, r) in rows {
                list = list.child(self.ext_row(k, r, cx));
            }
        }
        if !any {
            list = list.child(div().px(u(10.)).py(u(12.)).text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_3)).child("No extensions match"));
        }
        let h = self.sh("ext-list");
        let list = self.smooth("ext-list", h.clone(), list.track_scroll(&h), cx);
        d.child(div().px(u(2.)).pt(u(4.)).pb(u(4.)).child(self.text_field("ext-search", Field::ExtQuery, "Search extensions and themes", cx)))
            .child(list)
    }

    fn ext_row(&self, k: usize, r: &ExtRow, cx: &mut Context<Self>) -> impl IntoElement {
        let ext = r.ext;
        let busy = self.ext_jobs.iter().any(|j| j.0 == ext);
        let actions = self.ext_actions(r);
        let open = self.active_tab().is_some_and(|t| matches!(t.doc, Doc::Extension(e) if e == ext));
        div()
            .id(("ext", k))
            .group("ext")
            .relative()
            .flex_none()
            .h(u(64.))
            .pl(u(10.))
            .pr(u(12.))
            .flex()
            .items_center()
            .gap(u(12.))
            .rounded(u(R_ROW))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(ACCENT_HOVER)))
            .when(open, |d| d.bg(rgba(SELECT)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_ext(ext);
                cx.notify();
            }))
            .child(ext_logo(r, 36.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(u(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(6.))
                            .child(clip(r.name.clone()).font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_STRONG)))
                            .when(r.ready, |d| d.child(div().size(u(6.)).flex_none().rounded_full().bg(rgba(GIT_ADDED)))),
                    )
                    .child(clip(r.about.clone()).text_size(u(TINY_SIZE)).text_color(rgba(TEXT_2)))
                    .child(
                        clip(if busy { "Installing…".to_string() } else { r.state.clone() })
                            .text_size(u(TINY_SIZE))
                            .text_color(rgba(if busy { FOCUS } else { TEXT_3 })),
                    ),
            )
            // The action sits in its own column, centred, clear of the row's edges.
            .when_some(actions.first().copied(), |d, (label, primary)| {
                d.child(
                    pill_button(("ext-do", k), label, primary)
                        .h(u(24.))
                        .px(u(10.))
                        .text_size(u(TINY_SIZE))
                        .when(!primary, |d| {
                            d.absolute()
                                .right(u(12.))
                                .top(u(20.))
                                .cursor_pointer()
                                .border_1()
                                .border_color(rgba(LINE))
                                .bg(rgba(CANVAS))
                                .text_color(rgba(TEXT_2))
                                .hover(|s| s.bg(rgba(RAISED)).text_color(rgba(TEXT)))
                        })
                        // Quiet actions wait for the pointer, so the list reads as names, not buttons.
                        .when(!primary && !open, |d| d.invisible().group_hover("ext", |s| s.visible()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.ext_do_ui(ext, label, cx);
                            cx.notify();
                        })),
                )
            })
    }

    /// An extension's own page, in a tab.
    fn ext_page(&self, ext: Ext, cx: &mut Context<Self>) -> AnyElement {
        let all = self.all_ext_rows();
        let Some((k, r)) = all.into_iter().enumerate().find(|(_, r)| r.ext == ext) else {
            return div().flex_1().into_any_element();
        };
        let busy = self.ext_jobs.iter().any(|j| j.0 == ext);
        let (kind, mut long) = ext_details(ext);
        let fact = |label: &'static str, value: String| {
            div()
                .flex()
                .gap(u(12.))
                .py(u(6.))
                .border_b_1()
                .border_color(rgba(LINE))
                .child(div().w(u(120.)).flex_none().text_color(rgba(TEXT_3)).child(label))
                .child(div().flex_1().min_w_0().text_color(rgba(TEXT)).child(value))
        };
        let link = |label: &'static str, url: String, n: usize| {
            let shown = url.trim_start_matches("https://").trim_start_matches("http://").to_string();
            div()
                .flex()
                .gap(u(12.))
                .py(u(6.))
                .border_b_1()
                .border_color(rgba(LINE))
                .child(div().w(u(120.)).flex_none().text_color(rgba(TEXT_3)).child(label))
                .child(
                    div()
                        .id(("ext-link", n))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(u(6.))
                        .text_color(rgba(FOCUS))
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .child(clip(shown))
                        .child(icon_sized("external-link", FOCUS, 12.))
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
        };
        // Open VSX: what the registry says about it, its variants and its readme.
        let mut market = div().flex().flex_col();
        let mut readme: Vec<String> = vec![];
        let mut variants: Vec<(String, bool)> = vec![];
        if let Ext::Vsx(i) = ext {
            let it = &self.vsx[i];
            long = it.about.clone();
            let choice = self.vsx_choice().to_string();
            let icon_choice = self.settings.text("appearance.iconTheme").to_string();
            if let Some(ins) = self.vsx_installed.iter().find(|x| x.item.id == it.id) {
                variants = ins.themes.iter().map(|t| (t.0.clone(), choice == format!("{}#{}", it.id, t.0))).collect();
                variants.extend(ins.icons.iter().map(|t| (t.0.clone(), icon_choice == format!("{}#{}", it.id, t.0))));
            }
            let d = self.vsx_details.get(&it.id);
            market = market
                .child(fact("In KI", match &it.fit {
                    openvsx::Fit::Works => "Works".to_string(),
                    openvsx::Fit::Partly(s) | openvsx::Fit::No(s) => s.clone(),
                }))
                .child(fact("Publisher", if it.verified { format!("{} (verified)", it.publisher) } else { it.publisher.clone() }))
                .child(fact("Version", it.version.clone()))
                .child(fact("Downloads", openvsx::count(it.downloads)))
                .when_some(it.rating.filter(|r| *r > 0.), |m, r| {
                    let n = d.map_or(0, |d| d.reviews);
                    m.child(fact("Rating", if n > 0 { format!("{r:.1} out of 5, {n} reviews") } else { format!("{r:.1} out of 5") }))
                })
                .when_some(d, |m, d| {
                    m.when(!d.license.is_empty(), |m| m.child(fact("License", d.license.clone())))
                        .when(!d.updated.is_empty(), |m| m.child(fact("Updated", d.updated.clone())))
                        .when(d.repository.starts_with("http"), |m| m.child(link("Repository", d.repository.clone(), 0)))
                        .when(d.homepage.starts_with("http") && d.homepage != d.repository, |m| m.child(link("Website", d.homepage.clone(), 1)))
                })
                .child(link("Marketplace", format!("https://open-vsx.org/extension/{}", it.id.replacen('.', "/", 1)), 2));
            readme = d.map(|d| d.readme.clone()).unwrap_or_default();
        }
        let types = match ext {
            Ext::Server(i) => servers::SERVERS[i].exts().iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join("  "),
            Ext::CodeLldb => ".rs  .c  .cpp".into(),
            Ext::Debugpy => ".py".into(),
            _ => String::new(),
        };
        // VS Code's layout: the header with its actions, then the readme (with its pictures
        // and videos, in a web view) beside a column of facts.
        let page_readme = match ext {
            Ext::Vsx(i) => self.ext_readme_view(&self.vsx[i].id),
            _ => None,
        };
        let variants_n = variants.len();
        let about = page_readme.is_none() && (!long.is_empty() || !readme.is_empty());
        let h = self.sh("ext-page");
        let info = self.smooth("ext-page", h.clone(), div()
            .id("ext-page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .px(u(20.))
                    .py(u(20.))
                    .flex()
                    .flex_col()
                    .gap(u(20.))
                    .when(!about && !long.is_empty(), |d| d.child(div().text_color(rgba(TEXT)).child(long.clone())))
                    .when(!variants.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(u(8.))
                                .child(div().text_size(u(SMALL_SIZE)).font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_2)).child("Variants"))
                                .child(div().flex().flex_wrap().gap(u(6.)).children(variants.into_iter().enumerate().map(|(j, (label, on))| {
                                    let l2 = label.clone();
                                    div()
                                        .id(("ext-variant", j))
                                        .h(u(28.))
                                        .px(u(10.))
                                        .flex()
                                        .items_center()
                                        .gap(u(6.))
                                        .rounded(u(R_ROW))
                                        .border_1()
                                        .text_size(u(SMALL_SIZE))
                                        .cursor_pointer()
                                        .when(on, |d| d.bg(rgba(ACCENT_SOFT)).border_color(rgba(ACCENT_LINE)).text_color(rgba(FOCUS)))
                                        .when(!on, |d| d.border_color(rgba(LINE_STRONG)).text_color(rgba(TEXT)).hover(|s| s.bg(rgba(ACCENT_HOVER))))
                                        .when(on, |d| d.child(icon_sized("check", FOCUS, 12.)))
                                        .child(label)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Ext::Vsx(i) = ext {
                                                this.vsx_use(i, Some(l2.clone()));
                                            }
                                            cx.notify();
                                        }))
                                }))),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .text_size(u(SMALL_SIZE))
                            .child(fact("Kind", if matches!(ext, Ext::Vsx(_)) && variants_n == 0 { "Extension".into() } else { kind.into() }))
                            .when(!types.is_empty(), |d| d.child(fact("File types", types)))
                            .child(fact("Status", r.state.clone()))
                            .child(market)
                            .child(fact(
                                "Runs",
                                if matches!(ext, Ext::Vsx(_)) {
                                    "Its code, if it has any, runs in VS Code's extension host: on this computer, or on the folder's WSL or SSH machine. KI keeps a theme's colours and pictures.".into()
                                } else {
                                    "On this computer only. KI hosts nothing.".into()
                                },
                            )),
                    )
            )
            .track_scroll(&h), cx);
        let h2 = self.sh("ext-about");
        let left = match page_readme {
            Some(view) => view,
            None => self.smooth("ext-about", h2.clone(), div()
                .id("ext-about")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(
                    div()
                        .max_w(u(760.))
                        .px(u(32.))
                        .py(u(20.))
                        .flex()
                        .flex_col()
                        .gap(u(12.))
                        .when(!long.is_empty(), |d| d.child(div().text_color(rgba(TEXT)).child(long)))
                        .children(readme.into_iter().map(|p| div().text_color(rgba(TEXT_2)).child(p))),
                )
                .track_scroll(&h2), cx).into_any_element(),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px(u(32.))
                    .pt(u(28.))
                    .pb(u(20.))
                    .border_b_1()
                    .border_color(rgba(LINE))
                    .child(
                        div()
                            .flex()
                            .gap(u(20.))
                            .child(ext_logo(&r, 88.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(u(6.))
                                    .child(div().text_size(u(22.)).font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_STRONG)).child(r.name.clone()))
                                    .child(div().text_color(rgba(TEXT_2)).child(r.about.clone()))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(u(6.))
                                            .text_size(u(SMALL_SIZE))
                                            .text_color(rgba(if busy { FOCUS } else { TEXT_3 }))
                                            .when(r.ready, |d| d.child(div().size(u(7.)).rounded_full().bg(rgba(GIT_ADDED))))
                                            .child(if busy { "Installing…".to_string() } else { r.state.clone() }),
                                    )
                                    .child(div().pt(u(6.)).flex().gap(u(8.)).children(self.ext_actions(&r).into_iter().enumerate().map(
                                        |(j, (label, primary))| {
                                            pill_button(("ext-page-do", k * 8 + j), label, primary)
                                                .h(u(30.))
                                                .when(!primary, |d| d.cursor_pointer().text_color(rgba(TEXT)).hover(|s| s.bg(rgba(ACCENT_HOVER))))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.ext_do_ui(ext, label, cx);
                                                    cx.notify();
                                                }))
                                        },
                                    ))),
                            ),
                    )
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(div().flex_1().min_w_0().flex().flex_col().child(left))
                    .child(div().w(u(300.)).flex_none().border_l_1().border_color(rgba(LINE)).flex().flex_col().child(info)),
            )
            .into_any_element()
    }

    /// GitHub: the account's repositories (switch to one, or clone it), this project's
    /// pull requests and issues, and reviews. The account itself lives in the avatar menu.
    fn profile_panel(&self, d: Div, cx: &mut Context<Self>) -> Div {
        d.child(div().id("hub-scroll").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().pb(u(8.)).child(self.github_section(cx)))
    }

    /// Opens a repository from the GitHub panel: the project itself does nothing, a clone
    /// on this computer opens in this window, anything else is cloned first.
    fn repo_open(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.hub.as_ref().and_then(|h| h.repos.get(i)) else { return };
        match r.local.clone() {
            Some(p) if p == self.root => {}
            Some(p) => self.guard_unsaved(None, window, cx, move |this, _, _| this.set_root(p)),
            None => {
                let url = r.clone.clone();
                self.clone_prompt(url, window, cx);
            }
        }
    }

    /// One repository row: its state on the left (open here, on this computer, or only on
    /// GitHub), name and owner, and what it is about.
    fn repo_row(&self, i: usize, r: &github::Repo, cx: &mut Context<Self>) -> AnyElement {
        let here = r.local.as_deref() == Some(self.root.as_path());
        let (owner, name) = r.full.split_once('/').unwrap_or(("", &r.full));
        let (ic, color, hint) = match (&r.local, here) {
            (_, true) => ("circle-check", FOCUS, "Open in this window".to_string()),
            (Some(p), _) => ("folder", TEXT_2, format!("Open {}", p.display())),
            (None, _) => ("cloud", TEXT_3, "Clone it, then open it".to_string()),
        };
        let url = r.url.clone();
        let detail = if r.about.is_empty() { format!("{owner} · {}", r.pushed) } else { format!("{owner} · {}", r.about) };
        div()
            .id(("repo", i))
            .group("repo-row")
            .h(u(44.))
            .px(u(10.))
            .flex()
            .flex_none()
            .items_center()
            .gap(u(10.))
            .rounded(u(R_ROW))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(ACCENT_HOVER)))
            .when(here, |d| d.bg(rgba(SELECT)))
            .child(div().id(("repo-state", i)).flex_none().child(icon_sized(ic, color, ICON_SM)).tooltip(tip(hint, None)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(6.))
                            .min_w_0()
                            .child(clip(name.to_string()).text_color(rgba(TEXT_STRONG)))
                            .when(r.private, |d| d.child(icon_sized("lock", TEXT_3, 12.))),
                    )
                    .child(clip(detail).text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3))),
            )
            .child(
                icon_button(("repo-web", i), "external-link")
                    .size(u(24.))
                    .flex_none()
                    .invisible()
                    .group_hover("repo-row", |s| s.visible())
                    .tooltip(tip("Open on GitHub", None))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.open_url(&url);
                    })),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.repo_open(i, window, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    fn hub_refresh(&mut self, cx: &mut Context<Self>) {
        self.hub_busy = true;
        let root = self.root.clone();
        // Clones are looked for in recent folders, beside them, and beside this one.
        let mut dirs = recent_folders();
        dirs.push(root.clone());
        let near: Vec<PathBuf> = dirs.iter().filter_map(|d| d.parent().map(Path::to_path_buf)).collect();
        dirs.extend(near);
        dirs.sort();
        dirs.dedup();
        cx.spawn(async move |this, cx| {
            let hub = cx.background_executor().spawn(async move { github::load(&root, &dirs) }).await;
            let _ = this.update(cx, |this, cx| {
                this.hub = Some(hub);
                this.hub_busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Signs in through `gh auth login --web` in the terminal (a one-time code and the
    /// browser), then watches for it to finish. Without gh, installs it first.
    fn hub_sign_in(&mut self, cx: &mut Context<Self>) {
        if self.hub.as_ref().is_some_and(|h| !h.installed) {
            self.term_run("winget install --id GitHub.cli -e --source winget", cx);
            self.status = Some("Installing the GitHub CLI; sign in once it is done".into());
            self.hub_want = true;
            return;
        }
        self.term_run("gh auth login --web --hostname github.com --git-protocol https", cx);
        self.hub_signing = true;
        cx.spawn(async move |this, cx| {
            for _ in 0..200 {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let ok = cx.background_executor().spawn(async { github::signed_in() }).await;
                let stop = this
                    .update(cx, |this, cx| {
                        let stop = ok || !this.hub_signing;
                        if ok {
                            this.hub_want = true;
                            this.status = Some("Signed in to GitHub".into());
                            cx.notify();
                        }
                        stop
                    })
                    .unwrap_or(true);
                if stop {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.hub_signing = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn hub_sign_out(&mut self, cx: &mut Context<Self>) {
        let Some(login) = self.hub.as_ref().and_then(|h| h.account.as_ref()).map(|a| a.login.clone()) else {
            return;
        };
        self.status = Some("Signing out of GitHub…".into());
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async move { github::logout(&login) }).await;
            let _ = this.update(cx, |this, cx| {
                this.status = Some(match r {
                    Ok(()) => "Signed out of GitHub".into(),
                    Err(e) => format!("Could not sign out of GitHub: {e}").into(),
                });
                this.hub_want = true;
                cx.notify();
            });
        })
        .detach();
    }

    fn hub_create(&mut self, what: &'static str, cx: &mut Context<Self>) {
        let root = self.root.clone();
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async move { github::create_web(&root, what) }).await;
            if let Err(e) = r {
                let _ = this.update(cx, |this, cx| {
                    this.status = Some(format!("GitHub: {e}").into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The avatar's menu: who is signed in, GitHub sign in / out, and a few app places.
    fn account_menu_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        type Act = std::rc::Rc<dyn Fn(&mut Ki, &mut Window, &mut Context<Ki>)>;
        let acc = self.hub.as_ref().and_then(|h| h.account.as_ref());
        let name = acc.map(|a| a.name.clone()).or_else(|| self.profile.name.clone()).unwrap_or_else(|| "Not signed in".into());
        let sub = match acc {
            Some(a) => format!("@{} on GitHub", a.login),
            None if self.hub_busy && self.hub.is_none() => "Checking GitHub…".into(),
            None => "Not signed in to GitHub".into(),
        };
        let mut rows: Vec<Option<(&'static str, &'static str, Act)>> = vec![Some((
            "github",
            "Repositories and pull requests",
            std::rc::Rc::new(|this: &mut Ki, _: &mut Window, _: &mut Context<Ki>| this.show_panel(Panel::Profile)),
        ))];
        match acc {
            Some(a) => {
                let url = a.url.clone();
                rows.push(Some(("external-link", "Your profile on GitHub", std::rc::Rc::new(move |_: &mut Ki, _: &mut Window, cx: &mut Context<Ki>| cx.open_url(&url)))));
                rows.push(Some(("repo-clone", "Clone a repository…", std::rc::Rc::new(|this: &mut Ki, w: &mut Window, cx: &mut Context<Ki>| this.run(Cmd::RemoteClone, w, cx)))));
                rows.push(Some(("refresh", "Refresh GitHub", std::rc::Rc::new(|this: &mut Ki, _: &mut Window, _: &mut Context<Ki>| this.hub_want = true))));
                rows.push(None);
                rows.push(Some(("sign-out", "Sign out of GitHub", std::rc::Rc::new(|this: &mut Ki, _: &mut Window, cx: &mut Context<Ki>| this.hub_sign_out(cx)))));
            }
            None => rows.push(Some(("sign-in", "Sign in with GitHub…", std::rc::Rc::new(|this: &mut Ki, _: &mut Window, cx: &mut Context<Ki>| this.hub_sign_in(cx))))),
        }
        rows.push(None);
        rows.push(Some(("settings", "Settings", std::rc::Rc::new(|this: &mut Ki, _: &mut Window, _: &mut Context<Ki>| this.open_settings(None)))));
        rows.push(Some(("keyboard", "Keyboard shortcuts", std::rc::Rc::new(|this: &mut Ki, w: &mut Window, cx: &mut Context<Ki>| this.run(Cmd::Shortcuts, w, cx)))));
        rows.push(Some(("refresh", "Check for updates", std::rc::Rc::new(|this: &mut Ki, w: &mut Window, cx: &mut Context<Ki>| this.run(Cmd::CheckUpdates, w, cx)))));
        let initial_of = acc.map(|a| a.login.clone()).unwrap_or_else(|| name.clone());
        let card = Self::popover_card()
            .id("account-menu")
            .occlude()
            .w(u(272.))
            .p(u(6.))
            .flex()
            .flex_col()
            .gap(u(1.))
            .text_size(u(SMALL_SIZE))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.account_menu = false;
                this.account_shut = Some(Instant::now());
                cx.notify();
            }))
            .child(
                div()
                    .px(u(8.))
                    .pt(u(6.))
                    .pb(u(10.))
                    .mb(u(4.))
                    .flex()
                    .items_center()
                    .gap(u(10.))
                    .border_b_1()
                    .border_color(rgba(LINE))
                    .child(if acc.is_none() && self.profile.name.is_none() {
                        // Signed out: a person, not the "N" of "Not signed in".
                        div().size(u(32.)).flex_none().rounded_full().bg(rgba(RAISED)).flex().items_center().justify_center().child(icon_sized("account", TEXT_2, 18.)).into_any_element()
                    } else {
                        account_pic(&initial_of, acc.and_then(|a| a.avatar.as_ref()), 32.)
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(clip(name).font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_STRONG)))
                            .child(clip(sub).text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3))),
                    ),
            )
            .children(rows.into_iter().enumerate().map(|(i, r)| match r {
                None => div().h_px().mx(u(4.)).my(u(4.)).bg(rgba(LINE)).into_any_element(),
                Some((ic, label, act)) => div()
                    .id(("account-item", i))
                    .h(u(32.))
                    .px(u(10.))
                    .flex()
                    .items_center()
                    .gap(u(10.))
                    .rounded(u(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                    .child(icon_sized(ic, TEXT_2, ICON_SM))
                    .child(div().text_color(rgba(TEXT)).child(label))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.account_menu = false;
                        act(this, window, cx);
                        cx.notify();
                    }))
                    .into_any_element(),
            }));
        div().absolute().top_full().right_0().child(deferred(
            anchored()
                .anchor(gpui::Anchor::TopRight)
                .offset(point(px(0.), u(6.)))
                .snap_to_window_with_margin(u(8.))
                .child(card),
        ))
    }

    /// The GitHub part of the account panel: sign in, or the account, the project's pull
    /// requests and issues, and review requests.
    fn github_section(&self, cx: &mut Context<Self>) -> Div {
        let note = |t: &'static str| div().px(u(10.)).pb(u(8.)).text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_2)).whitespace_normal().child(t);
        let col = div().flex().flex_col();
        let Some(h) = &self.hub else {
            return col.child(section_head("GitHub".to_string())).child(note("Checking GitHub…"));
        };
        if !h.installed {
            return col
                .child(section_head("GitHub".to_string()))
                .child(note("KI signs in to GitHub through the GitHub CLI, on your own account; it keeps no token itself."))
                .child(div().px(u(10.)).child(pill_button("gh-install", "Install GitHub CLI", true).on_click(cx.listener(|this, _, _, cx| {
                    this.hub_sign_in(cx);
                    cx.notify();
                }))));
        }
        let Some(a) = &h.account else {
            let waiting = self.hub_signing;
            return col
                .child(section_head("GitHub".to_string()))
                .child(note(if waiting {
                    "Finish in the browser: paste the code the terminal shows. This panel fills in by itself."
                } else {
                    "Sign in to see this project's pull requests and issues, and reviews waiting for you."
                }))
                .child(
                    div().px(u(10.)).child(
                        pill_button("gh-sign-in", if waiting { "Waiting for the browser…" } else { "Sign in with GitHub" }, !waiting)
                            .when(!waiting, |d| {
                                d.child(icon_sized("github", ON_ACCENT, 14.)).on_click(cx.listener(|this, _, _, cx| {
                                    this.hub_sign_in(cx);
                                    cx.notify();
                                }))
                            }),
                    ),
                );
        };
        let _ = a;
        let head = |title: &str, n: usize, new: Option<(&'static str, &'static str)>, cx: &mut Context<Self>| {
            // The count sits beside its title; the + (if any) at the row's end.
            div()
                .h(u(32.))
                .mt(u(8.))
                .px(u(10.))
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(u(6.))
                        .text_size(u(SMALL_SIZE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba(TEXT_2))
                        .child(title.to_string())
                        .child(div().text_size(u(TINY_SIZE)).font_weight(FontWeight::NORMAL).text_color(rgba(TEXT_3)).child(n.to_string())),
                )
                .when_some(new, |d, (what, tipt)| {
                    d.child(
                        icon_button(SharedString::from(format!("gh-new-{what}")), "plus")
                            .size(u(22.))
                            .tooltip(tip(tipt, None))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub_create(what, cx);
                                cx.notify();
                            })),
                    )
                })
        };
        let q = self.repo_query.trim().to_lowercase();
        let found: Vec<(usize, &github::Repo)> = h
            .repos
            .iter()
            .enumerate()
            .filter(|(_, r)| q.is_empty() || r.full.to_lowercase().contains(&q) || r.about.to_lowercase().contains(&q))
            .collect();
        const FEW: usize = 6;
        let shown = if self.repos_all || !q.is_empty() { found.len() } else { found.len().min(FEW) };
        let mut col = col
            .child(head("Repositories", h.repos.len(), None, cx).child(
                icon_button("gh-refresh", "refresh")
                    .size(u(22.))
                    .tooltip(tip(if self.hub_busy { "Refreshing…" } else { "Refresh" }, None))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub_want = true;
                        cx.notify();
                    })),
            ))
            .child(div().px(u(2.)).pb(u(4.)).child(self.text_field("repo-search", Field::RepoQuery, "Find a repository", cx)));
        for (i, r) in found.iter().take(shown) {
            col = col.child(self.repo_row(*i, r, cx));
        }
        if found.is_empty() {
            col = col.child(note(if h.repos.is_empty() { "No repositories on this account yet." } else { "No repository matches." }));
        } else if found.len() > shown || (self.repos_all && q.is_empty() && found.len() > FEW) {
            let all = self.repos_all;
            col = col.child(
                div()
                    .id("repos-more")
                    .h(u(30.))
                    .px(u(10.))
                    .flex()
                    .items_center()
                    .rounded(u(R_ROW))
                    .cursor_pointer()
                    .text_size(u(SMALL_SIZE))
                    .text_color(rgba(TEXT_2))
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT)))
                    .child(if all { "Show fewer".to_string() } else { format!("Show all {}", found.len()) })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.repos_all = !all;
                        cx.notify();
                    })),
            );
        }
        if let Some(e) = &h.error {
            col = col.child(div().px(u(10.)).pb(u(6.)).text_size(u(TINY_SIZE)).text_color(rgba(DIAG_WARN)).whitespace_normal().child(e.clone()));
        }
        if h.repo {
            col = col.child(head("Pull requests", h.prs.len(), Some(("pr", "New pull request (in the browser)")), cx));
            if h.prs.is_empty() {
                col = col.child(note("No open pull requests."));
            }
            for (i, it) in h.prs.iter().enumerate() {
                col = col.child(self.gh_row("gh-pr", i, it, true, cx));
            }
            col = col.child(head("Issues", h.issues.len(), Some(("issue", "New issue (in the browser)")), cx));
            if h.issues.is_empty() {
                col = col.child(note("No open issues."));
            }
            for (i, it) in h.issues.iter().enumerate() {
                col = col.child(self.gh_row("gh-issue", i, it, false, cx));
            }
        } else {
            col = col.child(note("This project's origin isn't on GitHub, so it has no pull requests or issues here."));
        }
        if !h.reviews.is_empty() {
            col = col.child(head("Review requests", h.reviews.len(), None, cx));
            for (i, it) in h.reviews.iter().enumerate() {
                col = col.child(self.gh_row("gh-review", i, it, false, cx));
            }
        }
        if !h.mine.is_empty() {
            col = col.child(head("Your pull requests", h.mine.len(), None, cx));
            for (i, it) in h.mine.iter().enumerate() {
                col = col.child(self.gh_row("gh-mine", i, it, false, cx));
            }
        }
        col
    }

    /// One pull request or issue: number and title, its detail under; a click opens it on
    /// GitHub; the project's pull requests can be checked out from the hover button.
    fn gh_row(&self, kind: &'static str, i: usize, it: &github::Item, checkout: bool, cx: &mut Context<Self>) -> AnyElement {
        let url = it.url.clone();
        let n = it.number;
        let pr = kind != "gh-issue";
        let target = (it.url.clone(), n);
        div()
            .id(ElementId::NamedInteger(kind.into(), i as u64))
            .group("gh-row")
            .min_h(u(44.))
            .px(u(10.))
            .py(u(4.))
            .flex()
            .items_center()
            .gap(u(8.))
            .rounded(u(R_ROW))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(ACCENT_HOVER)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(u(1.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(6.))
                            .min_w_0()
                            .child(div().flex_none().text_color(rgba(TEXT_3)).child(format!("#{n}")))
                            .child(clip(it.title.clone()).text_color(rgba(if it.draft { TEXT_2 } else { TEXT_STRONG })))
                            .when(it.draft, |d| d.child(div().flex_none().px(u(6.)).rounded_full().border_1().border_color(rgba(LINE)).text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3)).child("Draft"))),
                    )
                    .child(clip(it.detail.clone()).text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3))),
            )
            .when(checkout, |d| {
                d.child(
                    icon_button(ElementId::NamedInteger("gh-checkout".into(), n), "git-branch")
                        .size(u(24.))
                        .invisible()
                        .group_hover("gh-row", |s| s.visible())
                        .tooltip(tip("Check out this pull request (in the terminal)", None))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.term_run(&format!("gh pr checkout {n}"), cx);
                            cx.notify();
                        })),
                )
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.gh_target = Some(target.clone());
                    let mut v = vec![MenuItem::Gh(GhAct::Open)];
                    if pr {
                        v.push(MenuItem::Gh(GhAct::Diff));
                    }
                    if checkout {
                        v.push(MenuItem::Gh(GhAct::Checkout));
                    }
                    v.extend([MenuItem::Sep, MenuItem::Gh(GhAct::CopyLink)]);
                    this.ctx_menu = Some((v, ev.position));
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
            .into_any_element()
    }

    fn gh_act(&mut self, a: GhAct, cx: &mut Context<Self>) {
        let Some((url, n)) = self.gh_target.clone() else { return };
        match a {
            GhAct::Open => cx.open_url(&url),
            GhAct::CopyLink => cx.write_to_clipboard(ClipboardItem::new_string(url)),
            GhAct::Checkout => self.term_run(&format!("gh pr checkout {n}"), cx),
            GhAct::Diff => {
                // Shown as a read-only .diff file, kept in the settings folder.
                let root = self.root.clone();
                self.status = Some(format!("Loading #{n}'s changes…").into());
                let task = cx.background_executor().spawn(async move { github::pr_diff(&root, &url) });
                cx.spawn(async move |this, cx| {
                    let r = task.await;
                    let _ = this.update(cx, |this, cx| {
                        let file = settings::config_dir().join("github").join(format!("pr-{n}.diff"));
                        let r = r.and_then(|text| {
                            std::fs::create_dir_all(settings::config_dir().join("github")).map_err(|e| e.to_string())?;
                            std::fs::write(&file, text).map_err(|e| e.to_string())
                        });
                        match r {
                            Ok(()) => {
                                this.status = None;
                                this.open(file);
                                if let Some(b) = this.buf_mut() {
                                    b.readonly = true;
                                }
                            }
                            Err(e) => this.status = Some(e.into()),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    /// Who last changed the caret line of tab `ti` (focused, saved files in a repo),
    /// asked of git once the caret rests there.
    fn blame_for(&mut self, ti: usize, cx: &mut Context<Self>) -> Option<String> {
        if self.active != Some(ti) || !self.git.repo || !self.settings.on(settings::Key::InlineBlame) {
            return None;
        }
        let t = self.tabs.get(ti)?;
        let b = t.buf()?;
        if b.dirty() || b.sel().is_some() || b.readonly {
            return None;
        }
        let path = t.path()?.to_path_buf();
        let key = (path.clone(), b.cur.row, b.edits);
        if let Some((k, text)) = &self.blame
            && *k == key
        {
            return text.clone();
        }
        let rel = path.strip_prefix(&self.root).ok()?.to_string_lossy().replace('\\', "/");
        let (root, row) = (self.root.clone(), key.1);
        self.blame = Some((key.clone(), None));
        self.blame_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let text = cx.background_executor().spawn(async move { git::blame_line(&root, &rel, row) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.blame.as_ref().is_some_and(|b| b.0 == key) {
                    this.blame = Some((key, text));
                    cx.notify();
                }
            });
        }));
        None
    }

    /// Width left for the editor column, in unzoomed px (what `u` takes).
    pub(crate) fn column_w(&self) -> f32 {
        let side = if self.show_sidebar { self.sidebar_w } else { 0. };
        let agent = if self.show_agent { self.agent_w } else { 0. };
        self.win_w * 100. / zoom() as f32 - side - agent - 16.
    }

    /// ☰: the menus, opened below the button.
    fn menu_button(&self, cx: &mut Context<Self>) -> Div {
        let menu = match self.popover {
            Popover::Menu { menu, sel } => Some((menu, sel)),
            _ => None,
        };
        let menus = menu.map(|(m, sel)| self.menus_card(m, sel, cx).into_any_element());
        div()
            .relative()
            .flex_none()
            .child(
                bar_button("menu", "menu")
                    .map(|d| match menu {
                        Some(_) => d.bg(rgba(SELECT)),
                        None => d.tooltip(tip("Menu", None)),
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.popover = match menu {
                                Some(_) => Popover::None,
                                None => Popover::Menu { menu: 0, sel: None },
                            };
                            cx.notify();
                        }),
                    ),
            )
            .when_some(menus, |d, card| {
                d.child(
                    div()
                        .absolute()
                        .top(u(BUTTON + 6.))
                        .left_0()
                        .child(deferred(anchored().snap_to_window().child(card))),
                )
            })
    }

    /// The panel switcher: a floating bar at the bottom of the sidebar card, one
    /// icon per panel with a tooltip.
    fn sidebar_dock(&self, cx: &mut Context<Self>) -> Div {
        let changes = self.git.changes.len();
        // A circle for one digit; a pill only when the number needs it.
        let badge = |n: usize| div()
            .absolute()
            .top(u(-4.))
            .right(u(-6.))
            .h(u(16.))
            .when(n < 10, |d| d.w(u(16.)))
            .when(n >= 10, |d| d.px(u(4.)))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(rgba(OVERLAY))
            .bg(rgba(FOCUS))
            .text_size(u(9.))
            .line_height(u(9.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgba(ON_ACCENT))
            .child(if n > 99 {
                "99+".into()
            } else {
                n.to_string()
            });
        let active_web = self.active_tab().and_then(|t| match &t.doc {
            Doc::Web { url, .. } => Some(url.clone()),
            _ => None,
        });
        // As many 32 px buttons as the width holds (36 px each with spacing); past that the
        // last slot is More, which lists the rest and leads to Change the dock.
        let keys = self.dock_list();
        let fit = (((self.sidebar_w - 16.) / 36.).floor() as usize).max(2);
        let spill = keys.len() + 1 > fit;
        let (keys, rest) = if spill { (keys[..fit - 1].to_vec(), keys[fit - 1..].to_vec()) } else { (keys, vec![]) };
        let entries = keys.into_iter().enumerate().filter_map(|(i, k)| {
            let item = dock_item(&k)?;
            let (ic, label, cmd) = dock_look(&item);
            let on = match &item {
                DockItem::Panel(p) => self.panel == *p,
                DockItem::Browser => active_web.as_deref() == Some(""),
                DockItem::Web(_, url) => active_web.as_deref() == Some(url.as_str()),
                DockItem::Ext(id, _) => matches!(self.panel, Panel::Ext(i) if self.exthost.containers.get(i as usize).is_some_and(|c| &c.id == id)),
            };
            let el = div()
                .id(("dock", i))
                .relative()
                .size(u(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(u(R_ROW))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                .when(on, |d| d.bg(rgba(SELECT)))
                .child(match &item {
                    DockItem::Web(name, _) => avatar(name, 18.).into_any_element(),
                    DockItem::Ext(id, _) => self.ext_container_icon(id, if on { TEXT_STRONG } else { TEXT_2 }, 16.),
                    _ => icon(ic, if on { TEXT_STRONG } else { TEXT_2 }).into_any_element(),
                })
                .tooltip(tip(label, cmd.and_then(|c| self.keys(c))))
                .on_click(cx.listener(move |this, _, _, cx| {
                    match &item {
                        DockItem::Panel(p) => this.show_panel(*p),
                        DockItem::Browser => this.open_browser(),
                        DockItem::Web(_, url) => this.open_web(url.clone()),
                        DockItem::Ext(id, _) => this.show_ext_container(id),
                    }
                    cx.notify();
                }));
            Some(match k.as_str() {
                "git" if changes > 0 => el.child(badge(changes)),
                k if k.starts_with("ext|") && self.ext_badge(k.split('|').nth(1).unwrap_or("")) > 0 => {
                    el.child(badge(self.ext_badge(k.split('|').nth(1).unwrap_or(""))))
                }
                "debug" if self.debug.as_ref().is_some_and(|s| !matches!(s.state, dap::State::Ended(_))) => {
                    el.child(div().absolute().top(u(5.)).right(u(5.)).size(u(7.)).rounded_full().bg(rgba(GIT_ADDED)))
                }
                _ => el,
            })
        }).collect::<Vec<_>>();
        let last = if spill {
            icon_button("dock-more", "ellipsis")
                .size(u(32.))
                .when(self.dock_more, |d| d.bg(rgba(SELECT)))
                .tooltip(tip("More", None))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dock_more = !this.dock_more;
                    cx.notify();
                }))
        } else {
            icon_button("dock-more", "plus")
                .size(u(32.))
                .when(self.dock_menu, |d| d.bg(rgba(SELECT)))
                .tooltip(tip("Change the dock", None))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dock_menu = !this.dock_menu;
                    cx.notify();
                }))
        };
        let more = div()
            .relative()
            .child(last)
            .when(self.dock_more && spill, |d| {
                d.child(
                    div().absolute().top(u(-8.)).right_0().child(
                        deferred(anchored().anchor(gpui::Anchor::BottomRight).snap_to_window_with_margin(u(8.)).child(self.dock_more_card(rest, cx)))
                            .with_priority(2),
                    ),
                )
            })
            .when(self.dock_menu, |d| {
                d.child(
                    div().absolute().top(u(-8.)).right_0().child(
                        deferred(anchored().anchor(gpui::Anchor::BottomRight).snap_to_window_with_margin(u(8.)).child(self.dock_menu_card(cx)))
                            .with_priority(2),
                    ),
                )
            });
        div().flex_none().pt(u(8.)).px(u(2.)).child(
            div()
                .h(u(44.))
                .flex()
                .items_center()
                .justify_around()
                .px(u(4.))
                .rounded(u(10.))
                .bg(rgba(OVERLAY))
                .border_1()
                .border_color(rgba(LINE_STRONG))
                .shadow_md()
                .children(entries)
                .child(more),
        )
    }

    // ---------- browser tab ----------

    /// Opens a browser tab at `url` (empty: the start page), or goes to the tab already
    /// showing it.
    fn open_web(&mut self, url: String) {
        if let Some(i) = self.tabs.iter().position(|t| matches!(&t.doc, Doc::Web { url: u, .. } if *u == url)) {
            self.show_tab(i);
            return;
        }
        self.web_next += 1;
        let id = self.web_next;
        if url.is_empty() {
            self.web_ports = web::dev_servers();
            self.field = Some(Field::WebUrl);
        }
        self.web_url = url.clone();
        let title = if url.is_empty() { "New tab".to_string() } else { url.clone() };
        self.push_tab(title.into(), Doc::Web { id, url });
    }

    /// Points the browser tab `ti` at `url` (its page is made on the next frame).
    fn web_load(&mut self, ti: usize, url: String) {
        let Some(Doc::Web { id, url: u }) = self.tabs.get_mut(ti).map(|t| &mut t.doc) else { return };
        match self.webs.get(id) {
            Some(Ok(p)) => p.go(&url),
            _ => {
                *u = url.clone();
                self.webs.remove(id);
            }
        }
        self.web_url = url;
    }

    fn web_submit(&mut self) {
        let url = web::address(&self.web_url);
        self.field = None;
        if let Some(ti) = self.active
            && !url.is_empty()
        {
            self.web_load(ti, url);
        }
    }

    /// Makes the pages of shown browser tabs, drops closed ones, and shows only those in
    /// view with nothing open over them (a web view draws over everything in its box).
    fn web_sync(&mut self, window: &Window, cx: &mut Context<Self>) {
        // Not split: no panes, just the active tab.
        let in_view = if self.panes.is_empty() { self.active.into_iter().collect() } else { self.pane_tabs() };
        let shown: Vec<u32> = in_view
            .into_iter()
            .filter_map(|t| match self.tabs.get(t).map(|t| &t.doc) {
                Some(Doc::Web { id, url }) if !url.is_empty() => Some(*id),
                _ => None,
            })
            .collect();
        let make: Vec<(u32, String)> = self
            .tabs
            .iter()
            .filter_map(|t| match &t.doc {
                // An extension's page ("kiwv:") is made in `ext_web_sync`.
                Doc::Web { id, url } if shown.contains(id) && !url.starts_with("kiwv:") && !self.webs.contains_key(id) && !self.web_making.contains(id) => Some((*id, url.clone())),
                _ => None,
            })
            .collect();
        if let Some(h) = web::handle(window) {
            for (id, url) in make {
                self.web_making.push(id);
                // Made in a task, outside this update: making one runs the message loop.
                cx.spawn(async move |this, cx| {
                    let page = web::Page::new(&h, &url).map(Rc::new);
                    let _ = this.update(cx, |this, cx| {
                        this.web_making.retain(|&i| i != id);
                        this.webs.insert(id, page);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        let live: Vec<u32> = self.tabs.iter().filter_map(|t| if let Doc::Web { id, .. } = t.doc { Some(id) } else { None }).collect();
        self.webs.retain(|id, _| live.contains(id));
        let over = self.popover != Popover::None || self.ctx_menu.is_some() || self.account_menu || self.dock_menu || self.dock_more;
        for (id, p) in &self.webs {
            if let Ok(p) = p {
                p.show(!over && shown.contains(id));
            }
        }
        // The address bar follows the page unless it is being typed in.
        if self.field != Some(Field::WebUrl)
            && let Some(Doc::Web { id, url }) = self.active_tab().map(|t| &t.doc)
        {
            self.web_url = match self.webs.get(id) {
                Some(Ok(p)) => p.state.borrow().url.clone(),
                _ => url.clone(),
            };
        }
    }

    /// Takes in what pages reported: titles name their tabs; links that asked for a new
    /// window open in a new tab. True if anything changed.
    fn web_tick(&mut self) -> bool {
        let mut got = false;
        let mut open = vec![];
        for t in &mut self.tabs {
            let Doc::Web { id, .. } = &t.doc else { continue };
            let Some(Ok(p)) = self.webs.get(id) else { continue };
            let mut s = p.state.borrow_mut();
            if !std::mem::take(&mut s.changed) {
                continue;
            }
            got = true;
            open.extend(s.new_tab.take());
            let name = if s.title.trim().is_empty() { s.url.clone() } else { s.title.clone() };
            if !name.is_empty() {
                t.title = name.into();
            }
        }
        for u in open {
            self.open_web(u);
        }
        got
    }

    /// A browser tab: back, forward, reload, the address, pin, developer tools and open
    /// outside; under them the page (or the start page, or why there is none).
    fn web_view(&self, ti: usize, id: u32, url: String, cx: &mut Context<Self>) -> AnyElement {
        let page = self.webs.get(&id).and_then(|p| p.as_ref().ok()).cloned();
        let err = self.webs.get(&id).and_then(|p| p.as_ref().err()).cloned();
        let (loading, title, cur) = match &page {
            Some(p) => {
                let s = p.state.borrow();
                (s.loading, s.title.clone(), if s.url.is_empty() { url.clone() } else { s.url.clone() })
            }
            None => (false, String::new(), url.clone()),
        };
        let nav = |key: &'static str, ic: &'static str, label: &'static str, js: &'static str| {
            icon_button(key, ic)
                .size(u(28.))
                .tooltip(tip(label, None))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(Ok(p)) = this.webs.get(&id) {
                        p.run(js);
                    }
                    cx.notify();
                }))
        };
        let pin_key = format!("web|{}|{cur}", if title.trim().is_empty() { cur.clone() } else { title.replace('|', " ") });
        let pinned = self.dock_list().iter().any(|k| k.starts_with("web|") && k.ends_with(&format!("|{cur}")));
        let open_url = cur.clone();
        let bar = div()
            .h(u(44.))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.))
            .px(u(8.))
            .border_b_1()
            .border_color(rgba(if loading { FOCUS } else { LINE }))
            .child(nav("web-back", "arrow-left", "Back", "history.back()"))
            .child(nav("web-fwd", "arrow-right", "Forward", "history.forward()"))
            .child(nav("web-reload", "refresh", "Reload", "location.reload()"))
            .child(div().flex_1().min_w_0().child(self.text_field("web-url", Field::WebUrl, "Address, a port like 3000, or a search", cx)))
            .when(!cur.is_empty(), |d| {
                d.child(
                    icon_button("web-pin", "star")
                        .size(u(28.))
                        .when(pinned, |d| d.bg(rgba(SELECT)))
                        .tooltip(tip(if pinned { "Unpin from the dock" } else { "Pin to the dock" }, None))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            match this.dock_list().into_iter().find(|k| k.starts_with("web|") && k.ends_with(&format!("|{}", open_url_of(&pin_key)))) {
                                Some(k) => this.dock_toggle(&k),
                                None => this.dock_toggle(&pin_key),
                            }
                            cx.notify();
                        })),
                )
                .child(
                    icon_button("web-dev", "debug-alt")
                        .size(u(28.))
                        .tooltip(tip("Developer tools", None))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(Ok(p)) = this.webs.get(&id) {
                                p.devtools();
                            }
                            cx.notify();
                        })),
                )
                .child(
                    icon_button("web-out", "external-link")
                        .size(u(28.))
                        .tooltip(tip("Open in your browser", None))
                        .on_click(move |_, _, cx| cx.open_url(&open_url)),
                )
            });
        let body = if url.is_empty() {
            let ports = self.web_ports.clone();
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(u(10.))
                .child(icon_sized("globe", TEXT_3, 32.))
                .child(div().text_color(rgba(TEXT_STRONG)).font_weight(FontWeight::SEMIBOLD).child("Open a page"))
                .child(div().text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_3)).child(if ports.is_empty() {
                    "Type an address above. No dev server is answering on the usual ports yet."
                } else {
                    "Type an address above, or open a dev server that is running:"
                }))
                .child(div().flex().flex_wrap().justify_center().gap(u(8.)).children(ports.into_iter().map(|p| {
                    pill_button(("web-port", p as usize), format!("localhost:{p}"), false)
                        .h(u(30.))
                        .cursor_pointer()
                        .text_color(rgba(TEXT))
                        .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.web_load(ti, format!("http://localhost:{p}"));
                            cx.notify();
                        }))
                })))
                .into_any_element()
        } else if let Some(e) = err {
            let out = url.clone();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(u(10.))
                .child(div().text_color(rgba(TEXT_2)).child(e))
                .child(pill_button("web-sys", "Open in your browser", true).on_click(move |_, _, cx| cx.open_url(&out)))
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .bg(rgba(CARD))
                .child(
                    canvas(
                        move |b, _, _| {
                            if let Some(p) = &page {
                                p.place(b);
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .into_any_element()
        };
        div().flex_1().min_h_0().flex().flex_col().child(bar).child(body).into_any_element()
    }

    /// Goes to the browser's start-page tab, or opens one.
    fn open_browser(&mut self) {
        self.open_web(String::new());
    }

    // ---------- dock ----------

    /// The dock's entries, as kept in settings (`dock.items`, one per line).
    fn dock_list(&self) -> Vec<String> {
        let s = self.settings.text("dock.items");
        let s = if s.is_empty() { DOCK_DEFAULT } else { s };
        s.lines().filter(|l| dock_item(l).is_some()).map(String::from).collect()
    }

    /// Adds an entry to the dock's end, or takes it off.
    fn dock_toggle(&mut self, key: &str) {
        let mut v = self.dock_list();
        match v.iter().position(|k| k == key) {
            Some(i) => {
                v.remove(i);
            }
            None => v.push(key.to_string()),
        }
        let joined = v.join("\n");
        self.settings.set_text("dock.items", if v.is_empty() { "none" } else { &joined });
        self.save_settings();
    }

    /// The dock's More: the entries that did not fit, then Change the dock.
    fn dock_more_card(&self, rest: Vec<String>, cx: &mut Context<Self>) -> impl IntoElement {
        let row = |id: ElementId| {
            div()
                .id(id)
                .h(u(32.))
                .px(u(10.))
                .flex()
                .items_center()
                .gap(u(10.))
                .rounded(u(R_ROW))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(ACCENT_HOVER)))
        };
        Self::popover_card()
            .w(u(220.))
            .p(u(6.))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.dock_more = false;
                cx.notify();
            }))
            .children(rest.into_iter().enumerate().filter_map(|(i, k)| {
                let item = dock_item(&k)?;
                let (ic, label, _) = dock_look(&item);
                Some(
                    row(("dock-rest", i).into())
                        .child(match &item {
                            DockItem::Web(name, _) => avatar(name, 16.).into_any_element(),
                            DockItem::Ext(id, _) => self.ext_container_icon(id, TEXT_2, 16.),
                            _ => icon(ic, TEXT_2).into_any_element(),
                        })
                        .child(clip(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dock_more = false;
                            match &item {
                                DockItem::Panel(p) => this.show_panel(*p),
                                DockItem::Browser => this.open_browser(),
                                DockItem::Web(_, url) => this.open_web(url.clone()),
                                DockItem::Ext(id, _) => this.show_ext_container(id),
                            }
                            cx.notify();
                        })),
                )
            }))
            .child(div().h_px().mx(u(4.)).my(u(4.)).bg(rgba(LINE)))
            .child(
                row("dock-change".into())
                    .child(icon("plus", TEXT_2))
                    .child(clip("Change the dock…"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dock_more = false;
                        this.dock_menu = true;
                        cx.notify();
                    })),
            )
    }

    /// The dock's +: every entry it can hold, ticked when it is there.
    fn dock_menu_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.dock_list();
        let mut keys: Vec<String> = DOCK_CHOICES.iter().map(|s| s.to_string()).collect();
        keys.extend(self.ext_dock_keys());
        let more: Vec<String> = list.iter().filter(|k| !keys.contains(k)).cloned().collect();
        keys.extend(more);
        Self::popover_card()
            .w(u(240.))
            .p(u(6.))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.dock_menu = false;
                cx.notify();
            }))
            .child(div().px(u(10.)).pt(u(4.)).pb(u(6.)).text_size(u(SMALL_SIZE)).font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_2)).child("In the dock"))
            .children(keys.into_iter().enumerate().filter_map(|(i, k)| {
                let item = dock_item(&k)?;
                let on = list.contains(&k);
                let (ic, label, _) = dock_look(&item);
                Some(
                    div()
                        .id(("dock-pick", i))
                        .h(u(32.))
                        .px(u(10.))
                        .flex()
                        .items_center()
                        .gap(u(10.))
                        .rounded(u(R_ROW))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                        .child(div().size(u(16.)).flex_none().when(on, |d| d.child(icon("check", TEXT_STRONG))))
                        .child(match &item {
                            DockItem::Web(name, _) => avatar(name, 16.).into_any_element(),
                            DockItem::Ext(id, _) => self.ext_container_icon(id, TEXT_2, 16.),
                            _ => icon(ic, TEXT_2).into_any_element(),
                        })
                        .child(clip(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dock_toggle(&k);
                            cx.notify();
                        })),
                )
            }))
            .child(
                div()
                    .px(u(10.))
                    .pt(u(6.))
                    .pb(u(4.))
                    .text_size(u(TINY_SIZE))
                    .text_color(rgba(TEXT_3))
                    .child("Pin any page with the star in a browser tab: docs, a whiteboard, your app on localhost."),
            )
    }

    // ---------- history ----------

    fn history_toggle(&mut self, hash: &str) {
        self.history_open = match &self.history_open {
            Some((h, _)) if h == hash => None,
            _ => Some((hash.to_string(), git::commit_files(&self.root, hash))),
        };
    }

    /// History: the branch's commits, newest first; a commit opens to its files, and a
    /// file opens what that commit changed in it, side by side.
    fn history_panel(&self, d: Div, cx: &mut Context<Self>) -> Div {
        if !self.git.repo {
            return d.child(note("history", "No history", "This folder is not a git repository."));
        }
        let rows = self.history.iter().enumerate().map(|(i, c)| {
            let open = self.history_open.as_ref().filter(|(h, _)| *h == c.hash).map(|(_, f)| f.clone());
            let hash = c.hash.clone();
            let row = div()
                .id(("hist", i))
                .min_h(u(44.))
                .px(u(10.))
                .py(u(4.))
                .flex()
                .flex_col()
                .justify_center()
                .gap(u(1.))
                .rounded(u(R_ROW))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                .when(open.is_some(), |d| d.bg(rgba(SELECT)))
                .child(clip(c.subject.clone()).text_color(rgba(TEXT_STRONG)))
                .child(clip(format!("{} · {} · {}", c.hash, c.author, c.when)).text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.history_toggle(&hash);
                    cx.notify();
                }));
            let files = open.unwrap_or_default().into_iter().enumerate().map(|(j, (s, path))| {
                let (h, p) = (self.history[i].hash.clone(), path.clone());
                div()
                    .id(ElementId::NamedInteger("hist-file".into(), ((i as u64) << 16) | j as u64))
                    .h(u(ROW_H))
                    .pl(u(22.))
                    .pr(u(10.))
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .rounded(u(R_ROW))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                    .child(div().w(u(12.)).flex_none().text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3)).child(s.to_string()))
                    .child(clip(path))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_diff_at(&p, Some(&h));
                        cx.notify();
                    }))
            });
            div().flex().flex_col().child(row).children(files.collect::<Vec<_>>())
        }).collect::<Vec<_>>();
        d.child(
            section_head(match &self.history_file {
                Some(f) => format!("History of {}  {}", f.rsplit('/').next().unwrap_or(f), self.history.len()),
                None => format!("History  {}", self.history.len()),
            })
            .when(self.history_file.is_some(), |d| {
                d.child(
                    icon_button("hist-all", "x")
                        .size(u(24.))
                        .tooltip(tip("Show all commits", None))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.history_file = None;
                            this.history = git::log(&this.root, 200, None);
                            cx.notify();
                        })),
                )
            })
            .child(
                icon_button("hist-refresh", "refresh")
                    .size(u(24.))
                    .tooltip(tip("Refresh", None))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.history = git::log(&this.root, 200, this.history_file.as_deref());
                        cx.notify();
                    })),
            ),
        )
        .child(div().id("history").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().gap(u(2.)).children(rows))
    }

    /// The menu names, and the open one's items beside them.
    fn menus_card(
        &self,
        menu: usize,
        sel: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("menus")
            .flex()
            .items_start()
            .gap(u(4.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if matches!(this.popover, Popover::Menu { .. }) {
                    this.popover = Popover::None;
                    cx.notify();
                }
            }))
            // The box around both cards covers empty space too (under the shorter one):
            // a click there is outside the menus. The cards keep their own clicks.
            .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                if matches!(this.popover, Popover::Menu { .. }) {
                    this.popover = Popover::None;
                    cx.notify();
                }
            }))
            .child(
                Self::popover_card()
                    .relative()
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .w(u(200.))
                    .p(u(6.))
                    .children(MENUS.iter().enumerate().map(|(i, (name, _))| {
                        let on = i == menu;
                        div()
                        .id(ElementId::NamedInteger("menu-root".into(), i as u64))
                        .h(u(32.))
                        .px(u(10.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .rounded(u(R_ROW))
                        .cursor_pointer()
                        .text_color(rgba(if on { TEXT_STRONG } else { TEXT }))
                        .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                        .when(on, |d| d.bg(rgba(SELECT)))
                        .when(on && sel.is_none(), |d| {
                            d.border_1().border_color(rgba(FOCUS))
                        })
                        .child(*name)
                        .child(icon_sized("chevron-right", TEXT_3, 14.))
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            if *hovered
                                && matches!(this.popover, Popover::Menu { menu, .. } if menu != i)
                            {
                                this.popover = Popover::Menu { menu: i, sel: None };
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_menu(i);
                            cx.notify();
                        }))
                    })),
            )
            .child(
                div()
                    .mt(u(menu as f32 * 32.))
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .child(self.menu_card(MENUS[menu].1, sel, cx)),
            )
    }

    fn menu_card(
        &self,
        items: &[Option<Cmd>],
        sel: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        Self::popover_card()
            .relative()
            .min_w(u(280.))
            .p(u(6.))
            .children(items.iter().enumerate().map(|(i, item)| {
                match *item {
                    None => div()
                        .h_px()
                        .mx(u(4.))
                        .my(u(6.))
                        .bg(rgba(LINE))
                        .into_any_element(),
                    Some(cmd) => {
                        let on = self.enabled(cmd);
                        let label = COMMANDS.iter().find(|c| c.0 == cmd).map_or("", |c| c.2);
                        let selected = sel == Some(i);
                        div()
                            .id(ElementId::NamedInteger("menu-item".into(), i as u64))
                            .whitespace_nowrap()
                            .h(u(32.))
                            .px(u(10.))
                            .flex()
                            .items_center()
                            .gap(u(24.))
                            .rounded(u(R_ROW))
                            .text_color(rgba(if !on {
                                TEXT_3
                            } else if selected {
                                TEXT_STRONG
                            } else {
                                TEXT
                            }))
                            .when(on, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                                    .when(selected, |d| d.bg(rgba(SELECT)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.run(cmd, window, cx);
                                        cx.notify();
                                    }))
                            })
                            .child(clip(label).flex_1())
                            .children(self.hint(cmd))
                            .into_any_element()
                    }
                }
            }))
    }

    /// The tabs of pane `k` (all tabs when the editor is not split).
    fn tabs_row(&self, k: Option<usize>, cx: &mut Context<Self>) -> impl IntoElement {
        let close_keys = self.keys(Cmd::CloseTab);
        const KEYS: [&str; 6] = ["tabs", "tabs1", "tabs2", "tabs3", "tabs4", "tabs5"];
        let handle = self.sh(KEYS[k.unwrap_or(0).min(5)]);
        let group = k.and_then(|k| self.panes.get(k)).map(|p| p.id);
        let focused = k.is_none_or(|k| k == self.focus_at);
        let shown = match k {
            Some(k) if !focused => Some(self.panes[k].tab),
            _ => self.active,
        };
        let list: Vec<usize> = (0..self.tabs.len()).filter(|&i| group.is_none_or(|g| self.tabs[i].group == g)).collect();
        if k.is_none() && self.tabs_seen.replace(self.active) != self.active {
            if let Some(pos) = self.active.and_then(|a| list.iter().position(|&i| i == a)) {
                handle.scroll_to_item(pos);
            }
        }
        let wheel = handle.clone();
        div()
            .id(("tabs-row", k.unwrap_or(99)))
            .flex()
            .w_full()
            .whitespace_nowrap()
            .gap(u(4.))
            .px(u(8.))
            .pt(u(8.))
            .overflow_x_scroll()
            .track_scroll(&handle)
            // An up/down wheel moves the row sideways: there is nothing to scroll up or down.
            .on_scroll(cx.listener(move |_, ev: &ScrollEvent, window, cx| {
                let d = ev.delta.pixel_delta(window.line_height());
                let max = wheel.max_offset().x;
                if max <= px(0.) || d.y.abs() <= d.x.abs() {
                    return;
                }
                let o = wheel.offset();
                wheel.set_offset(point((o.x + d.y).max(-max).min(px(0.)), o.y));
                cx.stop_propagation();
                cx.notify();
            }))
            .children(list.into_iter().map(|i| {
                let t = &self.tabs[i];
                let on = shown == Some(i);
                let dirty = t.dirty() || self.ext_tab_dirty(i);
                div()
                    .id(ElementId::NamedInteger("tab".into(), i as u64))
                    .group("tab")
                    .flex_none()
                    .h(u(TAB_H))
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .pl(u(12.))
                    .pr(u(6.))
                    .rounded(u(R_ROW))
                    .cursor_pointer()
                    .text_color(rgba(if on && focused { TEXT_STRONG } else { TEXT_2 }))
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                    .when(on, |d| d.bg(rgba(if focused { RAISED } else { HOVER })))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.ctx_menu = Some((Self::tab_menu_items(i), ev.position));
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            this.request_close(i, window, cx);
                            cx.notify();
                        }),
                    )
                    .on_drag(DragTab(i, t.title.clone()), |d, _, _, cx| {
                        let name = d.1.clone();
                        cx.new(|_| DragGhost(name))
                    })
                    .drag_over::<DragTab>(|s, _, _, _| s.bg(rgba(SELECT)))
                    .on_drop(cx.listener(move |this, d: &DragTab, _, cx| {
                        this.move_tab(d.0, i);
                        cx.notify();
                    }))
                    .when(t.path().is_some(), |d| d.child(file_mark(&t.title, TEXT_3)))
                    .when_some(self.ext_tab_icon(&t.doc), |d, ic| d.child(ic))
                    .child(clip(t.title.clone()).max_w(u(200.)).when(t.transient && t.buf().is_some_and(|b| b.edits == 0), |d| d.italic()))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                        if ev.click_count() >= 2 {
                            this.tabs[i].transient = false;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .id(ElementId::NamedInteger("close".into(), i as u64))
                            .size(u(22.))
                            .tooltip(tip("Close tab", close_keys.clone()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .relative()
                            .rounded(u(6.))
                            .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                            .when(dirty, |d| {
                                d.child(dot().group_hover("tab", |s| s.invisible()))
                            })
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(dirty || !on, |d| {
                                        d.invisible().group_hover("tab", |s| s.visible())
                                    })
                                    .child(icon_sized(
                                        "x",
                                        if on { TEXT_STRONG } else { TEXT_2 },
                                        14.,
                                    )),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.request_close(i, window, cx);
                                cx.notify();
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if i < this.tabs.len() {
                            this.show_tab(i);
                            cx.notify();
                        }
                    }))
            }))
    }

    /// The start page with no folder open: open one, or pick a recent one.
    fn welcome(&self, cx: &mut Context<Self>) -> AnyElement {
        let recent = recent_folders();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .pb(u(80.))
            .child(
                div()
                    .w(u(420.))
                    .flex()
                    .flex_col()
                    .gap(u(18.))
                    .child(ki_mark(56., TEXT_STRONG))
                    .child(div().text_size(u(17.)).text_color(rgba(TEXT_2)).child("Open a folder to start working."))
                    .child(
                        div()
                            .flex()
                            .gap(u(8.))
                            .child(
                                pill_button("welcome-open", "Open folder…", true)
                                    .child(div().text_color(rgba(ON_ACCENT)).opacity(0.7).children(self.keys(Cmd::OpenFolder)))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.run(Cmd::OpenFolder, window, cx);
                                        cx.notify();
                                    })),
                            )
                            // A new user's other ways in: a repository, or another machine.
                            .children([("welcome-clone", "Clone repository…", Some(Cmd::RemoteClone)), ("welcome-remote", "Connect to…", None)].map(
                                |(id, label, cmd)| {
                                    pill_button(id, label, false)
                                        .text_color(rgba(TEXT_STRONG))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(rgba(HOVER)))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            match cmd {
                                                Some(c) => this.run(c, window, cx),
                                                // WSL, SSH, dev container, codespace: the status bar's list.
                                                None => this.open_quick_open(">Remote: "),
                                            }
                                            cx.notify();
                                        }))
                                },
                            )),
                    )
                    .when(!recent.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(u(2.))
                                .child(div().pb(u(4.)).text_size(u(SMALL_SIZE)).font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_2)).child("Recent"))
                                .children(recent.into_iter().take(6).enumerate().map(|(i, p)| {
                                    let name = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
                                    let full = tilde(&p.display().to_string());
                                    div()
                                        .id(("recent", i))
                                        .h(u(30.))
                                        .px(u(8.))
                                        .mx(u(-8.))
                                        .flex()
                                        .items_center()
                                        .gap(u(10.))
                                        .rounded(u(R_ROW))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                                        .child(icon("folder", TEXT_2))
                                        .child(div().flex_none().text_color(rgba(FOCUS)).child(name))
                                        .child(clip_path(full).text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_3)))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_root(p.clone());
                                            cx.notify();
                                        }))
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// The editor area with no file open; with no folder open, a start page.
    fn empty_state(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.no_folder {
            return self.welcome(cx);
        }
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
                    .children(
                        [
                            (Cmd::QuickOpen, "Search files"),
                            (Cmd::ToggleSidebar, "Sidebar"),
                            (Cmd::ToggleAgent, "Agent"),
                            (Cmd::Shortcuts, "Shortcuts"),
                        ]
                        .into_iter()
                        .filter_map(|(c, label)| {
                            self.hint(c).map(|k| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(u(8.))
                                    .mx(u(6.))
                                    .child(k)
                                    .child(label)
                            })
                        }),
                    ),
            )
            .into_any_element()
    }

    /// The editor caret as the cursor settings ask: its shape, its pulse and its glide.
    fn caret_el(&self, x: Pixels, row: usize, edits: u64) -> AnyElement {
        use settings::Key as K;
        let s = &self.settings;
        let style = s.get(K::CursorStyle) as usize;
        let blink = s.get(K::CursorBlink) as usize;
        let line = u(code_line());
        let cw = self.cw;
        let (x, w, top, h) = match style {
            1 => (x, cw, u(2.), line - u(4.)),
            2 => (x, cw, line - u(4.), u(2.)),
            3 => (x - px(0.5), px(1.), u(2.), line - u(4.)),
            _ => (x - px(1.), px(s.get(K::CursorWidth)), u(2.), line - u(4.)),
        };
        let key = ((row as u64) << 40) ^ ((f32::from(x).to_bits() as u64) << 8) ^ edits;
        let (prow, px0, pkey) = self.caret_prev.get();
        if pkey != key {
            let first = pkey == u64::MAX;
            self.caret_from.set(if first { (row, f32::from(x)) } else { (prow, px0) });
            self.caret_prev.set((row, f32::from(x), key));
        }
        let (frow, fx) = self.caret_from.get();
        let dx = fx - f32::from(x);
        let dy = (frow as f32 - row as f32) * f32::from(line);
        let base = if style == 1 { 0.55 } else { 1. };
        let bar = div().size_full().bg(rgba(TEXT_STRONG)).opacity(base);
        let bar: AnyElement = if blink == 4 {
            bar.into_any_element()
        } else {
            bar.with_animation(
                ElementId::NamedInteger("caret-blink".into(), key),
                gpui::Animation::new(Duration::from_millis(1100)).repeat(),
                move |d, t| d.opacity(base * caret_alpha(blink, t)),
            )
            .into_any_element()
        };
        let shell = div().absolute().top(top).left(x).w(w).h(h).child(bar);
        // A glide only for short hops; a jump across the file just lands.
        if !s.on(K::SmoothCaret) || (dx == 0. && dy == 0.) || dy.abs() > f32::from(line) * 40. {
            return shell.into_any_element();
        }
        shell
            .with_animation(
                ElementId::NamedInteger("caret-glide".into(), key),
                gpui::Animation::new(Duration::from_millis(110)).with_easing(gpui::ease_out_quint()),
                move |d, t| d.left(x + px(dx * (1. - t))).top(top + px(dy * (1. - t))),
            )
            .into_any_element()
    }

    /// The code of tab `ti`; only the focused pane has a caret, cards and the find bar.
    fn code_view(&self, ti: usize, cx: &mut Context<Self>) -> AnyElement {
        let tab = &self.tabs[ti];
        let focused = self.active == Some(ti);
        let len = match self.wrap_of(ti) {
            Some(w) => w.segs.len(),
            None => tab.buf().map_or(0, |b| b.screen_len()),
        };
        let bounds = match self.other_pane(ti) {
            Some(k) if !focused => self.panes[k].bounds.clone(),
            _ => self.code_bounds.clone(),
        };
        let (focus, view) = (self.focus.clone(), cx.entity());
        let typing = !self.term_active() && focused;
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .id(("code", ti))
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !*inside {
                    this.mouse_left_code();
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    if this.active != Some(ti) {
                        this.focus_pane(ti);
                    }
                    this.ctx_menu = Some((this.editor_menu_items(), ev.position));
                    cx.notify();
                }),
            )
            .child(
                uniform_list(
                    "lines",
                    len,
                    cx.processor(move |this, screen: Range<usize>, window, cx| {
                        let blame = this.blame_for(ti, cx);
                        if this.top_rows.insert(ti, screen.start) != Some(screen.start) {
                            cx.notify();
                        }
                        let Some(t) = this.tabs.get(ti) else { return vec![] };
                        let Some(b) = t.buf() else { return vec![] };
                        let focused = this.active == Some(ti);
                        let conflicts = b.conflicts();
                        // Screen rows to file rows (folds hide some); `range` spans them.
                        // With word wrap a long line takes several screen rows: each draws
                        // the whole line shifted left by x0 and cut off at x1.
                        // (screen row, file row, display bytes s..e, x0, x1)
                        let wrap = this.wrap_of(ti);
                        let items: Vec<(usize, usize, usize, usize, f32, f32, f32)> = screen
                            .map(|i| match wrap.and_then(|w| w.segs.get(i)) {
                                Some(&(r, s, e, x0, x1)) => (i, r, s, e, x0, x1, wrap.and_then(|w| w.ind.get(i)).copied().unwrap_or(0.)),
                                None => (i, b.screen_to_row(i), 0, usize::MAX, 0., f32::INFINITY, 0.),
                            })
                            .collect();
                        let rows: Vec<usize> = items.iter().map(|it| it.1).collect();
                        let range = rows.first().map_or(0..0, |&f| f..rows[rows.len() - 1] + 1);
                        let (cw, gw) = (this.cw, this.gutter_w());
                        let h = if wrap.is_some() { px(0.) } else { t.hscroll };
                        let sel = b.sel();
                        // ponytail: finds every match on each paint; cache per edit if big files lag.
                        let diags = this.row_diags(ti, &range);
                        let lens_path = t.path().map(Path::to_path_buf);
                        let lenses: Vec<(usize, usize, String)> = lens_path
                            .as_ref()
                            .filter(|_| this.settings.on(settings::Key::CodeLens))
                            .and_then(|p| this.intel.lenses.get(p))
                            .map_or(vec![], |v| {
                                v.iter()
                                    .enumerate()
                                    .filter(|(_, l)| range.contains(&l.row))
                                    .filter_map(|(i, l)| Some((l.row, i, l.title()?.to_string())))
                                    .collect()
                            });
                        let current_line = this.settings.on(settings::Key::CurrentLine);
                        let numbers = this.settings.on(settings::Key::LineNumbers);
                        let relative = this.settings.get(settings::Key::LineNumbers) == 2.;
                        let rulers: Vec<f32> = this.settings.text_of(settings::Key::Rulers)
                            .split(',')
                            .filter_map(|v| v.trim().parse::<usize>().ok())
                            .map(|c| c as f32)
                            .collect();
                        let gutter_marks = this.settings.on(settings::Key::GitGutter);
                        let marks: Vec<(usize, git::Mark)> = t
                            .path()
                            .filter(|_| gutter_marks)
                            .and_then(|p| this.marks.get(p))
                            .map_or(vec![], |m| {
                                m.1.iter()
                                    .filter(|(r, _)| range.contains(r))
                                    .copied()
                                    .collect()
                            });
                        let matches: Vec<(Pos, Pos)> = (if focused { this.find_matches() } else { vec![] })
                            .into_iter()
                            .filter(|(a, _)| range.contains(&a.row))
                            .collect();
                        // x range of a.col..z.col on `row`, for ranges over several lines;
                        // a whole line also covers one cell for its newline.
                        // On-screen bands for a.col..z.col on `row` (right-to-left text can
                        // split one range into several); a whole line also covers one cell
                        // for its newline.
                        let span = |row: usize, l: &editor::Line, (a, z): (Pos, Pos)| {
                            if !(a.row..=z.row).contains(&row) {
                                return vec![];
                            }
                            let c = caret(window, l);
                            let s = if row == a.row { l.dbyte(a.col) } else { 0 };
                            let e = if row == z.row {
                                l.dbyte(z.col)
                            } else {
                                l.display.len()
                            };
                            let mut v = c.bands(s, e);
                            if row != z.row {
                                v.push((c.width(), c.width() + cw));
                            }
                            v
                        };
                        let brackets = b.matching_bracket();
                        // Other uses of the word under the caret, when nothing is selected
                        // and Find isn't showing its own.
                        let word_hits: Vec<(Pos, Pos)> = (focused && sel.is_none() && matches.is_empty())
                            .then(|| b.word_here())
                            .flatten()
                            .map_or(vec![], |w| b.word_hits(&w, range.clone()));
                        let guides = this.settings.on(settings::Key::IndentGuides);
                        let unit = (this.settings.get(settings::Key::TabSize) as usize).max(1);
                        let levels = if this.settings.on(settings::Key::BracketColours) { b.bracket_levels(range.clone()) } else { vec![] };
                        let bps: Vec<usize> = t.path().and_then(|p| this.breakpoints.get(p)).cloned().unwrap_or_default();
                        let bp_kinds: HashMap<usize, (String, String)> = t
                            .path()
                            .map(|p| this.bp_extra.iter().filter(|(k, _)| k.0 == p).map(|(k, v)| (k.1, v.clone())).collect())
                            .unwrap_or_default();
                        let paused_at = this.debug_line(t.path());
                        // Copilot's suggestion: its first line after the caret, the rest under it.
                        let ghost: Option<(usize, Vec<String>)> = this.ghost().filter(|_| focused).map(|g| {
                            let tabs = " ".repeat(unit);
                            (g.at.row, g.text.split('\n').map(|l| l.replace('\t', &tabs)).collect())
                        });
                        items
                            .iter()
                            .map(|&(si, ix, s, e, x0, x1, ind)| {
                                let (first, last) = (s == 0, x1.is_infinite());
                                // Cards open on the screen row that holds their spot.
                                let here = |d: usize| d >= s && (d < e || last);
                                // Mouse x on this row to x in the line.
                                let dx = px(x0 - ind);
                                let folded = b.folded_at(ix);
                                let foldable = folded || b.fold_end(ix).is_some();
                                let l = &b.lines[ix];
                                let on = ix == b.cur.row;
                                let link = this.link_on(ix).filter(|_| focused);
                                // Merge conflict: current side green, incoming side accent.
                                let tint = conflicts.iter().find(|c| (c.0..=c.3).contains(&ix)).and_then(|c| {
                                    if ix < c.1 {
                                        Some(DIFF_ADD)
                                    } else if ix > c.2 {
                                        Some(ACCENT_SOFT)
                                    } else {
                                        None
                                    }
                                });
                                let conflict_start = last && conflicts.iter().any(|c| c.0 == ix);
                                let conflict_end = last && conflicts.iter().any(|c| c.3 == ix);
                                let band =
                                    |(s, e): (Pixels, Pixels)| div().absolute().left(s).w(e - s);
                                let text = div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left(-h - px(x0))
                                    .flex()
                                    .items_center()
                                    .children(rulers.iter().map(|&c| {
                                        div().absolute().top_0().bottom_0().left(cw * c).w(px(1.)).bg(rgba(LINE))
                                    }))
                                    .when(guides && first, |d| {
                                        d.children((0..b.indent_cols(ix)).step_by(unit).map(|c| {
                                            div().absolute().top_0().bottom_0().left(cw * c as f32).w(px(1.)).bg(rgba(LINE_STRONG))
                                        }))
                                    })
                                    .children(
                                        word_hits
                                            .iter()
                                            .filter(|(a, _)| a.row == ix)
                                            .flat_map(|&m| span(ix, l, m))
                                            .map(|r| band(r).top(u(2.)).bottom(u(2.)).rounded(u(3.)).bg(rgba(SELECT)))
                                            .collect::<Vec<_>>(),
                                    )
                                    .children(
                                        sel.map_or(vec![], |r| span(ix, l, r)).into_iter().map(
                                            |r| band(r).top_0().bottom_0().bg(rgba(CODE_SELECT)),
                                        ),
                                    )
                                    .children(
                                        matches
                                            .iter()
                                            .filter(|(a, _)| a.row == ix)
                                            .flat_map(|&m| {
                                                let now = sel == Some(m);
                                                span(ix, l, m).into_iter().map(move |r| {
                                                    band(r)
                                                        .top(u(2.))
                                                        .bottom(u(2.))
                                                        .rounded(u(3.))
                                                        .bg(rgba(if now {
                                                            FIND_CURRENT
                                                        } else {
                                                            FIND_MATCH
                                                        }))
                                                })
                                            })
                                            .collect::<Vec<_>>(),
                                    )
                                    .children(
                                        brackets
                                            .into_iter()
                                            .flat_map(|(x, y)| [x, y])
                                            .filter(|p| p.row == ix)
                                            .flat_map(|p| {
                                                span(ix, l, (p, Pos::new(p.row, p.col + 1)))
                                            })
                                            .map(|r| {
                                                band(r)
                                                    .top(u(2.))
                                                    .bottom(u(2.))
                                                    .rounded(u(2.))
                                                    .border_1()
                                                    .border_color(rgba(TEXT_3))
                                            })
                                            .collect::<Vec<_>>(),
                                    )
                                    .child(
                                        StyledText::new(l.display.clone())
                                            .with_highlights(with_brackets(&l.highlights, levels.get(ix.wrapping_sub(range.start)))),
                                    )
                                    .when(conflict_end, |d| {
                                        d.child(div().ml(u(16.)).font_family(UI_FONT).text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_3)).child("Incoming change"))
                                    })
                                    .when(conflict_start, |d| {
                                        d.child(div().ml(u(16.)).font_family(UI_FONT).text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_3)).child("Current change"))
                                            .child(div().ml(u(16.)).flex().gap(u(12.)).font_family(UI_FONT).text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_2)).children(
                                            [("Accept current", 0u8), ("Accept incoming", 1), ("Accept both", 2)].map(|(label, keep)| {
                                                div()
                                                    .id(ElementId::NamedInteger("conflict".into(), ix as u64 * 4 + keep as u64))
                                                    .cursor_pointer()
                                                    .hover(|s| s.text_color(rgba(FOCUS)))
                                                    .child(label)
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.focus_pane(ti);
                                                            if let Some(b) = this.buf_mut() {
                                                                b.resolve(ix, keep);
                                                            }
                                                            cx.notify();
                                                        }),
                                                    )
                                            }),
                                        ))
                                    })
                                    .when(last && lenses.iter().any(|l| l.0 == ix), |d| {
                                        d.child(div().ml(u(24.)).flex().gap(u(12.)).font_family(UI_FONT).text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_3)).children(
                                            lenses.iter().filter(|l| l.0 == ix).map(|(_, i, title)| {
                                                let (i, p) = (*i, lens_path.clone());
                                                div()
                                                    .id(ElementId::NamedInteger("lens".into(), i as u64))
                                                    .cursor_pointer()
                                                    .hover(|s| s.text_color(rgba(FOCUS)))
                                                    .child(title.clone())
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.focus_pane(ti);
                                                            if let Some(p) = &p {
                                                                this.run_lens(p, i, cx);
                                                            }
                                                            cx.notify();
                                                        }),
                                                    )
                                            }),
                                        ))
                                    })
                                    .when_some(blame.clone().filter(|_| on && last), |d, text| {
                                        d.child(div().ml(u(24.)).text_color(rgba(TEXT_3)).child(text))
                                    })
                                    .when(folded && last, |d| {
                                        d.child(
                                            div()
                                                .id(("fold-more", ix))
                                                .ml(u(8.))
                                                .px(u(6.))
                                                .rounded(u(4.))
                                                .bg(rgba(RAISED))
                                                .border_1()
                                                .border_color(rgba(LINE))
                                                .text_color(rgba(TEXT_3))
                                                .text_size(u(SMALL_SIZE))
                                                .line_height(u(16.))
                                                .cursor_pointer()
                                                .child("⋯")
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.focus_pane(ti);
                                                        if let Some(b) = this.buf_mut() {
                                                            b.unfold(ix);
                                                        }
                                                        cx.notify();
                                                    }),
                                                ),
                                        )
                                    })
                                    .children(
                                        diags
                                            .iter()
                                            .filter(|d| d.3)
                                            .flat_map(|&(a, z, ..)| span(ix, l, (a, z)))
                                            .map(|r| band(r).top_0().bottom_0().bg(rgba(DIAG_FADE)))
                                            .collect::<Vec<_>>(),
                                    )
                                    .children(
                                        diags
                                            .iter()
                                            .filter(|d| d.2 <= 3)
                                            .flat_map(|&(a, z, sev, _)| {
                                                span(ix, l, (a, z)).into_iter().map(move |r| {
                                                    band(r).bottom(u(1.)).h(px(2.)).bg(rgba(
                                                        match sev {
                                                            1 => DIAG_ERROR,
                                                            2 => DIAG_WARN,
                                                            _ => DIAG_INFO,
                                                        },
                                                    ))
                                                })
                                            })
                                            .collect::<Vec<_>>(),
                                    )
                                    .children(
                                        link.map_or(vec![], |r| span(ix, l, r))
                                            .into_iter()
                                            .map(|r| band(r).bottom(u(2.)).h(px(1.)).bg(rgba(FOCUS))),
                                    )
                                    .when_some(
                                        (on && focused && here(l.dbyte(b.cur.col)))
                                            .then(|| this.completion_card(cx))
                                            .flatten(),
                                        |d, card| {
                                            let x = caret(window, l).x(l.dbyte(b.cur.col));
                                            d.child(
                                                div().absolute().left(x).top(u(code_line())).child(
                                                    deferred(
                                                        anchored().snap_to_window().child(card),
                                                    )
                                                    .with_priority(2),
                                                ),
                                            )
                                        },
                                    )
                                    .when_some(
                                        (on && focused && here(l.dbyte(b.cur.col)))
                                            .then(|| this.signature_card(ix))
                                            .flatten(),
                                        |d, card| {
                                            let x = caret(window, l).x(l.dbyte(b.cur.col));
                                            d.child(
                                                div().absolute().left(x).top_0().child(
                                                    deferred(
                                                        anchored()
                                                            .anchor(gpui::Anchor::BottomLeft)
                                                            .snap_to_window()
                                                            .child(card),
                                                    )
                                                    .with_priority(2),
                                                ),
                                            )
                                        },
                                    )
                                    .when_some(
                                        (focused && first && this.hunk_card == Some(ix))
                                            .then(|| this.hunk_view(ix, cx))
                                            .flatten(),
                                        |d, card| {
                                            d.child(
                                                div().absolute().left(h).top(u(code_line())).child(
                                                    deferred(anchored().snap_to_window().child(card))
                                                        .with_priority(2),
                                                ),
                                            )
                                        },
                                    )
                                    .when_some(
                                        this.hover_card(ix, cx)
                                            .filter(|(p, _)| (if focused { this.intel.hover_tab.is_none() } else { this.intel.hover_tab == Some(ti) }) && here(l.dbyte(p.col))),
                                        |d, (p, card)| {
                                        let x = caret(window, l).x(l.dbyte(p.col));
                                        d.child(
                                            div().absolute().left(x).top(u(code_line())).child(
                                                deferred(anchored().snap_to_window().child(card))
                                                    .with_priority(2),
                                            ),
                                        )
                                    })
                                    .children(
                                        b.marked
                                            .map_or(vec![], |r| span(ix, l, r))
                                            .into_iter()
                                            .map(|r| {
                                                band(r)
                                                    .bottom(u(2.))
                                                    .h(px(1.5))
                                                    .bg(rgba(TEXT_STRONG))
                                            }),
                                    )
                                    .when_some(ghost.clone().filter(|g| g.0 == ix && last), |d, (_, lines)| {
                                        let x = caret(window, l).x(l.dbyte(b.cur.col));
                                        d.child(div().absolute().left(x).top_0().bottom_0().flex().items_center().text_color(rgba(TEXT_3)).child(lines[0].clone()))
                                            .when(lines.len() > 1, |d| {
                                                d.child(
                                                    div().absolute().left_0().top(u(code_line())).min_w(px(600.)).bg(rgba(CARD)).text_color(rgba(TEXT_3)).children(
                                                        lines[1..].iter().map(|t| div().h(u(code_line())).flex().items_center().child(if t.is_empty() { " ".to_string() } else { t.clone() })),
                                                    ),
                                                )
                                            })
                                    })
                                    .when(on && focused && !b.readonly, |d| {
                                        d.child(this.caret_el(caret(window, l).x(l.dbyte(b.cur.col)), ix, b.edits))
                                    })
                                    // the other carets and their selections
                                    .children(
                                        b.extra
                                            .iter()
                                            .filter(|e| e.0 != e.1)
                                            .flat_map(|&(c, a)| span(ix, l, (c.min(a), c.max(a))))
                                            .map(|r| band(r).top_0().bottom_0().bg(rgba(CODE_SELECT)))
                                            .collect::<Vec<_>>(),
                                    )
                                    .children(b.extra.iter().filter(|e| e.0.row == ix).map(|e| {
                                        div()
                                            .absolute()
                                            .top(u(2.))
                                            .bottom(u(2.))
                                            .left(caret(window, l).x(l.dbyte(e.0.col)) - px(1.))
                                            .w(px(2.))
                                            .bg(rgba(TEXT_STRONG))
                                    }));
                                div()
                                    .id(si)
                                    .w_full()
                                    .h(u(code_line()))
                                    .flex()
                                    .whitespace_nowrap()
                                    .cursor(if link.is_some() { CursorStyle::PointingHand } else { CursorStyle::IBeam })
                                    .when(on && sel.is_none() && current_line, |d| {
                                        d.bg(rgba(CODE_ROW))
                                    })
                                    .when_some(tint, |d, t| d.bg(rgba(t)))
                                    .when(paused_at == Some(ix), |d| d.bg(rgba(DEBUG_LINE)))
                                    .child(
                                        div()
                                            .relative()
                                            .group("gutter")
                                            .w(gw)
                                            .pr(u(22.))
                                            .flex_none()
                                            .child(
                                                div()
                                                    .id(("bp", ix))
                                                    .absolute()
                                                    .left_0()
                                                    .top_0()
                                                    .bottom_0()
                                                    .w(u(16.))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor_pointer()
                                                    .when(first, |d| {
                                                        d.child(
                                                            div()
                                                                .size(u(9.))
                                                                .rounded_full()
                                                                .bg(rgba(match bp_kinds.get(&ix) {
                                                                    Some((_, log)) if !log.is_empty() => FOCUS,
                                                                    Some(_) => DIAG_WARN,
                                                                    None => DIAG_ERROR,
                                                                }))
                                                                .when(!bps.contains(&ix), |d| {
                                                                    d.opacity(0.).group_hover("gutter", |s| s.opacity(0.35))
                                                                }),
                                                        )
                                                    })
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.focus_pane(ti);
                                                            this.toggle_breakpoint(ix);
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .on_mouse_down(
                                                        MouseButton::Right,
                                                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                                            let Some(p) = this.tabs.get(ti).and_then(Tab::path).map(Path::to_path_buf) else { return };
                                                            if this.breakpoints.get(&p).is_some_and(|r| r.contains(&ix)) {
                                                                cx.stop_propagation();
                                                                this.bp_menu(p, ix, ev.position);
                                                                cx.notify();
                                                            }
                                                        }),
                                                    ),
                                            )
                                            .when(foldable && first, |d| {
                                                d.child(
                                                    div()
                                                        .id(("fold", ix))
                                                        .absolute()
                                                        .right(u(11.))
                                                        .top_0()
                                                        .bottom_0()
                                                        .flex()
                                                        .items_center()
                                                        .cursor_pointer()
                                                        .when(!folded, |d| {
                                                            d.opacity(0.)
                                                                .group_hover("gutter", |s| {
                                                                    s.opacity(1.)
                                                                })
                                                        })
                                                        .child(icon_sized(
                                                            if folded {
                                                                "chevron-right"
                                                            } else {
                                                                "chevron-down"
                                                            },
                                                            TEXT_3,
                                                            11.,
                                                        ))
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(move |this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                this.focus_pane(ti);
                                                                if let Some(b) = this.buf_mut() {
                                                                    b.toggle_fold(ix);
                                                                }
                                                                cx.notify();
                                                            }),
                                                        ),
                                                )
                                            })
                                            .children(marks.iter().filter(|m| first && m.0 == ix).map(
                                                |&(_, m)| {
                                                    let d = div()
                                                        .id(("mark", ix))
                                                        .absolute()
                                                        .cursor_pointer()
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(move |this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                this.focus_pane(ti);
                                                                this.hunk_card = Some(ix);
                                                                cx.notify();
                                                            }),
                                                        );
                                                    match m {
                                                        git::Mark::Deleted => d
                                                            .right(u(5.5))
                                                            .bottom(u(-3.))
                                                            .h(u(6.))
                                                            .w(u(8.))
                                                            .rounded(u(3.))
                                                            .bg(rgba(GIT_DELETED)),
                                                        _ => d
                                                            .right(u(8.))
                                                            .top_0()
                                                            .bottom_0()
                                                            .w(u(3.))
                                                            .bg(rgba(if m == git::Mark::Added {
                                                                GIT_ADDED
                                                            } else {
                                                                GIT_MODIFIED
                                                            })),
                                                    }
                                                },
                                            ))
                                            .flex()
                                            .items_center()
                                            .justify_end()
                                            .text_color(rgba(if on { TEXT_2 } else { GUTTER }))
                                            .when(numbers && first, |d| {
                                                // Relative: the distance from the cursor's line, which keeps its own number.
                                                let n = if relative && ix != b.cur.row { ix.abs_diff(b.cur.row) } else { ix + 1 };
                                                d.child(n.to_string())
                                            }),
                                    )
                                    .child(div().relative().flex_1().overflow_hidden().child(
                                        if first && last {
                                            text
                                        } else {
                                            div()
                                                .absolute()
                                                .top_0()
                                                .bottom_0()
                                                .left(px(ind))
                                                // Short of x1, where the next row's first letter begins.
                                                .when(!last, |d| d.w(px(x1 - x0 - 1.)))
                                                .when(last, |d| d.right_0())
                                                .overflow_hidden()
                                                .child(text)
                                        },
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |this, ev: &MouseDownEvent, window, cx| {
                                                this.focus_pane(ti);
                                                this.code_mouse_down(ix, ev, dx, window, cx);
                                                cx.notify();
                                            },
                                        ),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, ev: &MouseDownEvent, window, _| {
                                            this.focus_pane(ti);
                                            this.code_right_down(ix, ev.position.x + dx, window);
                                        }),
                                    )
                                    .on_mouse_move(cx.listener(
                                        move |this, ev: &MouseMoveEvent, window, cx| {
                                            if this.active != Some(ti) {
                                                // Hover works in the other pane too.
                                                if !this.dragging && this.hover_move(ti, ix, ev.position.x + dx, window) {
                                                    cx.notify();
                                                }
                                            } else if this.dragging {
                                                this.code_mouse_drag(ix, ev, dx, window);
                                                cx.notify();
                                            } else {
                                                let at = Some((ix, ev.position.x + dx));
                                                let link = this.link_move(at, ev.modifiers.secondary(cx), window);
                                                if this.hover_move(ti, ix, ev.position.x + dx, window) || link {
                                                    cx.notify();
                                                }
                                            }
                                        },
                                    ))
                            })
                            .collect()
                    }),
                )
                .track_scroll(&tab.scroll)
                .flex_1()
                .pt(u(10.))
                .when(focused, |d| d.mr(self.minimap_w()))
                .font_family(code_font())
                .text_size(u(code_size()))
                .text_color(rgba(CODE)),
            )
            .child(
                canvas(
                    move |b, _, _| bounds.set(b),
                    move |b, _, window, cx| {
                        if typing {
                            window.handle_input(&focus, ElementInputHandler::new(b, view), cx)
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            // Sideways scrolling anywhere over the code, painted above the list so it sees
            // the wheel first. It does not block clicks.
            .child(
                div()
                    .id("code-hwheel")
                    .absolute()
                    .inset_0()
                    .on_scroll(cx.listener(move |this, ev: &ScrollEvent, window, cx| {
                        if this.active == Some(ti) && this.code_wheel(ev, window) {
                            cx.stop_propagation();
                            cx.notify();
                            return;
                        }
                        let Some(h) = this.tabs.get(ti).map(|t| t.scroll.0.borrow().base_handle.clone()) else { return };
                        if this.smooth_wheel(format!("code{ti}").into(), &h, ev, window) {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    })),
            )
            .when_some(self.sticky(ti, cx), |d, s| d.child(s))
            .when(focused && self.settings.on(settings::Key::Minimap), |d| {
                d.child(self.minimap(ti, cx))
            })
            .child(self.scrollbar(ElementId::NamedInteger("code-bar".into(), ti as u64), self.tabs[ti].scroll.0.borrow().base_handle.clone(), cx).top(u(10.)))
            .when(self.find && focused, |d| d.child(self.find_bar(cx)))
            .when(focused && self.field == Some(Field::Rename), |d| {
                d.child(self.rename_bar(cx))
            })
            .when(focused && self.field == Some(Field::AiEdit), |d| d.child(self.ai_edit_bar(cx)))
            .into_any_element()
    }

    /// Sticky scroll: the lines opening the blocks at the top of the view, pinned
    /// there; a click goes to one.
    fn sticky(&self, ti: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.settings.on(settings::Key::StickyScroll) {
            return None;
        }
        let t = &self.tabs[ti];
        let b = t.buf()?;
        let screen = *self.top_rows.get(&ti)?;
        let top = match self.wrap_of(ti) {
            Some(w) => w.segs.get(screen)?.0,
            None if screen < b.screen_len() => b.screen_to_row(screen),
            None => return None,
        };
        if screen == 0 {
            return None;
        }
        let rows = b.scopes_above(top, 4);
        if rows.is_empty() {
            return None;
        }
        let gw = self.gutter_w();
        let h = t.hscroll;
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right(if self.active == Some(ti) { self.minimap_w() } else { px(0.) })
                .bg(rgba(CARD))
                .border_b_1()
                .border_color(rgba(LINE_STRONG))
                .font_family(code_font())
                .text_size(u(code_size()))
                .text_color(rgba(CODE))
                .children(rows.into_iter().map(|r| {
                    let l = &b.lines[r];
                    div()
                        .id(("sticky", r))
                        .relative()
                        .h(u(code_line()))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(HOVER)))
                        .child(div().w(gw).pr(u(22.)).flex_none().flex().justify_end().text_color(rgba(GUTTER)).child((r + 1).to_string()))
                        .child(
                            div().relative().flex_1().h_full().overflow_hidden().child(
                                div().absolute().top_0().bottom_0().left(-h).flex().items_center().child(
                                    StyledText::new(l.display.clone()).with_highlights(l.highlights.clone()),
                                ),
                            ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.focus_pane(ti);
                                if let Some(b) = this.buf_mut() {
                                    b.move_to(Pos::new(r, 0), false);
                                    let item = match this.wrap_of(ti) {
                                        Some(_) => this.wrap_seg(r, 0).unwrap_or(0),
                                        None => this.tabs[ti].buf().map_or(0, |b| b.row_to_screen(r)),
                                    };
                                    this.tabs[ti].scroll.scroll_to_item(item, ScrollStrategy::Top);
                                }
                                cx.notify();
                            }),
                        )
                }))
                .into_any_element(),
        )
    }

    fn shortcuts_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let ui = &self.shortcuts;
        let action = |id: ElementId, ic: &str, label: &'static str| {
            div()
                .id(id)
                .h(u(28.))
                .px(u(8.))
                .flex()
                .flex_none()
                .items_center()
                .gap(u(6.))
                .rounded(u(R_ROW))
                .cursor_pointer()
                .text_size(u(SMALL_SIZE))
                .text_color(rgba(TEXT_2))
                .hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT_STRONG)))
                .child(icon_sized(ic, TEXT_2, ICON_SM))
                .child(label)
        };
        // "Ctrl K" "then" "Ctrl S" as key caps.
        let caps = |binding: &str| {
            div().flex().items_center().gap(u(4.)).children(
                binding.split(' ').enumerate().flat_map(|(n, stroke)| {
                    let then = (n > 0).then(|| {
                        div()
                            .px(u(2.))
                            .text_size(u(TINY_SIZE))
                            .text_color(rgba(TEXT_3))
                            .child("then")
                            .into_any_element()
                    });
                    then.into_iter().chain(
                        keymap::pretty_stroke(stroke)
                            .into_iter()
                            .map(|k| kbd(k).into_any_element()),
                    )
                }),
            )
        };
        let rows = COMMANDS
            .iter()
            .enumerate()
            .map(|(i, &(cmd, _, label, _, about))| {
                let selected = i == ui.sel;
                let recording = selected && ui.recording;
                let keys = self.keymap.get(cmd);
                let reveal = move |d: Stateful<Div>| {
                    d.when(!selected, |d| {
                        d.invisible().group_hover("sc-row", |s| s.visible())
                    })
                };
                let cell = if recording {
                    div()
                        .flex()
                        .items_center()
                        .gap(u(10.))
                        .child(
                            div()
                                .h(u(30.))
                                .px(u(8.))
                                .flex()
                                .items_center()
                                .rounded(u(R_ROW))
                                .border_1()
                                .border_color(rgba(FOCUS))
                                .text_color(rgba(TEXT_STRONG))
                                .map(|d| {
                                    if ui.keys.is_empty() {
                                        d.child("Press keys")
                                    } else {
                                        d.child(caps(&ui.keys.join(" ")))
                                    }
                                }),
                        )
                        .child(
                            div()
                                .text_size(u(SMALL_SIZE))
                                .text_color(rgba(TEXT_2))
                                .child(if ui.keys.is_empty() {
                                    "Esc cancels"
                                } else {
                                    "Enter saves · another key makes a chord · Esc cancels"
                                }),
                        )
                } else if keys.is_empty() {
                    div().text_color(rgba(TEXT_3)).child("No shortcut")
                } else {
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(u(14.))
                        .children(keys.iter().enumerate().map(|(n, k)| {
                            let k = k.clone();
                            div()
                                .flex()
                                .items_center()
                                .gap(u(2.))
                                .child(caps(&k))
                                .child(reveal(
                                    div()
                                        .id(ElementId::NamedInteger(
                                            format!("sc-x-{n}").into(),
                                            i as u64,
                                        ))
                                        .size(u(22.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(u(6.))
                                        .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                                        .child(icon_sized("x", TEXT_2, 13.))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.shortcuts.sel = i;
                                            this.keymap.remove(cmd, &k);
                                            this.save_keymap(None);
                                            cx.notify();
                                        })),
                                ))
                        }))
                };
                div()
                    .id(ElementId::NamedInteger("sc".into(), i as u64))
                    .group("sc-row")
                    .max_w(u(860.))
                    .min_h(u(ITEM_H + 4.))
                    .py(u(4.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(12.))
                    .px(u(12.))
                    .rounded(u(R_ROW))
                    .cursor_pointer()
                    .border_2()
                    .border_color(rgba(if selected { FOCUS } else { 0 }))
                    .text_color(rgba(if selected { TEXT_STRONG } else { TEXT }))
                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                    .when(selected, |d| d.bg(rgba(SELECT)))
                    .child(
                        div()
                            .w(u(300.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .child(clip(label))
                            .child(
                                div()
                                    .child(about)
                                    .text_size(u(SMALL_SIZE))
                                    .text_color(rgba(TEXT_3)),
                            ),
                    )
                    .child(div().flex_1().child(cell))
                    .when(!self.keymap.is_default(cmd) && !recording, |d| {
                        d.child(reveal(
                            action(
                                ElementId::NamedInteger("sc-reset".into(), i as u64),
                                "rotate-ccw",
                                "Reset",
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.shortcuts.sel = i;
                                    let lost = this.keymap.reset(cmd);
                                    this.save_keymap(Some((&COMMANDS[i].3.join(", "), lost)));
                                    cx.notify();
                                },
                            )),
                        ))
                    })
                    .when(!recording, |d| {
                        d.child(reveal(
                            action(
                                ElementId::NamedInteger("sc-add".into(), i as u64),
                                "keyboard",
                                "Add",
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.start_recording(i);
                                    cx.notify();
                                },
                            )),
                        ))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.start_recording(i);
                        cx.notify();
                    }))
            });
        // Rows are direct children of the scroller so the selected one can be scrolled to.
        div()
            .id("shortcuts")
            .track_scroll(&self.shortcuts.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(u(24.))
            .pt(u(20.))
            .pb(u(24.))
            .flex()
            .flex_col()
            .gap(u(2.))
                    .child(
                        div()
                            .max_w(u(860.))
                            .flex()
                            .items_center()
                            .gap(u(12.))
                            .px(u(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(u(UI_SIZE + 6.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgba(TEXT_STRONG))
                                    .child("Keyboard shortcuts"),
                            )
                            .child(action("sc-reset-all".into(), "rotate-ccw", "Reset all").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.reset_shortcuts();
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .max_w(u(860.))
                            .px(u(12.))
                            .pt(u(4.))
                            .pb(u(12.))
                            .text_color(rgba(TEXT_2))
                            .child(
                                "Click a command, or arrow to it and press Enter, then press the keys. A shortcut can be two presses in a row, like Ctrl K then Ctrl S. \
                                 A command can have several shortcuts: Add gives it another, x removes one, Backspace removes the last.",
                            ),
                    )
                    .when_some(ui.notice.clone(), |d, n| {
                        d.child(
                            div()
                                .max_w(u(836.))
                                .mx(u(12.))
                                .mb(u(10.))
                                .px(u(12.))
                                .py(u(8.))
                                .rounded(u(R_ROW))
                                .bg(rgba(RAISED))
                                .text_color(rgba(TEXT_STRONG))
                                .child(n),
                        )
                    })
                    .children(rows)
                    .child(
                        div()
                            .px(u(12.))
                            .pt(u(14.))
                            .text_size(u(SMALL_SIZE))
                            .text_color(rgba(TEXT_3))
                            .child(format!("Saved to {}", Keymap::file().display())),
                    )
            .into_any_element()
    }

    // ---------- updates ----------

    fn check_updates() -> std::sync::mpsc::Receiver<Result<Option<(String, String)>, String>> {
        update::cleanup();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(update::check());
        });
        rx
    }

    fn update_tick(&mut self) -> bool {
        if let Some(r) = self.notes_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.notes_rx = None;
            if let Ok(p) = r {
                // The notes open as a page, after whatever the session reopened.
                self.open(p);
                if let Some(a) = self.active {
                    self.tabs[a].preview = true;
                    self.tabs[a].title = format!("What's new in KI {}", env!("CARGO_PKG_VERSION")).into();
                }
                if let Some(b) = self.buf_mut() {
                    b.readonly = true;
                }
                return true;
            }
        }
        // A KI left open still hears about new releases: look again every 6 hours.
        if self.update_rx.is_none() && self.update.is_none() && self.update_checked.elapsed() > Duration::from_secs(6 * 3600) {
            self.update_checked = std::time::Instant::now();
            self.update_rx = Some(Self::check_updates());
        }
        let Some(r) = self.update_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return false;
        };
        self.update_rx = None;
        self.update_checked = std::time::Instant::now();
        match r {
            Ok(Some(u)) => self.update = Some(u),
            Ok(None) if self.update_loud => self.status = Some("KI is up to date".into()),
            Err(e) if self.update_loud => self.status = Some(format!("Could not check for updates: {e}").into()),
            _ => {}
        }
        self.update_loud = false;
        true
    }

    /// The Update button: save or discard changes, download the new KI, then restart into it.
    fn apply_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.updating || self.update.is_none() {
            return;
        }
        self.guard_unsaved(None, window, cx, |this, _, cx| {
            let Some((tag, url)) = this.update.clone() else { return };
            this.updating = true;
            this.status = Some(format!("Downloading KI {tag}…").into());
            cx.spawn(async move |this, cx| {
                let r = cx.background_executor().spawn(async move { update::apply(&url) }).await;
                let _ = this.update(cx, |this, cx| match r {
                    Ok(()) => {
                        if let Ok(exe) = std::env::current_exe() {
                            spawn_free(Command::new(&exe).arg(&this.root));
                        }
                        cx.quit();
                    }
                    Err(e) => {
                        this.updating = false;
                        this.status = Some(format!("Update failed: {e}").into());
                        cx.notify();
                    }
                });
            })
            .detach();
        });
    }

    // ---------- debugging ----------

    /// Moves breakpoints with the lines they sit on. True if any moved.
    fn shift_breakpoints(&mut self) -> bool {
        let mut moved = vec![];
        for t in &mut self.tabs {
            let Doc::File { path, buf } = &mut t.doc else { continue };
            if buf.shifts.is_empty() {
                continue;
            }
            let shifts = std::mem::take(&mut buf.shifts);
            let Some(rows) = self.breakpoints.get_mut(path.as_path()) else { continue };
            for (a, b, d) in shifts {
                // ponytail: undo restores text wholesale and does not move breakpoints back.
                shift_rows(rows, a, b, d);
                // Conditions and log messages move with their lines.
                let keys: Vec<(PathBuf, usize)> = self.bp_extra.keys().filter(|k| k.0 == *path && k.1 > b).cloned().collect();
                let moved: Vec<_> = keys.into_iter().filter_map(|k| self.bp_extra.remove(&k).map(|v| (k, v))).collect();
                for ((p, r), v) in moved {
                    self.bp_extra.insert((p, (r as isize + d) as usize), v);
                }
                self.bp_extra.retain(|k, _| k.0 != *path || k.1 <= a || k.1 > b || rows.contains(&k.1));
            }
            moved.push((path.clone(), rows.clone()));
        }
        let any = !moved.is_empty();
        for (p, rows) in moved {
            if let Some(s) = &mut self.debug {
                s.update_breakpoints(&p, &rows);
            }
        }
        any
    }

    /// Adds or removes a breakpoint on `row` of the focused file.
    fn toggle_breakpoint(&mut self, row: usize) {
        let Some(path) = self.active_tab().and_then(|t| t.path()).map(Path::to_path_buf) else {
            return;
        };
        let rows = self.breakpoints.entry(path.clone()).or_default();
        match rows.binary_search(&row) {
            Ok(i) => {
                rows.remove(i);
                self.bp_extra.remove(&(path.clone(), row));
            }
            Err(i) => rows.insert(i, row),
        }
        self.bp_sync(&path);
    }

    /// Sends `path`'s breakpoints (with conditions and log messages) to the debugger.
    fn bp_sync(&mut self, path: &Path) {
        let rows = self.breakpoints.get(path).cloned().unwrap_or_default();
        if let Some(s) = &mut self.debug {
            s.conds = self.bp_extra.clone();
            s.update_breakpoints(path, &rows);
        }
    }

    fn bp_menu(&mut self, path: PathBuf, row: usize, at: Point<Pixels>) {
        self.bp_target = Some((path, row));
        self.ctx_menu = Some(((0..3).map(MenuItem::Bp).collect(), at));
    }

    fn bp_act(&mut self, a: u8) {
        let Some((p, r)) = self.bp_target.take() else { return };
        if a == 2 {
            if let Some(rows) = self.breakpoints.get_mut(&p) {
                rows.retain(|&x| x != r);
            }
            self.bp_extra.remove(&(p.clone(), r));
            self.bp_sync(&p);
            return;
        }
        let log = a == 1;
        let now = self.bp_extra.get(&(p.clone(), r)).cloned().unwrap_or_default();
        self.bp_draft = if log { now.1 } else { now.0 };
        self.bp_edit = Some((p, r, log));
        self.show_panel(Panel::Debug);
        self.field = Some(Field::BpEdit);
    }

    /// F5: continue when paused; otherwise debug the Cargo project or the open Python file.
    fn start_debug(&mut self) {
        if let Some(s) = &mut self.debug {
            match s.state {
                dap::State::Stopped(..) => return s.step("continue"),
                dap::State::Ended(_) => {}
                _ => return,
            }
        }
        if self.debug_start.is_some() {
            return;
        }
        self.show_panel(Panel::Debug);
        let root = self.root.clone();
        let file = self.active_tab().and_then(|t| t.path()).map(Path::to_path_buf);
        let ext = file.as_ref().and_then(|p| p.extension()).map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let js = matches!(ext.as_str(), "js" | "mjs" | "cjs" | "ts" | "mts" | "cts");
        // .vscode/launch.json comes first: its first configuration, for the debuggers KI has.
        if let Some(mut cfg) = dap::launch_config(&root) {
            dap::fill_vars(&mut cfg, &root, file.as_deref());
            let kind = cfg["type"].as_str().unwrap_or("").to_string();
            if matches!(kind.as_str(), "node" | "pwa-node") {
                self.debug_note = Some(if servers::js_debug_ready() { "Starting…".into() } else { "Getting the JavaScript debugger (js-debug, once)…".into() });
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(js_plan(cfg));
                });
                self.debug = None;
                self.debug_at = None;
                self.debug_start = Some(rx);
                return;
            }
            if !matches!(kind.as_str(), "python" | "debugpy" | "lldb") {
                self.debug_note = Some(format!("launch.json asks for the \"{kind}\" debugger, which KI does not have; it debugs node, python and lldb configurations."));
                return;
            }
            let (tx, rx) = std::sync::mpsc::channel();
            self.debug_note = Some("Starting…".into());
            std::thread::spawn(move || {
                let plan = if kind == "lldb" {
                    servers::codelldb().map(|adapter| DebugPlan { adapter, args: vec![], id: "lldb", launch: cfg, port: None })
                } else {
                    dap::python()
                        .ok_or_else(|| "Python is not installed (no python.exe on PATH)".to_string())
                        .map(|python| DebugPlan { adapter: python, args: vec!["-m".into(), "debugpy.adapter".into()], id: "debugpy", launch: cfg, port: None })
                };
                let _ = tx.send(plan);
            });
            self.debug = None;
            self.debug_at = None;
            self.debug_start = Some(rx);
            return;
        }
        let py = self
            .active_tab()
            .and_then(|t| t.path())
            .filter(|p| p.extension().is_some_and(|e| e == "py"))
            .map(Path::to_path_buf);
        let (tx, rx) = std::sync::mpsc::channel();
        if root.join("Cargo.toml").is_file() {
            self.debug_note = Some(if servers::codelldb_ready() {
                "Building…".into()
            } else {
                "Getting the debugger (CodeLLDB, about 50 MB, once), then building…".into()
            });
            std::thread::spawn(move || {
                let plan = (|| {
                    let adapter = servers::codelldb()?;
                    let exe = dap::cargo_build(&root)?;
                    Ok(DebugPlan {
                        adapter,
                        args: vec![],
                        id: "lldb",
                        launch: json!({"type": "lldb", "request": "launch", "program": exe, "cwd": root, "terminal": "integrated"}),
                        port: None,
                    })
                })();
                let _ = tx.send(plan);
            });
        } else if let Some(file) = py {
            self.debug_note = Some("Starting Python…".into());
            std::thread::spawn(move || {
                let plan = (|| {
                    let python = dap::python().ok_or("Python is not installed (no python.exe on PATH)")?;
                    let mut c = Command::new(&python);
                    c.args(["-c", "import debugpy"]);
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        c.creation_flags(0x0800_0000);
                    }
                    if !c.status().is_ok_and(|s| s.success()) {
                        return Err("Python's debugger is missing. Install it with: pip install debugpy".to_string());
                    }
                    Ok(DebugPlan {
                        adapter: python,
                        args: vec!["-m".into(), "debugpy.adapter".into()],
                        id: "debugpy",
                        launch: json!({"type": "python", "request": "launch", "program": file, "cwd": root, "console": "internalConsole", "justMyCode": true}),
                        port: None,
                    })
                })();
                let _ = tx.send(plan);
            });
        } else if let Some(file) = file.filter(|_| js) {
            self.debug_note = Some(if servers::js_debug_ready() { "Starting…".into() } else { "Getting the JavaScript debugger (js-debug, once)…".into() });
            // TypeScript runs as is on Node 22.6 and newer, with its types stripped.
            let ts = matches!(ext.as_str(), "ts" | "mts" | "cts");
            let mut launch = json!({"request": "launch", "name": "KI", "program": file, "cwd": root, "console": "internalConsole", "skipFiles": ["<node_internals>/**"]});
            if ts {
                launch["runtimeArgs"] = json!(["--experimental-strip-types"]);
            }
            std::thread::spawn(move || {
                let _ = tx.send(js_plan(launch));
            });
        } else {
            self.debug_note = Some("KI debugs Cargo projects (Rust), Python files and JavaScript or TypeScript files, or the first configuration in .vscode/launch.json. Open one of those.".into());
            return;
        }
        self.debug = None;
        self.debug_at = None;
        self.debug_start = Some(rx);
    }

    /// Debugs what a cargo command line runs (a code lens's test or program), with `args`.
    pub(crate) fn debug_cargo(&mut self, cargo: Vec<String>, args: Vec<String>) {
        if self.debug_start.is_some() || self.debug.as_ref().is_some_and(|s| !matches!(s.state, dap::State::Ended(_))) {
            self.status = Some("A debug session is already running".into());
            return;
        }
        self.show_panel(Panel::Debug);
        self.debug_note = Some(if servers::codelldb_ready() {
            "Building…".into()
        } else {
            "Getting the debugger (CodeLLDB, about 50 MB, once), then building…".into()
        });
        let root = self.root.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let plan = (|| {
                let adapter = servers::codelldb()?;
                let exe = dap::cargo_build_for(&root, &cargo)?;
                Ok(DebugPlan {
                    adapter,
                    args: vec![],
                    id: "lldb",
                    launch: json!({"type": "lldb", "request": "launch", "program": exe, "args": args, "cwd": root, "terminal": "integrated"}),
                    port: None,
                })
            })();
            let _ = tx.send(plan);
        });
        self.debug = None;
        self.debug_at = None;
        self.debug_start = Some(rx);
    }

    /// Moves the debugger along. True if anything changed.
    fn debug_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.debug_start
            && let Ok(plan) = rx.try_recv()
        {
            self.debug_start = None;
            changed = true;
            let started = plan.and_then(|p| {
                let bps = self.breakpoints.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                match p.port {
                    Some(port) => dap::Session::start_server(&p.adapter, &p.args, &self.root, port, p.id, p.launch, bps),
                    None => dap::Session::start(&p.adapter, &p.args, &self.root, p.id, p.launch, bps),
                }
            });
            match started {
                Ok(mut s) => {
                    s.conds = self.bp_extra.clone();
                    s.set_watches(&self.watches);
                    self.debug = Some(s);
                    self.debug_note = None;
                }
                Err(e) => self.debug_note = Some(e),
            }
        }
        let Some(s) = &mut self.debug else { return changed };
        changed |= s.tick();
        let runs: Vec<String> = s.run_requests.drain(..).collect();
        let stopped = matches!(s.state, dap::State::Stopped(..));
        let at = s.frames.get(s.frame).and_then(|f| Some((f.path.clone()?, f.line)));
        for r in runs {
            // The program runs in a terminal of its own, so it has a console for its output.
            // Every session reuses the same one.
            match self.debug_term {
                Some(i) if i < self.term_tabs.len() => {
                    self.term_switch(i);
                    self.show_term = true;
                }
                _ => {
                    self.term_new(cx);
                    self.debug_term = Some(self.term_ix);
                }
            }
            let ps = self
                .shell
                .as_ref()
                .is_some_and(|s| matches!(s.kind, terminal::Kind::Pwsh | terminal::Kind::PowerShell));
            let c = if ps && r.starts_with('"') { format!("& {r}") } else { r };
            self.term_run(&c, cx);
            changed = true;
        }
        if !stopped {
            self.debug_at = None;
        } else if at.is_some() && at != self.debug_at {
            let (p, line) = at.clone().unwrap();
            self.debug_at = at;
            self.open_at(p, line, 0);
            changed = true;
        }
        changed
    }

    /// The paused line of the focused file, if the debugger is paused in it.
    fn debug_line(&self, path: Option<&Path>) -> Option<usize> {
        let s = self.debug.as_ref()?;
        if !matches!(s.state, dap::State::Stopped(..)) {
            return None;
        }
        let f = s.frames.get(s.frame)?;
        (f.path.as_deref()? == path?).then_some(f.line)
    }

    fn debug_panel(&self, d: Div, cx: &mut Context<Self>) -> Div {
        let s = self.debug.as_ref();
        let state = s.map(|s| s.state.clone());
        let live = matches!(state, Some(dap::State::Running | dap::State::Stopped(..) | dap::State::Starting));
        let paused = matches!(state, Some(dap::State::Stopped(..)));
        let tool = |id: &'static str, ic: &'static str, label: &'static str, cmd: Cmd, on: bool| {
            icon_button(id, ic)
                .tooltip(tip(label, self.keys(cmd)))
                .when(!on, |d| d.opacity(0.4))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run(cmd, window, cx);
                    cx.notify();
                }))
        };
        let status = match (&state, &self.debug_note) {
            (_, Some(n)) if self.debug_start.is_some() || s.is_none() => n.clone(),
            (Some(dap::State::Starting), _) => "Starting…".into(),
            (Some(dap::State::Running), _) => "Running".into(),
            (Some(dap::State::Stopped(_, why)), _) => format!("Paused ({why})"),
            (Some(dap::State::Ended(Some(e))), _) => e.clone(),
            (Some(dap::State::Ended(None)), _) => "Finished".into(),
            (None, _) => String::new(),
        };
        let row = |id: ElementId| {
            div()
                .id(id)
                .h(u(ROW_H))
                .px(u(10.))
                .flex()
                .flex_none()
                .items_center()
                .gap(u(6.))
                .rounded(u(R_ROW))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(ACCENT_HOVER)))
        };
        let d = d.child(
            div()
                .h(u(36.))
                .px(u(6.))
                .flex()
                .flex_none()
                .items_center()
                .gap(u(2.))
                .child(tool("dbg-go", "play", if paused { "Continue" } else { "Start debugging" }, Cmd::StartDebug, !live || paused))
                .child(tool("dbg-pause", "ellipsis", "Pause", Cmd::PauseDebug, matches!(state, Some(dap::State::Running))))
                .child(tool("dbg-over", "arrow-down", "Step over", Cmd::StepOver, paused))
                .child(tool("dbg-in", "corner-down-left", "Step into", Cmd::StepInto, paused))
                .child(tool("dbg-out", "arrow-up", "Step out", Cmd::StepOut, paused))
                .child(tool("dbg-stop", "square", "Stop", Cmd::StopDebug, live))
                .child(div().flex_1())
                .child(clip(status).text_size(u(SMALL_SIZE)).text_color(rgba(TEXT_3))),
        );
        let mut body = div().flex().flex_col();
        if s.is_none() {
            body = body.child(
                note(
                    "play",
                    "Run and debug",
                    "F5 debugs this Cargo project (CodeLLDB), the open Python file (debugpy) or JavaScript/TypeScript file (js-debug). F9 or a click left of a line number sets a breakpoint; right-click it for a condition or log message.",
                )
                .child(pill_button("dbg-start", "Start debugging", self.debug_start.is_none()).on_click(cx.listener(|this, _, _, cx| {
                    this.start_debug();
                    cx.notify();
                }))),
            );
        }
        if let Some(s) = s {
            let frames: Vec<_> = s
                .frames
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let place = f.path.as_ref().map_or(String::new(), |p| {
                        format!("{}:{}", p.file_name().unwrap_or_default().to_string_lossy(), f.line + 1)
                    });
                    let on = i == s.frame;
                    row(ElementId::NamedInteger("frame".into(), i as u64))
                        .when(on, |d| d.bg(rgba(SELECT)))
                        .text_color(rgba(if f.path.is_some() { TEXT } else { TEXT_3 }))
                        .child(clip(f.name.clone()).flex_1().font_family(code_font()).text_size(u(SMALL_SIZE)))
                        .child(div().flex_none().text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3)).child(place))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(s) = &mut this.debug {
                                s.select_frame(i);
                            }
                            cx.notify();
                        }))
                })
                .collect();
            let vars: Vec<_> = s
                .vars
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    row(ElementId::NamedInteger("var".into(), i as u64))
                        .pl(u(10. + 14. * v.depth as f32))
                        .font_family(code_font())
                        .text_size(u(SMALL_SIZE))
                        .child(div().w(u(12.)).flex_none().when(v.reference != 0, |d| {
                            d.child(icon_sized(if v.open { "chevron-down" } else { "chevron-right" }, TEXT_3, 11.))
                        }))
                        .child(div().flex_none().text_color(rgba(TEXT_2)).child(v.name.clone()))
                        .child(div().flex_none().text_color(rgba(TEXT_3)).child("="))
                        .child(clip(v.value.clone()).flex_1().text_color(rgba(TEXT_STRONG)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(s) = &mut this.debug {
                                s.toggle_var(i);
                            }
                            cx.notify();
                        }))
                })
                .collect();
            body = body
                .when(!frames.is_empty(), |d| d.child(section_head("Call stack".into())).children(frames))
                .when(!vars.is_empty(), |d| d.child(section_head("Variables".into())).children(vars));
        }
        // Watch: always there, values while paused.
        let watch_rows: Vec<_> = self
            .watches
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let value = s.and_then(|s| s.watches.get(i)).map(|v| v.1.clone()).filter(|v| !v.is_empty());
                row(ElementId::NamedInteger("watch".into(), i as u64))
                    .group("watch-row")
                    .cursor_default()
                    .font_family(code_font())
                    .text_size(u(SMALL_SIZE))
                    .child(div().flex_none().text_color(rgba(TEXT_2)).child(w.clone()))
                    .child(div().flex_none().text_color(rgba(TEXT_3)).child("="))
                    .child(clip(value.unwrap_or_else(|| "not available".into())).flex_1().text_color(rgba(TEXT_STRONG)))
                    .child(
                        icon_button(ElementId::NamedInteger("watch-x".into(), i as u64), "x")
                            .size(u(22.))
                            .invisible()
                            .group_hover("watch-row", |s| s.visible())
                            .tooltip(tip("Remove", None))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if i < this.watches.len() {
                                    this.watches.remove(i);
                                }
                                if let Some(s) = &mut this.debug {
                                    s.set_watches(&this.watches);
                                }
                                cx.notify();
                            })),
                    )
            })
            .collect();
        body = body
            .child(
                section_head("Watch".into()).child(
                    icon_button("watch-add", "plus")
                        .size(u(24.))
                        .tooltip(tip("Add an expression", None))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.field = Some(Field::WatchAdd);
                            cx.notify();
                        })),
                ),
            )
            .children(watch_rows)
            .when(self.field == Some(Field::WatchAdd), |d| {
                d.child(div().px(u(2.)).child(self.text_field("watch-box", Field::WatchAdd, "Expression to watch", cx)))
            });
        // Breakpoints: always there; right-click for a condition or log message.
        let mut bps: Vec<(PathBuf, usize)> = self
            .breakpoints
            .iter()
            .flat_map(|(p, rows)| rows.iter().map(move |&r| (p.clone(), r)))
            .collect();
        bps.sort();
        let mut bp_rows: Vec<AnyElement> = vec![];
        for (i, (p, r)) in bps.into_iter().enumerate() {
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let extra = self.bp_extra.get(&(p.clone(), r)).cloned().unwrap_or_default();
            let detail = match (&extra.0, &extra.1) {
                (c, l) if !l.is_empty() && !c.is_empty() => format!("when {c}, log {l}"),
                (_, l) if !l.is_empty() => format!("log {l}"),
                (c, _) if !c.is_empty() => format!("when {c}"),
                _ => String::new(),
            };
            let dot = if !extra.1.is_empty() { FOCUS } else if !extra.0.is_empty() { DIAG_WARN } else { DIAG_ERROR };
            let (path, path2) = (p.clone(), p.clone());
            bp_rows.push(
                row(ElementId::NamedInteger("bp".into(), i as u64))
                    .child(div().size(u(8.)).flex_none().rounded_full().bg(rgba(dot)))
                    .child(div().flex_none().child(format!("{name}:{}", r + 1)))
                    .child(clip(detail).flex_1().font_family(code_font()).text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_at(path.clone(), r, 0);
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.bp_menu(path2.clone(), r, ev.position);
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
            if let Some((_, _, log)) = self.bp_edit.as_ref().filter(|e| e.0 == p && e.1 == r) {
                let hint = if *log { "Message to log, {expression} for values (Enter)" } else { "Stop only when this is true (Enter)" };
                bp_rows.push(div().px(u(2.)).pb(u(4.)).child(self.text_field("bp-box", Field::BpEdit, hint, cx)).into_any_element());
            }
        }
        body = body.when(!bp_rows.is_empty(), |d| d.child(section_head("Breakpoints".into())).children(bp_rows));
        // Scripts and tasks: run in the terminal (out of the way while debugging).
        let tasks = if live { vec![] } else { dap::tasks(&self.root) };
        let task_rows: Vec<_> = tasks
            .into_iter()
            .enumerate()
            .map(|(i, (label, command))| {
                let tip_text = command.clone();
                row(ElementId::NamedInteger("task".into(), i as u64))
                    .child(icon_sized("play", TEXT_3, 13.))
                    .child(clip(label).flex_1())
                    .tooltip(tip(tip_text, None))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.term_run(&command, cx);
                        cx.notify();
                    }))
            })
            .collect();
        body = body.when(!task_rows.is_empty(), |d| d.child(section_head("Scripts and tasks".into())).children(task_rows));
        // Tests: a click runs one in the terminal; the arrow opens it.
        let mut test_rows: Vec<AnyElement> = vec![];
        for (i, c) in self.tests.iter().enumerate().filter(|_| !live) {
            if i == 0 || self.tests[i - 1].file != c.file {
                test_rows.push(div().px(u(10.)).pt(u(4.)).h(u(24.)).flex().items_center().text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3)).child(clip(c.file.clone())).into_any_element());
            }
            let (run, go) = (c.clone(), c.clone());
            test_rows.push(row(ElementId::NamedInteger("test".into(), i as u64))
                .group("test")
                .child(icon_sized("play", TEXT_3, 13.))
                .child(clip(c.name.clone()).flex_1())
                .child(
                    icon_button(ElementId::NamedInteger("test-go".into(), i as u64), "go-to-file")
                        .size(u(22.))
                        .invisible()
                        .group_hover("test", |s| s.visible())
                        .tooltip(tip("Open the test", None))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_at(this.root.join(&go.file), go.row, 0);
                            cx.stop_propagation();
                            cx.notify();
                        })),
                )
                .tooltip(tip(format!("Run {}", run.name), None))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let cmd = testing::command(&this.root, &run);
                    this.term_run(&cmd, cx);
                    cx.notify();
                }))
                .into_any_element());
        }
        let count = if live { 0 } else { self.tests.len() };
        body = body.when(count > 0, |d| d.child(section_head(format!("Tests ({count})"))).children(test_rows));
        // Output and the debug console.
        if let Some(s) = s {
            let out_start = s.output.len().saturating_sub(300);
            body = body
                .when(!s.output.is_empty(), |d| {
                    d.child(section_head("Debug console".into())).child(
                        div()
                            .px(u(10.))
                            .pb(u(6.))
                            .font_family(code_font())
                            .text_size(u(TINY_SIZE))
                            .text_color(rgba(TEXT_2))
                            .children(s.output[out_start..].iter().map(|l| {
                                div().when(l.starts_with("> "), |d| d.text_color(rgba(TEXT_3))).child(l.clone())
                            })),
                    )
                })
                .when(matches!(s.state, dap::State::Stopped(..) | dap::State::Running), |d| {
                    d.child(div().px(u(2.)).pb(u(8.)).child(self.text_field("dbg-eval", Field::DebugEval, "Evaluate an expression (Enter)", cx)))
                });
        }
        d.child({
            let h = self.sh("debug-body");
            self.smooth(
                "debug-body",
                h.clone(),
                div().id("debug-body").flex_1().min_h_0().overflow_y_scroll().child(body).track_scroll(&h),
                cx,
            )
        })
    }

    /// Settings, Files and git: the folders in this workspace, with Add and Remove.
    pub(crate) fn workspace_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let roots: Vec<PathBuf> = self.roots().cloned().collect();
        div()
            .mx(u(12.))
            .mt(u(14.))
            .p(u(14.))
            .flex()
            .flex_col()
            .gap(u(8.))
            .rounded(u(R_ROW))
            .border_1()
            .border_color(rgba(LINE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_STRONG)).child("Workspace folders"))
                    .child(pill_button("ws-add", "Add folder…", false).h(u(26.)).on_click(cx.listener(|this, _, window, cx| {
                        this.run(Cmd::AddFolder, window, cx);
                        cx.notify();
                    }))),
            )
            .child(
                div()
                    .text_size(u(SMALL_SIZE))
                    .text_color(rgba(TEXT_3))
                    .child("Shown together in the file tree, Go to file and Search. Kept for this project."),
            )
            .children(roots.into_iter().enumerate().map(|(i, r)| {
                div()
                    .id(("ws-folder", i))
                    .h(u(30.))
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .text_size(u(SMALL_SIZE))
                    .child(icon("folder", TEXT_2))
                    .child(div().flex_1().min_w_0().text_color(rgba(TEXT)).child(clip_path(r.display().to_string())))
                    .child(if i == 0 {
                        div().text_color(rgba(TEXT_3)).child("Project").into_any_element()
                    } else {
                        pill_button(("ws-remove", i), "Remove", false)
                            .h(u(24.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_folder(&r);
                                cx.notify();
                            }))
                            .into_any_element()
                    })
            }))
    }

    /// Settings, Agents: each agent's state, its default model and how to get it.
    pub(crate) fn agent_cards(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let states = self.agent_states();
        div()
            .flex()
            .flex_col()
            .gap(u(8.))
            .pt(u(14.))
            .child(
                div()
                    .mx(u(12.))
                    .text_size(u(SMALL_SIZE))
                    .text_color(rgba(TEXT_3))
                    .child("Sign in once and the agent shows up in the agent panel's picker. KI drives each agent's own command-line tool; your messages go straight to it, never through KI."),
            )
            .children(states.into_iter().map(|(p, found, signed)| {
                let key = format!("agents.{}.model", p.id());
                let model = self.settings.text(&key).to_string();
                // Codex can come from its desktop app rather than a CLI install: say so.
                let app = p.find().is_some_and(|f| f.components().any(|c| c.as_os_str() == "OpenAI"));
                let (state, color) = match (found, signed) {
                    (true, true) if app => ("Signed in · through the Codex app", GIT_ADDED),
                    (true, true) => ("Signed in", GIT_ADDED),
                    (true, false) if app => ("Found in the Codex app · not signed in", TEXT_3),
                    (true, false) => ("Installed · not signed in", TEXT_3),
                    _ => ("Not installed", TEXT_3),
                };
                let letter = p.name().chars().next().unwrap_or('?').to_string();
                div()
                    .mx(u(12.))
                    .p(u(12.))
                    .flex()
                    .items_center()
                    .gap(u(12.))
                    .rounded(u(10.))
                    .border_1()
                    .border_color(rgba(if signed { ACCENT_LINE } else { LINE }))
                    .when(signed, |d| d.bg(rgba(ACCENT_SOFT)))
                    .child(
                        div()
                            .size(u(36.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(u(9.))
                            .bg(rgba(RAISED))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgba(if signed { FOCUS } else { TEXT_2 }))
                            .child(letter),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(u(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(u(6.))
                                    .child(clip(p.name()).font_weight(FontWeight::SEMIBOLD).text_color(rgba(TEXT_STRONG)))
                                    .child(clip(p.maker()).text_size(u(TINY_SIZE)).text_color(rgba(TEXT_3))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(u(6.))
                                    .text_size(u(TINY_SIZE))
                                    .text_color(rgba(color))
                                    .when(signed, |d| d.child(div().size(u(6.)).rounded_full().bg(rgba(GIT_ADDED))))
                                    .child(state)
                                    .when(signed && p.models().len() > 1, |d| {
                                        d.child(div().text_color(rgba(TEXT_3)).child("·")).child(
                                            div()
                                                .id(("agent-default-model", p as usize))
                                                .flex()
                                                .items_center()
                                                .gap(u(3.))
                                                .rounded(u(4.))
                                                .px(u(4.))
                                                .cursor_pointer()
                                                .text_color(rgba(TEXT_2))
                                                .hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT)))
                                                .tooltip(tip("Model for new chats (click for the next)", None))
                                                .child(p.label(&model))
                                                .child(icon_sized("chevron-down", TEXT_3, 10.))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let models = p.models();
                                                    let cur = this.settings.text(&key).to_string();
                                                    let i = models.iter().position(|m| m.1 == cur).map_or(0, |i| (i + 1) % models.len());
                                                    this.settings.set_text(&key, &models[i].1);
                                                    this.save_settings();
                                                    cx.notify();
                                                })),
                                        )
                                    }),
                            ),
                    )
                    .child(match (found, signed) {
                        (false, _) => pill_button(("agent-get", p as usize), "Install", true)
                            .h(u(28.))
                            .tooltip(tip(p.install(), None))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.agent_terminal(&p.install());
                                cx.notify();
                            }))
                            .into_any_element(),
                        (true, false) => pill_button(("agent-get", p as usize), "Sign in", true)
                            .h(u(28.))
                            .tooltip(tip(format!("Opens {}'s own sign-in", p.name()), None))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.agent_terminal(p.login());
                                cx.notify();
                            }))
                            .into_any_element(),
                        (true, true) => match p.logout() {
                            Some(out) => pill_button(("agent-get", p as usize), "Sign out", false)
                                .h(u(28.))
                                .when(app, |d| d.tooltip(tip("Signs out of Codex everywhere, the Codex app too", None)))
                                .cursor_pointer()
                                .text_color(rgba(TEXT_2))
                                .hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.settings.set_text(&format!("agents.{}.ok", p.id()), "");
                                    this.save_settings();
                                    this.agent_terminal(out);
                                    cx.notify();
                                }))
                                .into_any_element(),
                            None => div().into_any_element(),
                        },
                    })
            }))
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let item = || div().flex().flex_none().items_center().gap(u(5.));
        div()
            .h(u(STATUS_H))
            .flex()
            .flex_none()
            .whitespace_nowrap()
            .overflow_hidden()
            .items_center()
            .gap(u(16.))
            .px(u(8.))
            .text_size(u(TINY_SIZE))
            .text_color(rgba(TEXT_3))
            .when(!self.show_sidebar, |d| d.child(self.remote_chip(cx)))
            .when_some(
                self.branch.clone().filter(|_| !self.show_sidebar),
                |d, b| d.child(item().child(icon_sized("git-branch", TEXT_3, 14.)).child(b)),
            )
            .children(self.exthost.items.iter().enumerate().filter(|(_, it)| it.left).map(|(i, it)| self.ext_status_item(i, it, cx)).collect::<Vec<_>>())
            .child(div().flex_1())
            .children(self.copilot_item(cx))
            .children(self.exthost.items.iter().enumerate().filter(|(_, it)| !it.left).map(|(i, it)| self.ext_status_item(i, it, cx)).collect::<Vec<_>>())
            .map(|d| {
                let (errors, warnings, busy) = self.intel_status();
                d.when_some(busy, |d, b| {
                    d.child(
                        item()
                            .id("status-server")
                            .min_w_0()
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgba(TEXT)))
                            .tooltip(tip("Formatter and language server", None))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_language_menu();
                                cx.notify();
                            }))
                            .child(clip(b)),
                    )
                })
                    .when(errors + warnings > 0, |d| {
                        d.child(
                            item()
                                .id("status-problems")
                                .cursor_pointer()
                                .hover(|s| s.text_color(rgba(TEXT)))
                                .tooltip(tip("Problems", self.keys(Cmd::Problems)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_panel(Panel::Problems);
                                    cx.notify();
                                }))
                                .child(div().size(u(7.)).rounded_full().bg(rgba(DIAG_ERROR)))
                                .child(errors.to_string())
                                .child(
                                    div()
                                        .ml(u(6.))
                                        .size(u(7.))
                                        .rounded_full()
                                        .bg(rgba(DIAG_WARN)),
                                )
                                .child(warnings.to_string()),
                        )
                    })
            })
            .when(zoom() != 100, |d| d.child(format!("Zoom {}%", zoom())))
            .when_some(self.status.clone(), |d, s| d.child(clip(s)))
            .when_some(
                self.active_tab().and_then(|t| Some((t.path()?, t.buf()?))).filter(|(p, _)| !is_image(p)),
                |d, (path, b)| {
                    d.child(
                        item()
                            .id("status-line")
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgba(TEXT)))
                            .tooltip(tip("Go to line", self.keys(Cmd::GoToLine)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.run(Cmd::GoToLine, window, cx);
                                cx.notify();
                            }))
                            .child(format!("Ln {}, Col {}", b.cur.row + 1, b.cur.col + 1)),
                    )
                    .child(match b.lines.len() { 1 => "1 line".to_string(), n => format!("{n} lines") })
                    .when(b.readonly, |d| d.child("Read only"))
                    .child(
                        item()
                            .id("status-eol")
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgba(TEXT)))
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                let up = ev.position - point(px(0.), u(80.));
                                this.ctx_menu = Some((vec![MenuItem::Eol(false), MenuItem::Eol(true)], up));
                                cx.notify();
                            }))
                            .child(if b.crlf { "CRLF" } else { "LF" }),
                    )
                    .child(
                        item()
                            .id("status-encoding")
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgba(TEXT)))
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                let up = ev.position - point(px(0.), u(170.));
                                this.ctx_menu = Some(((0..ENCODINGS.len() as u8).map(MenuItem::Enc).collect(), up));
                                cx.notify();
                            }))
                            .child(b.encoding),
                    )
                    .child(
                        item()
                            .id("status-language")
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgba(TEXT)))
                            .tooltip(tip("Formatter and language server", None))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_language_menu();
                                cx.notify();
                            }))
                            .child(language(path)),
                    )
                },
            )
    }

    fn main_area(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.pane_tabs();
        let body = match self.active {
            Some(_) if tabs.len() > 1 && tabs.iter().all(|&t| t < self.tabs.len()) => div()
                .flex_1()
                .min_h_0()
                .flex()
                .children(tabs.into_iter().enumerate().flat_map(|(k, t)| {
                    let line = (k > 0).then(|| div().w(px(1.)).flex_none().bg(rgba(LINE)).into_any_element());
                    let col = div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(self.tabs_bar(Some(k), cx))
                        .child(self.pane(t, cx))
                        .into_any_element();
                    line.into_iter().chain([col])
                }))
                .into_any_element(),
            Some(a) => self.pane(a, cx),
            _ => self.empty_state(cx),
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .pr(u(8.))
            .when(!self.show_sidebar, |d| d.pl(u(8.)))
            .child(self.top_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(u(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(self.editor_card(body, cx))
                            .when(self.show_term, |d| {
                                d.child(
                                    // Drag to resize the terminal.
                                    div()
                                        .id("term-resize")
                                        .h(u(8.))
                                        .flex_none()
                                        .cursor(CursorStyle::ResizeUpDown)
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                                this.term_drag = Some((ev.position.y, this.term_h));
                                                cx.stop_propagation();
                                            }),
                                        ),
                                )
                                .child(self.terminal_panel(cx))
                            }),
                    )
                    .when(self.show_agent, |d| d.child(self.agent_panel(cx))),
            )
            .child(self.status_bar(cx))
            .children(self.ctx_menu.clone().map(|(items, at)| self.ctx_menu_card(items, at, cx)))
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.tree_focus = false))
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
            .when(!self.tabs.is_empty() && self.panes.is_empty(), |d| d.child(self.tabs_bar(None, cx)))
            .child(body)
    }

    /// A pane's tabs with the split and close-all buttons at the right.
    fn tabs_bar(&self, k: Option<usize>, cx: &mut Context<Self>) -> Div {
        let n = k.unwrap_or(0) as u64;
        div()
            .flex()
            .flex_none()
            .items_start()
            .child(div().flex_1().min_w_0().child(self.tabs_row(k, cx)))
            .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(u(2.))
                                .pt(u(8.))
                                .pr(u(8.))
                                .h(u(TAB_H + 8.))
                                .when(self.active_tab().and_then(Tab::path).is_some_and(is_markdown), |d| {
                                    let on = self.active_tab().is_some_and(|t| t.preview);
                                    d.child(
                                        icon_button(ElementId::NamedInteger("tabs-preview".into(), n), "open-preview")
                                            .when(on, |d| d.bg(rgba(SELECT)))
                                            .tooltip(tip(if on { "Show the text" } else { "Show rendered" }, self.keys(Cmd::MarkdownPreview)))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.run(Cmd::MarkdownPreview, window, cx);
                                                cx.notify();
                                            })),
                                    )
                                })
                                .child(
                                    icon_button(ElementId::NamedInteger("tabs-split".into(), n), "split")
                                        .tooltip(tip("Split editor right", self.keys(Cmd::SplitEditor)))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if let Some(k) = k {
                                                this.focus_pane_at(k);
                                            }
                                            this.run(Cmd::SplitEditor, window, cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    icon_button(ElementId::NamedInteger("tabs-close-all".into(), n), "close-all")
                                        .tooltip(tip("Close all tabs", self.keys(Cmd::CloseAll)))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.run(Cmd::CloseAll, window, cx);
                                            cx.notify();
                                        })),
                                ),
            )
    }

    // ---------- popover layers ----------

    fn popover_item(id: ElementId, ic: &str, label: SharedString, selected: bool) -> Stateful<Div> {
        div()
            .id(id)
            .whitespace_nowrap()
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
            .hover(|s| s.bg(rgba(ACCENT_HOVER)))
            .when(selected, |d| d.bg(rgba(SELECT)))
            .child(icon(ic, TEXT_2))
            .child(clip(label).flex_1())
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
        let dim = matches!(self.popover, Popover::QuickOpen { .. } | Popover::Pick { .. });
        let card: AnyElement = match &self.popover {
            // Menus draw under their title in the menu bar; they close on a click outside.
            Popover::None | Popover::Menu { .. } => return None,
            Popover::Pick { what, query, sel, items } => self.pick_card(*what, query, *sel, items, cx),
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
                                    .child(self.project_mark(20.)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgba(TEXT_STRONG))
                                            .child(clip(self.root_name())),
                                    )
                                    .child(
                                        div()
                                            .text_size(u(TINY_SIZE))
                                            .text_color(rgba(TEXT_2))
                                            .child(clip_path(self.root.display().to_string())),
                                    ),
                            ),
                    )
                    .children(self.project_items().into_iter().enumerate().map(
                        |(i, (a, ic, label))| {
                            let item = Self::popover_item(
                                ElementId::NamedInteger("proj".into(), i as u64),
                                ic,
                                label.into(),
                                i == sel,
                            )
                            .children(self.hint(a))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.run(a, window, cx);
                                    cx.notify();
                                },
                            ));
                            if a == Cmd::Shortcuts {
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
                let symbols = is_symbol_query(query).then(|| self.symbol_results(query));
                let commands = query.strip_prefix('>').map(|q| self.palette_results(q));
                let branches = query.strip_prefix('~').map(|q| self.branch_results(q));
                let shown = query.strip_prefix('~').unwrap_or(query).to_string();
                let line_go = query.strip_prefix(':').map(|q| {
                    let n = self.active_tab().and_then(|t| t.buf()).map_or(0, |b| b.lines.len());
                    match line_target(q) {
                        Some((r, 0)) => format!("Go to line {} of {n}", r + 1),
                        Some((r, c)) => format!("Go to line {}, column {} (of {n} lines)", r + 1, c + 1),
                        None => format!("Type a line number between 1 and {n}, like 12 or 12:4"),
                    }
                });
                let results = if commands.is_some() || symbols.is_some() || branches.is_some() || line_go.is_some() {
                    vec![]
                } else {
                    self.quick_open_results(query)
                };
                let empty = match (&symbols, &commands) {
                    _ if line_go.is_some() => true,
                    _ if branches.is_some() => branches.as_ref().is_some_and(|b| b.is_empty()),
                    (Some(s), _) => s.is_empty(),
                    (_, Some(c)) => c.is_empty(),
                    _ => results.is_empty(),
                };
                let symbol_note = if !self.symbols_served() {
                    "No language server for this file"
                } else if query.starts_with('#') && query.len() < 2 {
                    "Type a name to search the project"
                } else {
                    "No matching symbols"
                };
                let is_palette = commands.is_some();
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
                                    .child(icon(
                                        if line_go.is_some() {
                                            "arrow-right"
                                        } else if branches.is_some() {
                                            "git-branch"
                                        } else if symbols.is_some() {
                                            "at-sign"
                                        } else if commands.is_some() {
                                            "command"
                                        } else {
                                            "search"
                                        },
                                        TEXT_2,
                                    ))
                                    .child(if shown.is_empty() {
                                        div()
                                            .flex()
                                            .items_center()
                                            .text_color(rgba(TEXT_3))
                                            .child(div().w(u(2.)).h(u(20.)).bg(rgba(TEXT_STRONG)))
                                            .child(if branches.is_some() {
                                                "Pick a branch, or type a name for a new one"
                                            } else {
                                                "Type a file name, > for commands, @ for symbols"
                                            })
                                    } else {
                                        div()
                                            .flex()
                                            .items_center()
                                            .text_color(rgba(TEXT_STRONG))
                                            .child(shown.clone())
                                            .child(div().w(u(2.)).h(u(20.)).bg(rgba(TEXT_STRONG)))
                                    }),
                            )
                            .child(
                                div()
                                    .id("qo-list")
                                    .max_h(u(ITEM_H * MAX_RESULTS as f32 + 12.))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.qo_scroll)
                                    .p(u(6.))
                                    .when(empty, |d| {
                                        d.child(
                                            div()
                                                .h(u(ITEM_H))
                                                .px(u(10.))
                                                .flex()
                                                .items_center()
                                                .text_color(rgba(TEXT_3))
                                                .child(if let Some(t) = &line_go {
                                                    SharedString::from(t.clone())
                                                } else if branches.is_some() {
                                                    "No branches".into()
                                                } else if symbols.is_some() {
                                                    symbol_note.into()
                                                } else if commands.is_some() {
                                                    "No matching commands".into()
                                                } else {
                                                    "No matching files".into()
                                                }),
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
                                                .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                                                .when(i == sel, |d| d.bg(rgba(SELECT)))
                                                .child(file_mark(&name, TEXT_2))
                                                .child(clip(
                                                    StyledText::new(name).with_highlights(hl),
                                                ))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .text_size(u(SMALL_SIZE))
                                                        .text_color(rgba(TEXT_3))
                                                        .child(clip_path(dir)),
                                                )
                                                .when(i == sel, |d| d.child(kbd("Enter")))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.popover = Popover::None;
                                                    this.open(full.clone());
                                                    cx.notify();
                                                }))
                                        },
                                    ))
                                    .children(symbols.into_iter().flatten().enumerate().filter_map(
                                        |(i, (si, pos))| {
                                            let s = self.symbol(si)?;
                                            let hl: Vec<(Range<usize>, HighlightStyle)> = pos
                                                .iter()
                                                .map(|&p| {
                                                    let len = s.name[p..]
                                                        .chars()
                                                        .next()
                                                        .map_or(1, char::len_utf8);
                                                    (
                                                        p..p + len,
                                                        HighlightStyle {
                                                            color: Some(rgba(FOCUS).into()),
                                                            font_weight: Some(FontWeight::BOLD),
                                                            ..Default::default()
                                                        },
                                                    )
                                                })
                                                .collect();
                                            let file = s
                                                .path
                                                .as_ref()
                                                .filter(|_| query.starts_with('#'))
                                                .and_then(|p| p.file_name())
                                                .map(|n| format!(" · {}", n.to_string_lossy()))
                                                .unwrap_or_default();
                                            Some(
                                                div()
                                                    .id(ElementId::NamedInteger(
                                                        "sym".into(),
                                                        i as u64,
                                                    ))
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
                                                    .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                                                    .when(i == sel, |d| d.bg(rgba(SELECT)))
                                                    .child(
                                                        clip(
                                                            StyledText::new(s.name.clone())
                                                                .with_highlights(hl),
                                                        )
                                                        .font_family(code_font()),
                                                    )
                                                    .child(
                                                        clip(format!("{}{file}", s.detail))
                                                            .flex_1()
                                                            .text_size(u(SMALL_SIZE))
                                                            .text_color(rgba(TEXT_3)),
                                                    )
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.go_to_symbol(si);
                                                            cx.notify();
                                                        },
                                                    )),
                                            )
                                        },
                                    ))
                                    .children(branches.into_iter().flatten().enumerate().map(
                                        |(i, (b, create))| {
                                            let label: SharedString = if create {
                                                format!("Create branch {b}").into()
                                            } else {
                                                b.clone().into()
                                            };
                                            Self::popover_item(
                                                ElementId::NamedInteger("branch".into(), i as u64),
                                                if create { "plus" } else { "git-branch" },
                                                label,
                                                i == sel,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.choose_branch(&b, create);
                                                cx.notify();
                                            }))
                                        },
                                    ))
                                    .children(commands.into_iter().flatten().enumerate().map(
                                        |(i, (cmd, label, pos))| {
                                            let hl: Vec<(Range<usize>, HighlightStyle)> = pos
                                                .iter()
                                                .map(|&p| {
                                                    let len = label[p..]
                                                        .chars()
                                                        .next()
                                                        .map_or(1, char::len_utf8);
                                                    (
                                                        p..p + len,
                                                        HighlightStyle {
                                                            color: Some(rgba(FOCUS).into()),
                                                            font_weight: Some(FontWeight::BOLD),
                                                            ..Default::default()
                                                        },
                                                    )
                                                })
                                                .collect();
                                            div()
                                                .id(ElementId::NamedInteger("cmd".into(), i as u64))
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
                                                .hover(|s| s.bg(rgba(ACCENT_HOVER)))
                                                .when(i == sel, |d| d.bg(rgba(SELECT)))
                                                .child(
                                                    clip(
                                                        StyledText::new(label).with_highlights(hl),
                                                    )
                                                    .flex_1(),
                                                )
                                                .children(self.hint(cmd))
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.run(cmd, window, cx);
                                                        cx.notify();
                                                    },
                                                ))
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
                                            .child(if is_palette { "run" } else { "open" }),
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

/// Typed text and input-method composition reach the editor through here.
/// Offsets are UTF-16 over the whole file. While Go to file is open, text goes to its query.
impl EntityInputHandler for Ki {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.term_active() {
            return None;
        }
        let b = self.active_tab()?.buf()?;
        *adjusted = Some(range.clone());
        Some(b.text16(range))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        if self.term_active() {
            return None;
        }
        let b = self.active_tab()?.buf()?;
        let (a, z) = (b.cur.min(b.anchor), b.cur.max(b.anchor));
        Some(UTF16Selection {
            range: b.offset16(a)..b.offset16(z),
            reversed: b.cur < b.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        if self.term_active() {
            return None;
        }
        let b = self.active_tab()?.buf()?;
        b.marked.map(|(a, z)| b.offset16(a)..b.offset16(z))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(b) = self.buf_mut() {
            b.marked = None;
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_and_mark_text_in_range(range, text, None, window, cx);
        if let Some(b) = self.buf_mut() {
            b.marked = None;
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        select: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &mut self.popover {
            Popover::QuickOpen { query, sel } => {
                // ponytail: the query shows only committed text, not the composition.
                if select.is_none() {
                    query.push_str(text);
                    *sel = 0;
                }
            }
            Popover::Pick { query, sel, .. } => {
                if select.is_none() {
                    query.push_str(text);
                    *sel = 0;
                }
            }
            Popover::Project { .. } | Popover::Menu { .. } => {}
            Popover::None => {
                if self.term_active() {
                    if select.is_none()
                        && let Some(s) = &mut self.shell
                    {
                        if s.screen.running() || s.screen.alt_screen() {
                            s.write(text.as_bytes());
                        } else {
                            self.term_insert(text);
                        }
                    }
                    cx.notify();
                    return;
                }
                if let Some(f) = self.field {
                    if select.is_none() {
                        self.field_insert(f, text);
                    }
                    cx.notify();
                    return;
                }
                if self.on_shortcuts_tab() {
                    return;
                }
                let Some(b) = self.buf_mut() else { return };
                let composing = select.is_some();
                if composing || b.extra.is_empty() {
                    b.input(range, text, composing, select);
                } else {
                    b.each(|b| b.input(None, text, false, None));
                }
                self.status = None;
                if !composing {
                    self.after_typing(text);
                }
                self.reveal_cursor();
            }
        }
        cx.notify();
    }

    /// Where the input method should put its candidate window: under the given text.
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.term_active() {
            return None;
        }
        let t = self.active_tab()?;
        let b = t.buf()?;
        let p = b.pos16(range.start);
        let origin = self.code_bounds.get().origin;
        let scrolled = t.scroll.0.borrow().base_handle.offset().y;
        let l = &b.lines[p.row];
        let x = origin.x + self.gutter_w() + caret(window, l).x(l.dbyte(p.col)) - t.hscroll;
        let y = origin.y + u(10.) + u(code_line()) * p.row as f32 + scrolled;
        Some(Bounds::new(point(x, y), size(self.cw, u(code_line()))))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for Ki {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.smooth_step() {
            window.request_animation_frame();
        }
        for c in std::mem::take(&mut self.queued_cmds) {
            self.run(c, window, cx);
        }
        let hub_shown = self.account_menu || (self.show_sidebar && self.panel == Panel::Profile);
        if !self.hub_busy && (self.hub_want || (self.hub.is_none() && hub_shown)) {
            self.hub_want = false;
            self.hub_refresh(cx);
        }
        self.web_sync(window, cx);
        self.ext_web_sync(window, cx);
        let w = f32::from(window.viewport_size().width);
        if w < self.win_w {
            // Shrinking: give the editor room first by folding the agent panel, then the sidebar.
            self.win_w = w;
            if self.column_w() < 420. && self.show_agent {
                self.show_agent = false;
            }
            if self.column_w() < 420. && self.show_sidebar {
                self.show_sidebar = false;
            }
        }
        self.win_w = w;
        let ts = window.text_system();
        let code_font = ts.resolve_font(&font(code_font()));
        self.cw = ts
            .advance(code_font, u(code_size()), 'm')
            .map_or(u(8.4), |s| s.width);
        let term_font = ts.resolve_font(&font(term_font()));
        self.term_cw = ts
            .advance(term_font, u(term_size()), 'm')
            .map_or(u(7.8), |s| s.width);
        // Keep the shell's size in step with the panel (as last painted).
        let b = self.term_bounds.get();
        if let Some(s) = &mut self.shell
            && b.size.width > px(0.)
        {
            let cols = f32::from((b.size.width - u(26.)) / self.term_cw) as usize;
            let lines = f32::from((b.size.height - u(4.)) / u(term_line())) as usize;
            s.resize(cols.max(20), lines.max(3));
            // The other half of a split is as wide.
            if let Some(k) = self.term_partner()
                && let Some(p) = self.term_tabs.get_mut(k).and_then(|t| t.shell.as_mut())
            {
                p.resize(cols.max(20), lines.max(3));
            }
        }
        if std::mem::take(&mut self.reveal_h) {
            self.reveal_cursor_h(window);
        }
        self.update_wrap(window);
        if std::mem::take(&mut self.reveal_wrap)
            && self.wrap_fresh()
            && let Some(t) = self.active_tab()
            && let Some(b) = t.buf()
            && let Some(i) = self.wrap_seg(b.cur.row, b.lines[b.cur.row].dbyte(b.cur.col))
        {
            t.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
        self.start_search(cx);
        self.ensure_lsp(cx);
        self.refresh_marks();
        self.save_session();
        div()
            .track_focus(&self.focus)
            .key_context("Ki")
            .on_key_down(
                cx.listener(|this, ev: &KeyDownEvent, window, cx| this.on_key(ev, window, cx)),
            )
            .on_modifiers_changed(cx.listener(|this, ev: &gpui::ModifiersChangedEvent, window, cx| {
                let at = this.intel.mouse;
                if this.link_move(at, ev.modifiers.secondary(cx), window) {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.dragging = false;
                    this.bar_drag = None;
                    this.hover_drop();
                    this.term_drag = None;
                    if this.side_drag.take().is_some() {
                        this.change_setting(settings::Key::SidebarWidth, this.sidebar_w);
                    }
                    if this.agent_drag.take().is_some() {
                        this.change_setting(settings::Key::AgentWidth, this.agent_w);
                    }
                }),
            )
            .relative()
            .size_full()
            .flex()
            .bg(rgba(CANVAS))
            .text_color(rgba(TEXT))
            .font_family(UI_FONT)
            .text_size(u(UI_SIZE))
            .capture_any_mouse_down(cx.listener(|this, _, _, _| {
                this.field = None;
                this.git_focus = false; // a click on a row takes it back
                this.term_focus = false;
                // A click outside a page gives the keyboard back to KI.
                for p in this.webs.values().flatten() {
                    p.unfocus();
                }
                for p in this.exthost.webs.values().filter_map(|w| w.page.as_ref()) {
                    p.unfocus();
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.bar_drag.is_some() {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        this.bar_to(ev.position.y);
                    } else {
                        this.bar_drag = None;
                    }
                    cx.notify();
                }
                if let Some((x0, w0)) = this.side_drag {
                    let dx = f32::from(ev.position.x - x0) * 100. / zoom() as f32;
                    this.sidebar_w = (w0 + dx).clamp(200., 600.);
                    cx.notify();
                }
                if let Some((x0, w0)) = this.agent_drag {
                    let dx = f32::from(x0 - ev.position.x) * 100. / zoom() as f32;
                    // The editor keeps 420 px, as when the window shrinks.
                    let most = (this.agent_w + this.column_w() - 420.).clamp(320., 900.);
                    this.agent_w = (w0 + dx).clamp(320., most);
                    cx.notify();
                }
                if let Some((y0, h0)) = this.term_drag {
                    let dy = f32::from(y0 - ev.position.y) * 100. / zoom() as f32;
                    this.term_h = (h0 + dy).clamp(120., 900.);
                    cx.notify();
                }
            }))
            .when(self.show_sidebar, |d| d.child(self.sidebar(cx)))
            .child(self.main_area(cx))
            .when(!self.exthost.notes.is_empty(), |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom(u(STATUS_H + 14. + if self.notice.is_some() { 120. } else { 0. }))
                        .right(u(18.))
                        .w(u(400.))
                        .occlude()
                        .flex()
                        .flex_col()
                        .gap(u(8.))
                        .children(self.ext_note_cards(cx)),
                )
            })
            .children(self.notice.as_ref().map(|n| self.notice_card(n, cx)))
            .children(self.popover_layer(cx))
            .children(self.confirm_layer(cx))
    }
}

enum TermLink {
    Url(String),
    /// A file and the 0-based row and column given after it (`src/a.rs:12:5`).
    File(PathBuf, usize, usize),
}

/// What Ctrl+click at char `col` of a terminal line opens: a web address, or a file
/// that exists (relative to `root`), with the line and column after it.
fn term_link(line: &str, col: usize, root: &Path) -> Option<TermLink> {
    let chars: Vec<char> = line.chars().collect();
    let edge = |c: &char| c.is_whitespace() || "\"'`()[]<>{}|".contains(*c);
    if col >= chars.len() || edge(&chars[col]) {
        return None;
    }
    let a = (0..=col).rev().take_while(|&i| !edge(&chars[i])).last().unwrap_or(col);
    let z = (col..chars.len()).take_while(|&i| !edge(&chars[i])).last().map_or(col, |i| i + 1);
    let word: String = chars[a..z].iter().collect();
    let word = word.trim_end_matches(['.', ',', ';', ':']);
    if word.starts_with("http://") || word.starts_with("https://") {
        return Some(TermLink::Url(word.to_string()));
    }
    // path, path:line, path:line:col (a drive's colon is part of the path)
    let mut parts: Vec<&str> = word.rsplitn(3, ':').collect();
    parts.reverse();
    let num = |s: &str| s.parse::<usize>().ok();
    let (path, row, c) = match parts.as_slice() {
        [p, l, c] if num(l).is_some() && num(c).is_some() => (p.to_string(), num(l), num(c)),
        [p, x, l] if num(l).is_some() => (format!("{p}:{x}"), num(l), None),
        [p, l] if num(l).is_some() => (p.to_string(), num(l), None),
        _ => (word.to_string(), None, None),
    };
    let p = Path::new(&path);
    let full = if p.is_absolute() { p.to_path_buf() } else { root.join(p) };
    full.is_file().then(|| TermLink::File(full, row.unwrap_or(1).saturating_sub(1), c.unwrap_or(1).saturating_sub(1)))
}

/// The argument New window starts KI with: open no folder.
const EMPTY: &str = "--empty";

fn last_folder_file() -> PathBuf {
    settings::config_dir().join("last-folder.txt")
}

fn remember_folder(root: &Path) {
    let f = last_folder_file();
    let _ = std::fs::create_dir_all(f.parent().unwrap_or(Path::new(".")));
    let _ = std::fs::write(f, root.to_string_lossy().as_bytes());
    let mut recent = recent_folders();
    recent.retain(|p| !p.as_os_str().eq_ignore_ascii_case(root.as_os_str()));
    recent.insert(0, root.to_path_buf());
    recent.truncate(10);
    let text: Vec<String> = recent.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let _ = std::fs::write(settings::config_dir().join("recent-folders.txt"), text.join("\n"));
}

/// Folders opened lately, newest first (only ones still there).
fn recent_folders() -> Vec<PathBuf> {
    std::fs::read_to_string(settings::config_dir().join("recent-folders.txt"))
        .unwrap_or_default()
        .lines()
        .map(|l| PathBuf::from(l.trim()))
        .filter(|p| p.is_dir())
        .collect()
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default()
}

/// The folder to open: the one named on the command line; else the current folder when
/// started from a shell in it; else (started from the Start menu, Finder or a dock) the
/// folder open last time, or home.
fn start_folder() -> Option<PathBuf> {
    if let Some(a) = std::env::args().nth(1) {
        // New window: no folder, the start page.
        return (a != EMPTY).then(|| PathBuf::from(a));
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    // Home is where Terminal and many launchers start; nobody means it as a project.
    let launched = cwd.parent().is_none()
        || cwd == home_dir()
        || Some(&cwd) == exe_dir.as_ref()
        || cwd.to_string_lossy().to_lowercase().ends_with("system32");
    if !launched {
        return Some(cwd);
    }
    // Nothing opened before (a fresh install): start empty, like VS Code.
    std::fs::read_to_string(last_folder_file())
        .ok()
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_dir())
}

fn main() {
    // ssh asking KI for a password it was given (`remote::ssh`); no window.
    if remote::askpass() {
        return;
    }
    // A crash leaves its reason behind (the window just vanishes otherwise).
    std::panic::set_hook(Box::new(|info| {
        let text = format!("{info}

{}", std::backtrace::Backtrace::force_capture());
        use std::io::Write;
        let f = std::fs::OpenOptions::new().create(true).append(true).open(settings::config_dir().join("last-crash.txt"));
        let _ = f.map(|mut f| writeln!(f, "{text}
"));
    }));
    let root = start_folder().map(|r| std::path::absolute(&r).unwrap_or(r));
    if let Some(r) = &root {
        remember_folder(r);
    }
    #[cfg(windows)]
    tie_children_to_ki();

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
                window_min_size: Some(size(px(560.), px(380.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("KI".into()),
                    appears_transparent: true,
                    // The Mac's own buttons, centred in KI's top bar.
                    traffic_light_position: Some(point(px(14.), px(9.))),
                }),
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx| Ki::new(root, cx));
                view.read(cx).focus.clone().focus(window, cx);
                let weak = view.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    weak.update(cx, |this, cx| {
                        if !this.tabs.iter().any(Tab::dirty) {
                            return true;
                        }
                        this.guard_unsaved(None, window, cx, |_, window, _| window.remove_window());
                        false
                    })
                    .unwrap_or(true)
                });
                view
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn ki_gets_its_job() {
        assert!(super::tie_children_to_ki());
    }

    use super::*;

    #[test]
    fn names_share_roots() {
        assert_eq!(dir_name(Path::new(r"\\sshfs\kitest@localhost!2222")), "kitest@localhost:2222");
        assert_eq!(dir_name(Path::new(r"\\sshfs\kitest@localhost!2222\")), "kitest@localhost:2222");
        assert_eq!(dir_name(Path::new(r"C:\code\ki")), "ki");
    }

    #[test]
    fn search_finds_lines_case_insensitively() {
        let dir = std::env::temp_dir().join("ki-search-test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("a.rs"),
            "fn main() {
    let Total = 1;
}
",
        )
        .unwrap();
        std::fs::write(dir.join("b.bin"), [0xff, 0xfe, 0x00]).unwrap();
        let files = vec!["a.rs".to_string(), "b.bin".to_string()];
        let (hits, cut) = search_files(&dir, &files, &editor::pattern("total", false, false, false).unwrap(), &[], &[]);
        assert!(!cut);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1, [(1, vec![8..13], "    let Total = 1;".to_string())]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn closing_tabs_keeps_active_in_range() {
        assert_eq!(active_after_close(2, 0, 2), Some(1)); // closed left of active: shift
        assert_eq!(active_after_close(0, 1, 1), Some(0)); // closed right: stay
        assert_eq!(active_after_close(1, 1, 1), Some(0)); // closed active (last): clamp
        assert_eq!(active_after_close(0, 0, 0), None); // nothing left
    }

    #[test]
    fn reread_tree_keeps_open_folders() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut e = read_dir_sorted(&root, 0);
        let src = e.iter().position(|x| &*x.name == "src").unwrap();
        toggle_dir(&mut e, src);
        let again = reread_tree(&root, &e, 0);
        assert_eq!(
            again
                .iter()
                .map(|x| (&x.path, x.expanded))
                .collect::<Vec<_>>(),
            e.iter().map(|x| (&x.path, x.expanded)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn terminal_links() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let line = "error at src/main.rs:12:5 see https://example.com/x.";
        match term_link(line, 12, root) {
            Some(TermLink::File(p, 11, 4)) => assert!(p.ends_with("src/main.rs")),
            _ => panic!("no file link"),
        }
        assert!(matches!(term_link(line, 35, root), Some(TermLink::Url(u)) if u == "https://example.com/x"));
        assert!(term_link(line, 2, root).is_none());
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
