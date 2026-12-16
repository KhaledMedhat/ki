//! Design tokens. Colours are 0xRRGGBBAA (use `rgba()`), sizes go through `u()` so Ctrl +/- zooms everything.
//! Spec: design/ki-ui-v2.src.html (same names). Colours from Cursor Dark, layout and popovers after T3 Code.

use std::sync::RwLock;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use serde_json::{Map, Value};

use gpui::{Pixels, px};

/// A colour theme. The tokens below are the Dark one; another theme swaps each token for
/// its own colour in `rgba()`, so the rest of KI never needs to know which theme is on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Palette {
    /// Light themes also turn white overlays (lines, hover, selection) into black ones.
    light: bool,
    canvas: u32,
    card: u32,
    raised: u32,
    overlay: u32,
    text: u32,
    strong: u32,
    text2: u32,
    text3: u32,
    gutter: u32,
    code: u32,
    accent: u32,
    /// keyword, string, function, number, self, comment
    syn: [u32; 6],
    /// added, modified, deleted
    git: [u32; 3],
    /// error, warning
    diag: [u32; 2],
}

#[rustfmt::skip]
pub const PALETTES: [Palette; 7] = [
    Palette { light: false, canvas: CANVAS, card: CARD, raised: RAISED, overlay: OVERLAY, text: TEXT, strong: TEXT_STRONG, text2: TEXT_2, text3: TEXT_3, gutter: GUTTER, code: CODE, accent: FOCUS,
        syn: [SYN_KEYWORD, SYN_STRING, SYN_FUNCTION, SYN_NUMBER, SYN_SELF, SYN_COMMENT], git: [GIT_ADDED, GIT_MODIFIED, GIT_DELETED], diag: [DIAG_ERROR, DIAG_WARN] },
    Palette { light: true, canvas: 0xf3f3f4ff, card: 0xfbfbfbff, raised: 0xe8e8ebff, overlay: 0xffffffff, text: 0x2b2b30ff, strong: 0x111114ff, text2: 0x5c5c66ff, text3: 0x70707aff, gutter: 0x9a9aa2ff, code: 0x2e2e34ff, accent: 0x5b7299ff,
        syn: [0x1d7f72ff, 0xa23c99ff, 0xa8571cff, 0x8a6414ff, 0x5b48c2ff, 0x8a8a90ff], git: [0x3f8f4fff, 0xa8761aff, 0xc94a40ff], diag: [0xd23b3bff, 0x9a7d1aff] },
    Palette { light: false, canvas: 0x10141cff, card: 0x151a24ff, raised: 0x1e2532ff, overlay: 0x19202bff, text: 0xdde3ecff, strong: 0xffffffff, text2: 0x9aa6b8ff, text3: 0x8390a3ff, gutter: 0x5d6878ff, code: 0xd3dbe6ff, accent: 0x82a6d9ff,
        syn: [0x7fc8d6ff, 0xc3a6e8ff, 0x8ab4f0ff, 0xe0b482ff, 0xb4a2f0ff, 0x6b778aff], git: [0x7fbf95ff, 0xd9bd7eff, 0xe07a72ff], diag: [0xef5f5fff, 0xc8b26aff] },
    Palette { light: false, canvas: 0x111513ff, card: 0x161b18ff, raised: 0x1f2621ff, overlay: 0x1a201cff, text: 0xdde5dfff, strong: 0xffffffff, text2: 0x9caba1ff, text3: 0x86958aff, gutter: 0x5f6b63ff, code: 0xd4ddd6ff, accent: 0x8fb59cff,
        syn: [0x8cc9b0ff, 0xd6b98cff, 0xb5cf8aff, 0xe0a87aff, 0xa9b8e0ff, 0x6f7c73ff], git: [0x86c294ff, 0xd9c07eff, 0xe08072ff], diag: [0xee6262ff, 0xc6b46aff] },
    Palette { light: false, canvas: 0x171412ff, card: 0x1d1916ff, raised: 0x27221eff, overlay: 0x221d1aff, text: 0xe8e1daff, strong: 0xffffffff, text2: 0xaaa096ff, text3: 0x958b81ff, gutter: 0x6d645cff, code: 0xdcd4ccff, accent: 0xc9a27eff,
        syn: [0xd99a7aff, 0xb8c48aff, 0xe6c07aff, 0xd9a0b0ff, 0xb0a0d8ff, 0x7d746cff], git: [0x9cc28aff, 0xe0be7aff, 0xe5786bff], diag: [0xf06050ff, 0xd0b060ff] },
    Palette { light: true, canvas: 0xf2efe8ff, card: 0xfaf8f3ff, raised: 0xe6e1d6ff, overlay: 0xfffdf8ff, text: 0x2f2b26ff, strong: 0x15120eff, text2: 0x6a6359ff, text3: 0x766f64ff, gutter: 0xa39b8eff, code: 0x312c26ff, accent: 0x8a6a45ff,
        syn: [0x2f6f6aff, 0x8c3f7aff, 0x9a5418ff, 0x7a5a10ff, 0x5a4aa8ff, 0x948b7eff], git: [0x3f7f4aff, 0x9a6c18ff, 0xb8483eff], diag: [0xc23a32ff, 0x8a6f12ff] },
    Palette { light: false, canvas: 0x000000ff, card: 0x0a0a0aff, raised: 0x242424ff, overlay: 0x121212ff, text: 0xf5f5f5ff, strong: 0xffffffff, text2: 0xd0d0d0ff, text3: 0xb8b8b8ff, gutter: 0x949494ff, code: 0xf2f2f2ff, accent: 0xa8c4ffff,
        syn: [0x7ee0d0ff, 0xf2a6eaff, 0xffc48aff, 0xffd98aff, 0xc2b4ffff, 0xa0a0a0ff], git: [0x8fe0a0ff, 0xffd98aff, 0xff8a80ff], diag: [0xff6060ff, 0xffd060ff] },
];

