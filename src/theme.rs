//! Design tokens, taken from Cursor Dark (cursor-dark.json). Colours are 0xRRGGBBAA; use `rgba()`.
//! The HTML spec in design/ki-ui.src.html uses the same names. Change both together.

// Surfaces
pub const CHROME: u32 = 0x141414ff; // title bar, sidebar, panels, status bar
pub const EDITOR: u32 = 0x1a1a1aff; // editor and active tab
pub const LINE: u32 = 0xffffff0d; // 1px dividers
pub const HOVER: u32 = 0x2a2a2a99;
pub const SELECT: u32 = 0xffffff1d; // selected tree row
pub const INPUT: u32 = 0x2a2a2a55;
pub const INPUT_LINE: u32 = 0x2a2a2aff;

// Text
pub const TEXT: u32 = 0xd6d6ddff; // code
pub const TEXT_STRONG: u32 = 0xffffffff; // active tab, selected row
pub const TEXT_CHROME: u32 = 0xcccccc99; // sidebar, menus
pub const TEXT_DIM: u32 = 0xcccccc82; // title and status bar
pub const TEXT_FAINT: u32 = 0x858585ff; // inactive tabs, placeholders (Cursor: #505050, raised for 4.5:1)
pub const GUTTER: u32 = 0x6e6e6eff; // line numbers

// Window
pub const CLOSE_HOVER: u32 = 0xe81123ff;

// Syntax
pub const SYN_KEYWORD: u32 = 0x83d6c5ff;
pub const SYN_STRING: u32 = 0xe394dcff;
pub const SYN_FUNCTION: u32 = 0xefb080ff;
pub const SYN_NUMBER: u32 = 0xebc88dff;
pub const SYN_SELF: u32 = 0xaa9bf5ff;
pub const SYN_COMMENT: u32 = 0x6d6d6dff;

// Type and size
pub const UI_FONT: &str = "Segoe UI";
pub const CODE_FONT: &str = "Cascadia Mono";
pub const UI_SIZE: f32 = 13.;
pub const SMALL_SIZE: f32 = 12.;
pub const LABEL_SIZE: f32 = 11.;
pub const CODE_SIZE: f32 = 13.;
pub const CODE_LINE: f32 = 20.;

// Layout
pub const BAR_H: f32 = 35.; // title bar, tabs, sidebar actions, panel headers
pub const ROW_H: f32 = 22.; // tree rows, breadcrumbs, status bar
pub const SIDEBAR_W: f32 = 260.;
pub const AGENT_W: f32 = 360.;
pub const GUTTER_W: f32 = 64.;
pub const ICON: f32 = 16.;
