//! Design tokens. Colours are 0xRRGGBBAA (use `rgba()`), sizes go through `u()` so Ctrl +/- zooms everything.
//! Spec: design/ki-ui-v2.src.html (same names). Colours from Cursor Dark, layout and popovers after T3 Code.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use gpui::{Pixels, px};

static LIGHT: AtomicBool = AtomicBool::new(false);

pub fn set_light(on: bool) {
    LIGHT.store(on, Ordering::Relaxed);
}

pub fn is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// A colour for drawing. The tokens below are the dark theme; in the light theme each is
/// swapped for its partner here, and white overlays become black ones, so the rest of KI
/// never needs to know which theme is on.
pub fn rgba(c: u32) -> gpui::Rgba {
    gpui::rgba(if is_light() { light(c) } else { c })
}

fn light(c: u32) -> u32 {
    match c {
        CANVAS => 0xf3f3f4ff,
        CARD => 0xfbfbfbff,
        RAISED => 0xe8e8ebff,
        OVERLAY => 0xffffffff,
        SCRIM => 0x00000033,
        TEXT => 0x2b2b30ff,
        TEXT_STRONG => 0x111114ff,
        TEXT_2 => 0x5c5c66ff,
        TEXT_3 => 0x70707aff,
        GUTTER => 0x9a9aa2ff,
        CODE => 0x2e2e34ff, // also the terminal's default text
        CODE_SELECT => 0x5b729938,
        FOCUS => 0x5b7299ff,
        FIND_MATCH => 0xe2b04a55,
        FIND_CURRENT => 0xd99a2a80,
        GIT_ADDED => 0x3f8f4fff,
        GIT_MODIFIED => 0xa8761aff,
        GIT_DELETED => 0xc94a40ff,
        DIFF_DEL => 0xc94a401f,
        DIFF_ADD => 0x3f8f4f1f,
        DEBUG_LINE => 0xd99a2a33,
        DIAG_ERROR => 0xd23b3bff,
        DIAG_WARN => 0x9a7d1aff,
        DIAG_FADE => 0xfbfbfb8c,
        SYN_KEYWORD => 0x1d7f72ff,
        SYN_STRING => 0xa23c99ff,
        SYN_FUNCTION => 0xa8571cff,
        SYN_NUMBER => 0x8a6414ff,
        SYN_SELF => 0x5b48c2ff,
        SYN_COMMENT => 0x8a8a90ff,
        0x0b0b0bff => 0xffffffff, // the git badge's number, on the accent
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
/// Text on a coloured button: white in both themes.
pub const ON_ACCENT: u32 = 0xfffffeff;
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
// Minimap: a line of code, and the part on screen.
pub const MINIMAP_LINE: u32 = 0xffffff30;
pub const MINIMAP_VIEW: u32 = 0xffffff10;
pub const MINIMAP_W: f32 = 72.;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_theme_swaps_tokens_and_overlays() {
        assert_eq!(light(CANVAS), 0xf3f3f4ff);
        assert_eq!(light(HOVER), 0x0000000d); // white overlay -> black overlay
        assert_eq!(light(ON_ACCENT), ON_ACCENT); // stays white on buttons
        assert_eq!(light(CLOSE_HOVER), CLOSE_HOVER);
    }
}