/// Theme names for Settings, in `PALETTES` order (Dark, Light, Midnight, ...).
pub const THEME_NAMES: &[&str] = &["Dark", "Light", "Midnight", "Forest", "Ember", "Paper", "High contrast"];

/// Accent colours: (name, on dark themes, on light themes). The first keeps the theme's own.
pub const ACCENTS: [(&str, u32, u32); 7] = [
    ("Theme's own", 0, 0),
    ("Steel", 0x8fa3c4ff, 0x5b7299ff),
    ("Sage", 0x8fb59cff, 0x4f7a5cff),
    ("Sand", 0xc9a27eff, 0x8a6a45ff),
    ("Rose", 0xd19aa8ff, 0xa0566aff),
    ("Lavender", 0xa99fd6ff, 0x6a5fa8ff),
    ("Ocean", 0x7fb6c9ff, 0x3f7a8cff),
];
pub const ACCENT_NAMES: &[&str] = &["Theme's own", "Steel", "Sage", "Sand", "Rose", "Lavender", "Ocean"];

static THEME: AtomicUsize = AtomicUsize::new(0);
/// A theme installed from Open VSX, when one is in use: it wins over THEME.
static CUSTOM: RwLock<Option<Palette>> = RwLock::new(None);

pub fn set_custom(p: Option<Palette>) {
    *CUSTOM.write().unwrap() = p;
}

pub fn custom_on() -> bool {
    CUSTOM.read().unwrap().is_some()
}
static ACCENT: AtomicUsize = AtomicUsize::new(0);

pub fn set_theme(theme: usize, accent: usize) {
    THEME.store(theme.min(PALETTES.len() - 1), Ordering::Relaxed);
    ACCENT.store(accent.min(ACCENTS.len() - 1), Ordering::Relaxed);
}

/// Colours for a chip in Settings: theme `i`'s (background, accent), drawn as they are.
pub fn theme_swatch(i: usize) -> (u32, u32) {
    let p = &PALETTES[i.min(PALETTES.len() - 1)];
    (p.canvas, p.accent)
}

/// Accent `i` as it shows in the current theme (the theme's own for 0).
pub fn accent_swatch(i: usize) -> u32 {
    map(THEME.load(Ordering::Relaxed), i.min(ACCENTS.len() - 1), FOCUS)
}

