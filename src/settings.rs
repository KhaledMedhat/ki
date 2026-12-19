//! Editor settings: what each one is, its value, and `%APPDATA%\ki\settings.json`.

use std::path::PathBuf;

use serde_json::{Map, Value};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cat {
    /// Not a real category: a handful of settings from the others, shown first.
    Common,
    Editor,
    Appearance,
    Terminal,
    Files,
    Agents,
    Shortcuts,
}

pub const CATS: &[(Cat, &str, &str)] = &[
    (Cat::Common, "Commonly used", "star"),
    (Cat::Editor, "Editor", "file-code"),
    (Cat::Appearance, "Appearance", "panel-left"),
    (Cat::Terminal, "Terminal", "terminal"),
    (Cat::Files, "Files and git", "git-branch"),
    (Cat::Agents, "Agents", "sparkles"),
    (Cat::Shortcuts, "Keyboard shortcuts", "keyboard"),
];

/// What Commonly used lists, in this order.
pub const COMMON: &[Key] = &[
    Key::FontSize,
    Key::FontFamily,
    Key::CursorStyle,
    Key::CursorBlink,
    Key::TabSize,
    Key::WordWrap,
    Key::AutoSave,
    Key::FormatOnSave,
    Key::Theme,
    Key::Zoom,
    Key::Minimap,
    Key::TermFontSize,
    Key::Exclude,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub enum Key {
    FontSize,
    TabSize,
    LineNumbers,
    CurrentLine,
    Theme,
    Zoom,
    SidebarWidth,
    AgentWidth,
    TermFontSize,
    Shell,
    FollowDisk,
    GitGutter,
    InlineBlame,
    TreeColours,
    AutoComplete,
    Hover,
    FormatOnSave,
    AutoClose,
    WordWrap,
    Minimap,
    StickyScroll,
    IndentGuides,
    BracketColours,
    AiComplete,
    AutoSave,
    AgentAccess,
    Accent,
    TrimWhitespace,
    FinalNewline,
    AutoSaveDelay,
    Exclude,
    CursorStyle,
    CursorBlink,
    CursorWidth,
    SmoothCaret,
    LineHeight,
    Rulers,
    FontFamily,
    TermFontFamily,
    TermLineHeight,
    CopyOnSelect,
    TermRightClick,
    InlayHints,
    CodeLens,
}

pub enum Kind {
    Toggle,
    Number {
        min: f32,
        max: f32,
        step: f32,
        unit: &'static str,
    },
    /// One of these, stored by name; the value is its index.
    Choice(&'static [&'static str]),
    /// Free text (with this default), kept beside the numbers.
    Text(&'static str),
}

pub struct Def {
    pub key: Key,
    pub id: &'static str,
    pub cat: Cat,
    pub label: &'static str,
    pub about: &'static str,
    pub kind: Kind,
    pub default: f32,
}

const fn num(min: f32, max: f32, step: f32, unit: &'static str) -> Kind {
    Kind::Number {
        min,
        max,
        step,
        unit,
    }
}

/// Every setting, in the order of `Key`.
#[rustfmt::skip]
pub const DEFS: &[Def] = &[
    Def { key: Key::FontSize, id: "editor.font_size", cat: Cat::Editor, label: "Font size", about: "Size of the code text", kind: num(10., 28., 1., "px"), default: 14. },
    Def { key: Key::TabSize, id: "editor.tab_size", cat: Cat::Editor, label: "Tab size", about: "Spaces the Tab key inserts, and how wide a tab character is drawn", kind: num(2., 8., 1., "spaces"), default: 4. },
    Def { key: Key::LineNumbers, id: "editor.line_numbers", cat: Cat::Editor, label: "Line numbers", about: "Number each line beside the code; Relative counts from the cursor's line", kind: Kind::Choice(&["Off", "On", "Relative"]), default: 1. },
    Def { key: Key::CurrentLine, id: "editor.highlight_current_line", cat: Cat::Editor, label: "Highlight current line", about: "Give the line with the cursor a faint background", kind: Kind::Toggle, default: 1. },
    Def { key: Key::Theme, id: "appearance.theme", cat: Cat::Appearance, label: "Theme", about: "The colours of the whole window and the code", kind: Kind::Choice(crate::theme::THEME_NAMES), default: 0. },
    Def { key: Key::Zoom, id: "appearance.zoom", cat: Cat::Appearance, label: "Zoom", about: "Size of the whole window's text and controls (Ctrl + and Ctrl -)", kind: num(70., 200., 10., "%"), default: 100. },
    Def { key: Key::SidebarWidth, id: "appearance.sidebar_width", cat: Cat::Appearance, label: "Sidebar width", about: "Width of the sidebar; you can also drag its edge", kind: num(200., 600., 20., "px"), default: 280. },
    Def { key: Key::AgentWidth, id: "appearance.agent_width", cat: Cat::Appearance, label: "Agent panel width", about: "Width of the agent panel; you can also drag its edge", kind: num(320., 900., 20., "px"), default: 400. },
    Def { key: Key::TermFontSize, id: "terminal.font_size", cat: Cat::Terminal, label: "Font size", about: "Size of the terminal text", kind: num(10., 24., 1., "px"), default: 13. },
    Def { key: Key::Shell, id: "terminal.default_shell", cat: Cat::Terminal, label: "Default shell", about: "What a new terminal tab runs; the arrow beside + opens any other", kind: Kind::Choice(&["PowerShell 7", "Windows PowerShell", "Command Prompt", "Git Bash", "WSL"]), default: 0. },
    Def { key: Key::FollowDisk, id: "files.follow_disk", cat: Cat::Files, label: "Follow changes on disk", about: "Refresh the file tree and git, and reload open files without unsaved changes, when files change outside KI", kind: Kind::Toggle, default: 1. },
    Def { key: Key::GitGutter, id: "git.gutter", cat: Cat::Files, label: "Change marks beside line numbers", about: "Mark lines added, changed or removed since the last commit", kind: Kind::Toggle, default: 1. },
    Def { key: Key::InlineBlame, id: "git.inline_blame", cat: Cat::Files, label: "Who changed the current line", about: "Show the author, age and commit of the line the cursor is on, at its end", kind: Kind::Toggle, default: 1. },
    Def { key: Key::TreeColours, id: "git.tree_colours", cat: Cat::Files, label: "Git colours in the file tree", about: "Colour changed files and show their git letter", kind: Kind::Toggle, default: 1. },
    Def { key: Key::AutoComplete, id: "intel.complete_while_typing", cat: Cat::Editor, label: "Suggest while typing", about: "Open completions on their own when you type a name, . or :: (Ctrl Space always works)", kind: Kind::Toggle, default: 1. },
    Def { key: Key::Hover, id: "intel.hover", cat: Cat::Editor, label: "Hover cards", about: "Show the type, docs and problems of the code under the resting mouse", kind: Kind::Toggle, default: 1. },
    Def { key: Key::FormatOnSave, id: "editor.format_on_save", cat: Cat::Editor, label: "Format on save", about: "Let the language server tidy the file each time it is saved", kind: Kind::Toggle, default: 0. },
    Def { key: Key::AutoClose, id: "editor.auto_close", cat: Cat::Editor, label: "Close brackets and quotes", about: "Typing ( [ { or a quote adds its partner; typing the partner steps over it", kind: Kind::Toggle, default: 1. },
    Def { key: Key::WordWrap, id: "editor.word_wrap", cat: Cat::Editor, label: "Word wrap", about: "Long lines continue on the next row instead of running off the side", kind: Kind::Toggle, default: 0. },
    Def { key: Key::Minimap, id: "editor.minimap", cat: Cat::Editor, label: "Minimap", about: "A thin outline of the whole file at the right edge; click or drag it to move", kind: Kind::Toggle, default: 1. },
    Def { key: Key::StickyScroll, id: "editor.sticky_scroll", cat: Cat::Editor, label: "Sticky scroll", about: "The lines that open the blocks you are scrolled into stay at the top of the editor", kind: Kind::Toggle, default: 1. },
    Def { key: Key::IndentGuides, id: "editor.indent_guides", cat: Cat::Editor, label: "Indent guides", about: "Thin vertical lines at each level of indentation", kind: Kind::Toggle, default: 1. },
    Def { key: Key::BracketColours, id: "editor.bracket_colours", cat: Cat::Editor, label: "Bracket pair colours", about: "Brackets coloured by how deeply they are nested, so pairs are easy to match", kind: Kind::Toggle, default: 1. },
    Def { key: Key::AiComplete, id: "ai.complete", cat: Cat::Editor, label: "AI completions", about: "Grey suggestions from GitHub Copilot as you type, Tab takes one; your own GitHub account, Copilot Free works (palette: Copilot: Sign in)", kind: Kind::Toggle, default: 1. },
    Def { key: Key::AutoSave, id: "files.auto_save", cat: Cat::Files, label: "Auto save", about: "Save changed files a second after you stop typing", kind: Kind::Toggle, default: 0. },
    Def { key: Key::AgentAccess, id: "agents.access", cat: Cat::Agents, label: "Access for new chats", about: "Plan only looks; Edit files may change files in the project; Full access may also run any command", kind: Kind::Choice(&["Plan", "Edit files", "Full access"]), default: 1. },
    Def { key: Key::Accent, id: "appearance.accent", cat: Cat::Appearance, label: "Accent colour", about: "The colour of focus rings, selections and buttons; the theme's own, or one you like", kind: Kind::Choice(crate::theme::ACCENT_NAMES), default: 0. },
    Def { key: Key::TrimWhitespace, id: "files.trim_trailing_whitespace", cat: Cat::Files, label: "Trim trailing spaces", about: "Remove spaces and tabs at the ends of lines when saving (not on the line you are typing in)", kind: Kind::Toggle, default: 0. },
    Def { key: Key::FinalNewline, id: "files.insert_final_newline", cat: Cat::Files, label: "End files with a newline", about: "Add a line break at the end of the file when saving, if it has none", kind: Kind::Toggle, default: 0. },
    Def { key: Key::AutoSaveDelay, id: "files.auto_save_delay", cat: Cat::Files, label: "Auto save after", about: "How long to wait after the last change before Auto save writes the file", kind: num(1., 10., 1., "s"), default: 1. },
    Def { key: Key::Exclude, id: "files.exclude", cat: Cat::Files, label: "Hide files and folders", about: "Names left out of the file tree, Go to file and Search, separated by commas; * matches anything (*.log)", kind: Kind::Text(".git, target, node_modules"), default: 0. },
    Def { key: Key::CursorStyle, id: "editor.cursor_style", cat: Cat::Editor, label: "Cursor style", about: "The shape of the text cursor", kind: Kind::Choice(&["Line", "Block", "Underline", "Line thin"]), default: 0. },
    Def { key: Key::CursorBlink, id: "editor.cursor_blinking", cat: Cat::Editor, label: "Cursor blinking", about: "How the cursor pulses: on and off, a soft fade, a slow phase, or not at all", kind: Kind::Choice(&["Blink", "Smooth", "Phase", "Expand", "Solid"]), default: 0. },
    Def { key: Key::CursorWidth, id: "editor.cursor_width", cat: Cat::Editor, label: "Cursor width", about: "Width of the Line cursor", kind: num(1., 5., 1., "px"), default: 2. },
    Def { key: Key::SmoothCaret, id: "editor.cursor_smooth_caret_animation", cat: Cat::Editor, label: "Smooth cursor movement", about: "The cursor glides to where it goes, up, down and sideways, instead of jumping", kind: Kind::Toggle, default: 1. },
    Def { key: Key::LineHeight, id: "editor.line_height", cat: Cat::Editor, label: "Line height", about: "Height of each code line, as a share of the font size", kind: num(120., 220., 5., "%"), default: 155. },
    Def { key: Key::Rulers, id: "editor.rulers", cat: Cat::Editor, label: "Rulers", about: "Thin vertical lines at these columns, separated by commas (80, 120); empty for none", kind: Kind::Text(""), default: 0. },
    Def { key: Key::FontFamily, id: "editor.font_family", cat: Cat::Editor, label: "Font family", about: "The font of the code, by its installed name (Cascadia Code, JetBrains Mono, Consolas)", kind: Kind::Text(crate::theme::CODE_FONT), default: 0. },
    Def { key: Key::TermFontFamily, id: "terminal.font_family", cat: Cat::Terminal, label: "Font family", about: "The terminal's font by its installed name; empty uses the editor's", kind: Kind::Text(""), default: 0. },
    Def { key: Key::TermLineHeight, id: "terminal.line_height", cat: Cat::Terminal, label: "Line height", about: "Height of each terminal row, as a share of its font size", kind: num(110., 200., 5., "%"), default: 145. },
    Def { key: Key::CopyOnSelect, id: "terminal.copy_on_select", cat: Cat::Terminal, label: "Copy on select", about: "Text picked with the mouse goes to the clipboard at once", kind: Kind::Toggle, default: 0. },
    Def { key: Key::TermRightClick, id: "terminal.right_click", cat: Cat::Terminal, label: "Right click", about: "A menu (Copy, Paste, Select all, Clear), or copy the selection and paste when nothing is picked", kind: Kind::Choice(&["Menu", "Copy / paste"]), default: 0. },
    Def { key: Key::InlayHints, id: "intel.inlay_hints", cat: Cat::Editor, label: "Inlay hints", about: "Show types and parameter names the language server works out, in grey between the code", kind: Kind::Toggle, default: 1. },
    Def { key: Key::CodeLens, id: "intel.code_lens", cat: Cat::Editor, label: "Code lens", about: "Show Run, Debug and reference counts after functions and tests, from the language server", kind: Kind::Toggle, default: 1. },
];

pub struct Settings {
    vals: Vec<f32>,
    /// Keys that are not numbers in `DEFS` (text settings, an agent's model, keys from a
    /// newer KI), kept as they are.
    extra: Map<String, Value>,
    /// This project's `.ki/settings.json`: values that win over the ones above, never saved
    /// from KI's Settings page.
    over: Vec<Option<f32>>,
    over_extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            vals: DEFS.iter().map(|d| d.default).collect(),
            extra: Map::new(),
            over: vec![None; DEFS.len()],
            over_extra: Map::new(),
        }
    }
}

