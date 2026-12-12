//! Design tokens. Colours are 0xRRGGBBAA (use `rgba()`), sizes go through `u()` so Ctrl +/- zooms everything.
//! Spec: design/ki-ui-v2.src.html (same names). Colours from Cursor Dark, layout and popovers after T3 Code.

use std::sync::atomic::{AtomicU32, Ordering};

use gpui::{Pixels, px};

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
pub const FOCUS: u32 = 0x8fa3c4ff; // Steel: KI's accent // focus ring, fuzzy-match letters
pub const CLOSE_HOVER: u32 = 0xe81123ff;
// Source control letters (VS Code's)
pub const GIT_ADDED: u32 = 0x81b88bff;
pub const GIT_MODIFIED: u32 = 0xe2c08dff;
pub const GIT_DELETED: u32 = 0xe5756bff;
// Side-by-side diff: removed and added lines, and the blank side of an unpaired line.
pub const DIFF_DEL: u32 = 0xe5756b26;
pub const DIFF_ADD: u32 = 0x81b88b22;
pub const DIFF_GAP: u32 = 0xffffff06;
// The line the debugger is paused on.
pub const DEBUG_LINE: u32 = 0xe2c08d2e;
pub const DIAG_ERROR: u32 = 0xf14c4cff;
pub const DIAG_WARN: u32 = 0xb8aa6cff;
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
pub const UI_FONT: &str = "Segoe UI";
pub const CODE_FONT: &str = "Cascadia Mono";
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
pub const AGENT_W: f32 = 380.;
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
/// Line height keeps the default's proportion (22 for 14).
pub fn code_line() -> f32 {
    (code_size() * CODE_LINE / CODE_SIZE).round()
}
pub fn term_size() -> f32 {
    read(&TERM_PX, TERM_SIZE)
}
pub fn term_line() -> f32 {
    (term_size() * TERM_LINE / TERM_SIZE).round()
}
pub fn set_text_sizes(code: f32, term: f32) {
    CODE_PX.store(code.to_bits(), Ordering::Relaxed);
    TERM_PX.store(term.to_bits(), Ordering::Relaxed);
}
/// Changes whenever laid-out code widths would.
pub fn layout_key() -> u32 {
    zoom() * 1000 + code_size() as u32
}
/// A design size in pixels at the current zoom.
pub fn u(v: f32) -> Pixels {
    px(v * zoom() as f32 / 100.)
}