/// A colour for drawing, in the current theme.
pub fn rgba(c: u32) -> gpui::Rgba {
    gpui::rgba(map(THEME.load(Ordering::Relaxed), ACCENT.load(Ordering::Relaxed), c))
}

/// Token `c` in theme `t` with accent `a`.
fn map(t: usize, a: usize, c: u32) -> u32 {
    let custom = *CUSTOM.read().unwrap();
    if t == 0 && a == 0 && custom.is_none() {
        return c;
    }
    let p = &custom.unwrap_or(PALETTES[t]);
    let accent = match ACCENTS[a] {
        (_, 0, _) => p.accent,
        (_, dark, light) => if p.light { light } else { dark },
    };
    let alpha = |x: u32, al: u32| (x & !0xff) | al;
    match c {
        CANVAS => p.canvas,
        CARD => p.card,
        RAISED => p.raised,
        OVERLAY => p.overlay,
        TEXT => p.text,
        TEXT_STRONG => p.strong,
        TEXT_2 => p.text2,
        TEXT_3 => p.text3,
        GUTTER => p.gutter,
        CODE => p.code, // also the terminal's default text
        FOCUS => accent,
        CODE_SELECT => alpha(accent, if p.light { 0x38 } else { 0x40 }),
        ACCENT_SOFT => alpha(accent, if p.light { 0x1a } else { 0x1f }),
        ACCENT_LINE => alpha(accent, if p.light { 0x40 } else { 0x4d }),
        ACCENT_HOVER => alpha(accent, if p.light { 0x12 } else { 0x14 }),
        SYN_KEYWORD => p.syn[0],
        SYN_STRING => p.syn[1],
        SYN_FUNCTION => p.syn[2],
        SYN_NUMBER => p.syn[3],
        SYN_SELF => p.syn[4],
        SYN_COMMENT => p.syn[5],
        GIT_ADDED => p.git[0],
        GIT_MODIFIED => p.git[1],
        GIT_DELETED => p.git[2],
        DIFF_ADD => alpha(p.git[0], if p.light { 0x1f } else { 0x22 }),
        DIFF_DEL => alpha(p.git[2], if p.light { 0x1f } else { 0x26 }),
        DIAG_ERROR => p.diag[0],
        DIAG_WARN => p.diag[1],
        DIAG_FADE => alpha(p.card, 0x8c),
        c if !p.light => c,
        SCRIM => 0x00000033,
        FIND_MATCH => 0xe2b04a55,
        FIND_CURRENT => 0xd99a2a80,
        DEBUG_LINE => 0xd99a2a33,
        ON_ACCENT => 0xffffffff, // dark accents on light themes take white text
        // terminal colours that vanish on white
        0xccccccff => 0x555555ff,
        0xe5e510ff => 0x8f7f00ff,
        0xf5f543ff => 0x7f7000ff,
        // white overlays (lines, hover, selection) become black ones
        c if c >> 8 == 0xffffff => c & 0xff,
        c => c,
    }
}

// Surfaces
pub const CANVAS: u32 = 0x141414ff; // window, sidebar
pub const CARD: u32 = 0x1a1a1aff; // editor card
pub const RAISED: u32 = 0x222222ff; // active tab pill, project tile, kbd
pub const OVERLAY: u32 = 0x1e1e1eff; // popovers, composer
pub const SCRIM: u32 = 0x00000059;
pub const LINE: u32 = 0xffffff0f;
pub const LINE_STRONG: u32 = 0xffffff1a;
pub const HOVER: u32 = 0xffffff0d;
pub const SELECT: u32 = 0xffffff17;