/// KI's settings folder: %APPDATA%\ki on Windows, ~/.config/ki elsewhere.
pub fn config_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_default()
        .join("ki")
}

/// KI's downloads folder: %LOCALAPPDATA%\ki on Windows, ~/.local/share/ki elsewhere.
pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("ki")
}

/// The numbers a settings JSON object sets, and its other keys.
fn read(text: &str) -> (Vec<(Key, f32)>, Map<String, Value>) {
    let Ok(Value::Object(m)) = serde_json::from_str::<Value>(text) else {
        return (vec![], Map::new());
    };
    let numeric = |id: &str| DEFS.iter().any(|d| d.id == id && !matches!(d.kind, Kind::Text(_)));
    let extra = m.iter().filter(|(k, _)| !numeric(k)).map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut vals = vec![];
    for d in DEFS {
        let v = match (m.get(d.id), &d.kind) {
            (_, Kind::Text(_)) => continue,
            (Some(Value::String(name)), Kind::Choice(names)) => match names.iter().position(|n| n == name) {
                Some(i) => i as f32,
                None => continue,
            },
            (Some(Value::Bool(b)), _) => f32::from(u8::from(*b)),
            (Some(Value::Number(n)), _) => n.as_f64().unwrap_or(0.) as f32,
            _ => continue,
        };
        vals.push((d.key, v));
    }
    (vals, extra)
}