// Text (all on CANVAS/CARD pass 4.5:1 except GUTTER, deliberately dim)
pub const TEXT: u32 = 0xe4e4e7ff;
pub const TEXT_STRONG: u32 = 0xffffffff;
pub const TEXT_2: u32 = 0xa1a1aaff;
pub const TEXT_3: u32 = 0x8b8b93ff;
pub const GUTTER: u32 = 0x6e6e6eff;
/// Editor: current line and selected text.
pub const CODE_ROW: u32 = 0xffffff08;
pub const FIND_MATCH: u32 = 0x9e6a0359; // other matches of Find
pub const FIND_CURRENT: u32 = 0xe2c08d80; // the match the cursor is on
pub const CODE_SELECT: u32 = 0x8fa3c440;
pub const CODE: u32 = 0xd6d6ddff;

// Accent and states
/// Text on the accent: near-black on dark themes (light accents), white on light ones.
pub const ON_ACCENT: u32 = 0x0b0b0bff;
pub const FOCUS: u32 = 0x8fa3c4ff; // Steel: KI's accent // focus ring, fuzzy-match letters
/// The accent as a tint behind accent text, and as its border.
pub const ACCENT_SOFT: u32 = 0x8fa3c41f;
pub const ACCENT_LINE: u32 = 0x8fa3c44d;
/// A row under the pointer: a breath of the accent, so hovering has some colour.
pub const ACCENT_HOVER: u32 = 0x8fa3c414;
// Source control letters (VS Code's)
pub const GIT_ADDED: u32 = 0x81b88bff;
pub const GIT_MODIFIED: u32 = 0xe2c08dff;
pub const GIT_DELETED: u32 = 0xe5756bff;
// Side-by-side diff: removed and added lines, and the blank side of an unpaired line.
pub const DIFF_DEL: u32 = 0xe5756b26;
pub const DIFF_ADD: u32 = 0x81b88b22;
pub const DIFF_GAP: u32 = 0xffffff06;
// Minimap: a line of code, and the part on screen.
pub const MINIMAP_LINE: u32 = 0xffffff30;
pub const MINIMAP_VIEW: u32 = 0xffffff10;
pub const MINIMAP_W: f32 = 72.;
// The line the debugger is paused on.
pub const DEBUG_LINE: u32 = 0xe2c08d2e;
pub const DIAG_ERROR: u32 = 0xf14c4cff;
pub const DIAG_WARN: u32 = 0xb8aa6cff;
pub const DIAG_INFO: u32 = 0x3794ffff;
/// Laid over unused code to grey it out.
pub const DIAG_FADE: u32 = 0x1a1a1a8c;

// Syntax (Cursor Dark)
pub const SYN_KEYWORD: u32 = 0x83d6c5ff;
pub const SYN_STRING: u32 = 0xe394dcff;
pub const SYN_FUNCTION: u32 = 0xefb080ff;
pub const SYN_NUMBER: u32 = 0xebc88dff;
pub const SYN_SELF: u32 = 0xaa9bf5ff;
pub const SYN_COMMENT: u32 = 0x7a7a7aff;

// Type
// Each system's own fonts: Segoe UI and Cascadia Mono aren't on a Mac, where GPUI would
// fall back to Helvetica for both (proportional code).
#[cfg(not(target_os = "macos"))]
pub const UI_FONT: &str = "Segoe UI";
#[cfg(not(target_os = "macos"))]
pub const CODE_FONT: &str = "Cascadia Mono";
#[cfg(target_os = "macos")]
pub const UI_FONT: &str = ".SystemUIFont"; // San Francisco
#[cfg(target_os = "macos")]
pub const CODE_FONT: &str = "Menlo";
pub const UI_SIZE: f32 = 14.;
pub const SMALL_SIZE: f32 = 13.;
pub const TINY_SIZE: f32 = 12.;
pub const CODE_SIZE: f32 = 14.;
pub const CODE_LINE: f32 = 22.;
pub const TERM_SIZE: f32 = 13.;
pub const TERM_LINE: f32 = 19.;
pub const TERM_H: f32 = 300.;

// Layout
pub const BAR_H: f32 = 32.;
pub const ROW_H: f32 = 30.; // tree, open editors, menu rows: big enough to hit
pub const ITEM_H: f32 = 36.; // popover items
pub const TAB_H: f32 = 32.;
pub const STATUS_H: f32 = 32.;
pub const AGENT_W: f32 = 400.;
pub const SIDEBAR_W: f32 = 280.;
pub const GUTTER_W: f32 = 64.;
pub const ICON: f32 = 18.;
pub const ICON_SM: f32 = 15.;
pub const BUTTON: f32 = 32.;
pub const BAR_BUTTON: f32 = 24.; // top bar: smaller, quieter
pub const R_ROW: f32 = 8.;
pub const R_CARD: f32 = 12.;
pub const R_POP: f32 = 14.;
pub const R_COMPOSER: f32 = 16.;

// Zoom (Ctrl +/-/0), stored as percent
static ZOOM: AtomicU32 = AtomicU32::new(100);
pub fn zoom() -> u32 {
    ZOOM.load(Ordering::Relaxed)
}
pub fn set_zoom(pct: u32) {
    ZOOM.store(pct.clamp(70, 200), Ordering::Relaxed);
}
// Code and terminal text sizes, changed in Settings; stored as f32 bits.
static CODE_PX: AtomicU32 = AtomicU32::new(0);
static TERM_PX: AtomicU32 = AtomicU32::new(0);
fn read(a: &AtomicU32, default: f32) -> f32 {
    match a.load(Ordering::Relaxed) {
        0 => default,
        b => f32::from_bits(b),
    }
}
pub fn code_size() -> f32 {
    read(&CODE_PX, CODE_SIZE)
}
static LINE_PCT: AtomicU32 = AtomicU32::new(0);
/// Line height: a percentage of the font size from Settings, else the default's
/// proportion (22 for 14).
pub fn code_line() -> f32 {
    match LINE_PCT.load(Ordering::Relaxed) {
        0 => (code_size() * CODE_LINE / CODE_SIZE).round(),
        pct => (code_size() * pct as f32 / 100.).round().max(code_size() + 2.),
    }
}
pub fn set_line_height(pct: f32) {
    LINE_PCT.store(pct as u32, Ordering::Relaxed);
}
static CODE_FAMILY: std::sync::RwLock<Option<&'static str>> = std::sync::RwLock::new(None);
/// The code font: the Settings one, else CODE_FONT (Cascadia Mono; Menlo on a Mac).
pub fn code_font() -> &'static str {
    CODE_FAMILY.read().ok().and_then(|f| *f).unwrap_or(CODE_FONT)
}
pub fn set_code_font(name: &str) {
    let name = name.trim();
    let v = (!name.is_empty() && name != CODE_FONT).then(|| &*Box::leak(name.to_string().into_boxed_str()));
    if let Ok(mut f) = CODE_FAMILY.write()
        && f.as_deref() != v.as_deref()
    {
        *f = v; // ponytail: the old name leaks, a few bytes per change of font
    }
}
pub fn term_size() -> f32 {
    read(&TERM_PX, TERM_SIZE)
}
static TERM_PCT: AtomicU32 = AtomicU32::new(0);
pub fn term_line() -> f32 {
    match TERM_PCT.load(Ordering::Relaxed) {
        0 => (term_size() * TERM_LINE / TERM_SIZE).round(),
        pct => (term_size() * pct as f32 / 100.).round().max(term_size() + 2.),
    }
}
pub fn set_term_line(pct: f32) {
    TERM_PCT.store(pct as u32, Ordering::Relaxed);
}
static TERM_FAMILY: std::sync::RwLock<Option<&'static str>> = std::sync::RwLock::new(None);
/// The terminal font: its own setting, else the code font.
pub fn term_font() -> &'static str {
    TERM_FAMILY.read().ok().and_then(|f| *f).unwrap_or_else(code_font)
}
pub fn set_term_font(name: &str) {
    let name = name.trim();
    let v = (!name.is_empty()).then(|| &*Box::leak(name.to_string().into_boxed_str()));
    if let Ok(mut f) = TERM_FAMILY.write()
        && f.as_deref() != v.as_deref()
    {
        *f = v; // ponytail: the old name leaks, a few bytes per change of font
    }
}
pub fn set_text_sizes(code: f32, term: f32) {
    CODE_PX.store(code.to_bits(), Ordering::Relaxed);
    TERM_PX.store(term.to_bits(), Ordering::Relaxed);
}
/// Changes whenever laid-out code widths would.
pub fn layout_key() -> u32 {
    let font = code_font().bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    (zoom() * 1000 + code_size() as u32) ^ font.wrapping_mul(7919) ^ (LINE_PCT.load(Ordering::Relaxed) << 20)
}
/// A design size in pixels at the current zoom.
pub fn u(v: f32) -> Pixels {
    px(v * zoom() as f32 / 100.)
}