impl Settings {
    pub fn file() -> PathBuf {
        config_dir().join("settings.json")
    }

    /// A project's own settings file.
    pub fn project_file(root: &std::path::Path) -> PathBuf {
        root.join(".ki").join("settings.json")
    }

    pub fn load() -> Self {
        Self::parse(&std::fs::read_to_string(Self::file()).unwrap_or_default())
    }

    /// Defaults, replaced by the values the JSON object has.
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        let (vals, extra) = read(text);
        s.extra = extra;
        for (k, v) in vals {
            s.set(k, v);
        }
        s
    }

    /// Lays `root`'s `.ki/settings.json` over these settings (or clears the last one's).
    pub fn load_project(&mut self, root: &std::path::Path) {
        let (vals, extra) = read(&std::fs::read_to_string(Self::project_file(root)).unwrap_or_default());
        self.over = vec![None; DEFS.len()];
        for (k, v) in vals {
            self.over[k as usize] = Some(clamp(k, v));
        }
        self.over_extra = extra;
    }

    /// True when this project's settings file decides `k`.
    pub fn from_project(&self, k: Key) -> bool {
        match DEFS[k as usize].kind {
            Kind::Text(_) => self.over_extra.contains_key(DEFS[k as usize].id),
            _ => self.over[k as usize].is_some(),
        }
    }

    /// A text value: the project's, else the user's, else (for a text setting) its default.
    pub fn text(&self, id: &str) -> &str {
        self.over_extra
            .get(id)
            .or_else(|| self.extra.get(id))
            .and_then(Value::as_str)
            .or_else(|| DEFS.iter().find(|d| d.id == id).and_then(|d| match d.kind {
                Kind::Text(default) => Some(default),
                _ => None,
            }))
            .unwrap_or("")
    }

    /// A text setting's value.
    pub fn text_of(&self, k: Key) -> &str {
        self.text(DEFS[k as usize].id)
    }

    pub fn set_text(&mut self, id: &str, v: &str) {
        if v.is_empty() {
            self.extra.remove(id);
        } else {
            self.extra.insert(id.into(), Value::from(v));
        }
    }

    /// Keys KI itself does not know (extension settings among them): the user's, the project's.
    pub fn others(&self) -> (&Map<String, Value>, &Map<String, Value>) {
        (&self.extra, &self.over_extra)
    }

    /// Sets (or with None removes) a user value KI itself does not know, such as an extension's.
    pub fn set_other(&mut self, id: &str, v: Option<Value>) {
        match v {
            Some(v) => drop(self.extra.insert(id.into(), v)),
            None => drop(self.extra.remove(id)),
        }
    }

    pub fn to_json(&self) -> String {
        let mut m = self.extra.clone();
        for d in DEFS {
            if let Some(v) = json_value(d.key, self.vals[d.key as usize]) {
                m.insert(d.id.into(), v);
            }
        }
        serde_json::to_string_pretty(&Value::Object(m)).unwrap_or_default()
    }

    /// Writes `id` into `root`'s `.ki/settings.json` (None takes it out, keeping the
    /// file's other keys), then lays the file over these settings again.
    pub fn set_project(&mut self, root: &std::path::Path, id: &str, v: Option<Value>) -> std::io::Result<()> {
        let f = Self::project_file(root);
        let mut m = match serde_json::from_str::<Value>(&std::fs::read_to_string(&f).unwrap_or_default()) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        };
        match v {
            Some(v) => drop(m.insert(id.into(), v)),
            None => drop(m.remove(id)),
        }
        if let Some(dir) = f.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&f, serde_json::to_string_pretty(&Value::Object(m)).unwrap_or_default())?;
        self.load_project(root);
        Ok(())
    }

    pub fn save(&self) -> std::io::Result<()> {
        let f = Self::file();
        if let Some(dir) = f.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(f, self.to_json())
    }

    pub fn get(&self, k: Key) -> f32 {
        self.over[k as usize].unwrap_or(self.vals[k as usize])
    }

    pub fn on(&self, k: Key) -> bool {
        self.get(k) != 0.
    }

    /// Sets a value, kept in range and on its step. A text setting goes through `set_text`.
    pub fn set(&mut self, k: Key, v: f32) {
        self.vals[k as usize] = clamp(k, v);
    }

    pub fn is_default(&self, k: Key) -> bool {
        match DEFS[k as usize].kind {
            Kind::Text(_) => !self.extra.contains_key(DEFS[k as usize].id),
            _ => self.vals[k as usize] == DEFS[k as usize].default,
        }
    }
}