// ---------- themes from VS Code ----------

/// "#rgb", "#rgba", "#rrggbb" or "#rrggbbaa" as 0xRRGGBBAA.
fn hex(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix('#')?;
    let v = u32::from_str_radix(h, 16).ok()?;
    let dup = |x: u32| (x << 4) | x;
    Some(match h.len() {
        3 => (dup(v >> 8 & 15) << 24) | (dup(v >> 4 & 15) << 16) | (dup(v & 15) << 8) | 0xff,
        4 => (dup(v >> 12 & 15) << 24) | (dup(v >> 8 & 15) << 16) | (dup(v >> 4 & 15) << 8) | dup(v & 15),
        6 => (v << 8) | 0xff,
        8 => v,
        _ => return None,
    })
}

fn chan(c: u32, i: u32) -> f32 {
    ((c >> (24 - 8 * i)) & 0xff) as f32
}

/// `a` moved `k` (0..1) of the way to `b`, opaque.
fn mix(a: u32, b: u32, k: f32) -> u32 {
    let ch = |i| (chan(a, i) + (chan(b, i) - chan(a, i)) * k).round() as u32;
    (ch(0) << 24) | (ch(1) << 16) | (ch(2) << 8) | 0xff
}

/// A see-through colour laid over `bg`.
fn over(c: u32, bg: u32) -> u32 {
    mix(bg, c | 0xff, (c & 0xff) as f32 / 255.)
}

fn luma(c: u32) -> f32 {
    (0.2126 * chan(c, 0) + 0.7152 * chan(c, 1) + 0.0722 * chan(c, 2)) / 255.
}