/// A number setting's value as it is written in JSON (None for text settings).
pub fn json_value(k: Key, v: f32) -> Option<Value> {
    let v = clamp(k, v);
    Some(match DEFS[k as usize].kind {
        Kind::Toggle => Value::Bool(v != 0.),
        Kind::Number { .. } => Value::from(v as i64),
        Kind::Choice(names) => Value::from(names[v as usize]),
        Kind::Text(_) => return None,
    })
}

fn clamp(k: Key, v: f32) -> f32 {
    match DEFS[k as usize].kind {
        Kind::Toggle => f32::from(u8::from(v != 0.)),
        Kind::Number { min, max, step, .. } => ((v / step).round() * step).clamp(min, max),
        Kind::Choice(names) => v.round().clamp(0., (names.len() - 1) as f32),
        Kind::Text(_) => 0.,
    }
}

/// Settings whose name, description or category match `q` (case ignored).
pub fn matching(q: &str) -> Vec<Key> {
    let q = q.to_lowercase();
    DEFS.iter()
        .filter(|d| {
            let cat = CATS.iter().find(|c| c.0 == d.cat).map_or("", |c| c.1);
            [d.label, d.about, cat]
                .iter()
                .any(|s| s.to_lowercase().contains(&q))
        })
        .map(|d| d.key)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_keys_and_text_survive_a_save() {
        let mut s = Settings::parse(r#"{"future.thing": [1, 2], "editor.tab_size": 2}"#);
        s.set_text("agents.claude.model", "opus");
        let back = Settings::parse(&s.to_json());
        assert_eq!(back.text("agents.claude.model"), "opus");
        assert_eq!(back.get(Key::TabSize), 2.);
        assert!(back.to_json().contains("future.thing"));
    }

    #[test]
    fn project_settings_win_and_are_not_saved() {
        let root = std::env::temp_dir().join(format!("ki-proj-set-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".ki")).unwrap();
        std::fs::write(Settings::project_file(&root), r#"{"editor.tab_size": 2, "files.exclude": "dist"}"#).unwrap();
        let mut s = Settings::parse(r#"{"editor.tab_size": 8}"#);
        assert_eq!(s.text_of(Key::Exclude), ".git, target, node_modules");
        s.load_project(&root);
        assert_eq!(s.get(Key::TabSize), 2.);
        assert!(s.from_project(Key::TabSize) && s.from_project(Key::Exclude));
        assert_eq!(s.text_of(Key::Exclude), "dist");
        let saved = Settings::parse(&s.to_json());
        assert_eq!(saved.get(Key::TabSize), 8.);
        assert_eq!(saved.text_of(Key::Exclude), ".git, target, node_modules");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn project_values_are_written_and_removed() {
        let root = std::env::temp_dir().join(format!("ki-proj-write-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".ki")).unwrap();
        std::fs::write(Settings::project_file(&root), r#"{"other": 1}"#).unwrap();
        let mut s = Settings::default();
        s.set_project(&root, "editor.tab_size", json_value(Key::TabSize, 2.)).unwrap();
        assert_eq!(s.get(Key::TabSize), 2.);
        assert!(s.from_project(Key::TabSize));
        s.set_project(&root, "editor.tab_size", None).unwrap();
        assert_eq!(s.get(Key::TabSize), 4.);
        assert!(std::fs::read_to_string(Settings::project_file(&root)).unwrap().contains("other"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn defs_line_up_with_keys() {
        for (i, d) in DEFS.iter().enumerate() {
            assert_eq!(d.key as usize, i, "{}", d.id);
        }
    }

    #[test]
    fn round_trip_and_clamping() {
        let mut s = Settings::default();
        s.set(Key::FontSize, 99.);
        s.set(Key::LineNumbers, 0.);
        assert_eq!(s.get(Key::FontSize), 28.);
        let t = Settings::parse(&s.to_json());
        assert_eq!(t.get(Key::FontSize), 28.);
        assert!(!t.on(Key::LineNumbers));
        assert!(t.is_default(Key::TabSize));
        assert_eq!(Settings::parse("not json").get(Key::Zoom), 100.);
        assert_eq!(matching("tab size"), [Key::TabSize]);
    }
}