/// JSON with comments and trailing commas (how VS Code themes are written) as JSON.
pub fn strip_jsonc(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                let start = i;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i = (i + 1).min(b.len());
                out.push_str(&src[start..i]);
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
            }
            b',' => {
                let rest = src[i + 1..].trim_start();
                if !(rest.starts_with('}') || rest.starts_with(']')) {
                    out.push(',');
                }
                i += 1;
            }
            _ => {
                let ch = src[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

impl Palette {
    /// KI's colours for a VS Code colour theme (`colors` and `tokenColors`). `light` comes
    /// from the theme's uiTheme, when it says.
    pub fn from_vscode(theme: &Value, light: Option<bool>) -> Palette {
        let colors = theme.get("colors").and_then(Value::as_object).cloned().unwrap_or_default();
        let get = |k: &str| colors.get(k).and_then(Value::as_str).and_then(hex);
        let bg = get("editor.background").map(|c| over(c, 0x1e1e1eff)).unwrap_or(0x1e1e1eff);
        let light = light.unwrap_or(luma(bg) > 0.5);
        let fg = get("editor.foreground").or(get("foreground")).map(|c| over(c, bg)).unwrap_or(if light { 0x333333ff } else { 0xd4d4d4ff });
        let solid = |k: &str| get(k).map(|c| over(c, bg));
        let canvas = ["sideBar.background", "activityBar.background", "titleBar.activeBackground"]
            .iter()
            .filter_map(|k| solid(k))
            .find(|&c| c != bg)
            .unwrap_or_else(|| mix(bg, 0x000000ff, if light { 0.04 } else { 0.18 }));
        let overlay = ["editorWidget.background", "quickInput.background", "dropdown.background"]
            .iter()
            .filter_map(|k| solid(k))
            .next()
            .unwrap_or_else(|| mix(bg, fg, 0.04));
        let text2 = solid("descriptionForeground").filter(|&c| c != fg).unwrap_or_else(|| mix(fg, bg, 0.3));
        // The accent carries ON_ACCENT text: light enough for dark ink on dark themes,
        // dark enough for white on light ones.
        let mut accent = ["focusBorder", "button.background", "textLink.foreground", "activityBarBadge.background", "editorCursor.foreground"]
            .iter()
            .filter_map(|k| solid(k))
            .find(|&c| (luma(c) - luma(bg)).abs() > 0.15)
            .unwrap_or(if light { 0x5b7299ff } else { FOCUS });
        for _ in 0..10 {
            match (light, luma(accent)) {
                (false, l) if l < 0.45 => accent = mix(accent, 0xffffffff, 0.15),
                (true, l) if l > 0.35 => accent = mix(accent, 0x000000ff, 0.15),
                _ => break,
            }
        }
        let base = &PALETTES[if light { 1 } else { 0 }];
        let syn = token_colours(theme, base.syn, bg);
        let git = [
            solid("gitDecoration.addedResourceForeground").or(solid("gitDecoration.untrackedResourceForeground")).unwrap_or(base.git[0]),
            solid("gitDecoration.modifiedResourceForeground").unwrap_or(base.git[1]),
            solid("gitDecoration.deletedResourceForeground").unwrap_or(base.git[2]),
        ];
        let diag = [solid("editorError.foreground").unwrap_or(base.diag[0]), solid("editorWarning.foreground").unwrap_or(base.diag[1])];
        Palette {
            light,
            canvas,
            card: bg,
            raised: mix(bg, fg, 0.09),
            overlay,
            text: fg,
            strong: mix(fg, if light { 0x000000ff } else { 0xffffffff }, 0.6),
            text2,
            text3: mix(fg, bg, 0.4),
            gutter: solid("editorLineNumber.foreground").unwrap_or_else(|| mix(fg, bg, 0.55)),
            code: fg,
            accent,
            syn,
            git,
            diag,
        }
    }

    /// (background, accent) for a swatch.
    pub fn swatch(&self) -> (u32, u32) {
        (self.canvas, self.accent)
    }

    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        let mut put = |k: &str, c: u32| {
            m.insert(k.into(), Value::from(format!("#{c:08x}")));
        };
        for (k, c) in self.named() {
            put(k, c);
        }
        m.insert("light".into(), Value::from(self.light));
        Value::Object(m)
    }

    pub fn from_json(v: &Value) -> Option<Palette> {
        let mut p = PALETTES[if v.get("light")?.as_bool()? { 1 } else { 0 }];
        p.light = v["light"].as_bool()?;
        let names: Vec<&str> = p.named().iter().map(|n| n.0).collect();
        for (i, k) in names.into_iter().enumerate() {
            let c = hex(v.get(k)?.as_str()?)?;
            *p.slot(i) = c;
        }
        Some(p)
    }

    fn named(&self) -> [(&'static str, u32); 22] {
        let p = self;
        [
            ("canvas", p.canvas), ("card", p.card), ("raised", p.raised), ("overlay", p.overlay), ("text", p.text),
            ("strong", p.strong), ("text2", p.text2), ("text3", p.text3), ("gutter", p.gutter), ("code", p.code),
            ("accent", p.accent), ("keyword", p.syn[0]), ("string", p.syn[1]), ("function", p.syn[2]),
            ("number", p.syn[3]), ("self", p.syn[4]), ("comment", p.syn[5]), ("added", p.git[0]),
            ("modified", p.git[1]), ("deleted", p.git[2]), ("error", p.diag[0]), ("warning", p.diag[1]),
        ]
    }

    fn slot(&mut self, i: usize) -> &mut u32 {
        let p = self;
        match i {
            0 => &mut p.canvas, 1 => &mut p.card, 2 => &mut p.raised, 3 => &mut p.overlay, 4 => &mut p.text,
            5 => &mut p.strong, 6 => &mut p.text2, 7 => &mut p.text3, 8 => &mut p.gutter, 9 => &mut p.code,
            10 => &mut p.accent, 11..=16 => &mut p.syn[i - 11], 17..=19 => &mut p.git[i - 17],
            _ => &mut p.diag[i - 20],
        }
    }
}

/// The six syntax colours from a theme's tokenColors (TextMate scopes), else `base`'s.
fn token_colours(theme: &Value, base: [u32; 6], bg: u32) -> [u32; 6] {
    let mut rules: Vec<(Vec<String>, u32)> = vec![];
    for r in theme.get("tokenColors").and_then(Value::as_array).into_iter().flatten() {
        let Some(fg) = r.pointer("/settings/foreground").and_then(Value::as_str).and_then(hex) else { continue };
        let scopes: Vec<String> = match r.get("scope") {
            Some(Value::String(s)) => s.split(',').map(|x| x.trim().to_string()).collect(),
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(|x| x.trim().to_string()).collect(),
            _ => continue,
        };
        rules.push((scopes, over(fg, bg)));
    }
    const WANT: [&[&str]; 6] = [
        &["keyword.control", "storage.type", "keyword", "storage"],
        &["string.quoted", "string"],
        &["entity.name.function", "support.function", "meta.function-call"],
        &["constant.numeric", "constant.language", "constant"],
        &["variable.language", "entity.name.type", "support.type", "variable.parameter"],
        &["comment"],
    ];
    let mut out = base;
    for (i, want) in WANT.iter().enumerate() {
        let hit = want.iter().find_map(|w| {
            rules.iter().find(|(scopes, _)| {
                scopes.iter().any(|s| !s.contains(' ') && (s == w || s.starts_with(&format!("{w}."))))
            })
        });
        if let Some((_, c)) = hit {
            out[i] = *c;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_swap_tokens_and_overlays() {
        assert_eq!(map(0, 0, CANVAS), CANVAS);
        assert_eq!(map(1, 0, CANVAS), 0xf3f3f4ff);
        assert_eq!(map(1, 0, HOVER), 0x0000000d); // white overlay -> black overlay on light
        assert_eq!(map(2, 0, HOVER), HOVER); // dark themes keep white overlays
        assert_eq!(map(1, 0, ON_ACCENT), 0xffffffff); // white on light themes' dark accents
        assert_eq!(map(2, 0, ON_ACCENT), ON_ACCENT);
        assert_eq!(map(0, 2, ACCENT_SOFT), 0x8fb59c1f);
        assert_eq!(map(0, 2, FOCUS), 0x8fb59cff); // Sage accent on Dark
        assert_eq!(map(5, 2, FOCUS), 0x4f7a5cff); // its light shade on Paper
        assert_eq!(map(0, 2, CODE_SELECT), 0x8fb59c40);
        assert_eq!(PALETTES.len(), THEME_NAMES.len());
    }

    #[test]
    fn reads_vscode_themes() {
        let src = r##"{
            // a comment, "with a quote"
            "colors": { "editor.background": "#282a36", "editor.foreground": "#f8f8f2", "focusBorder": "#6272a4", },
            /* block */ "tokenColors": [
                { "scope": "comment", "settings": { "foreground": "#6272a4" } },
                { "scope": ["keyword.control", "storage"], "settings": { "foreground": "#ff79c6" } },
                { "scope": "string.quoted.double, string", "settings": { "foreground": "#f1fa8c" } },
            ],
        }"##;
        let v: Value = serde_json::from_str(&strip_jsonc(src)).unwrap();
        let p = Palette::from_vscode(&v, None);
        assert!(!p.light);
        assert_eq!(p.card, 0x282a36ff);
        assert_eq!(p.syn[0], 0xff79c6ff);
        assert_eq!(p.syn[1], 0xf1fa8cff);
        assert_eq!(p.syn[5], 0x6272a4ff);
        assert!(luma(p.accent) >= 0.45, "accent light enough for dark text");
        assert_eq!(Palette::from_json(&p.to_json()), Some(p));
        assert_eq!(hex("#abc"), Some(0xaabbccff));
        assert_eq!(strip_jsonc(r#"{"a": "x // y", }"#), r#"{"a": "x // y" }"#);
        assert!(ACCENTS.iter().zip(ACCENT_NAMES).all(|(a, n)| a.0 == *n));
    }
}
