//! Editor settings: what each one is, its value, and `%APPDATA%\ki\settings.json`.

use std::path::PathBuf;

use serde_json::{Map, Value};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cat {
    Editor,
    Appearance,
    Terminal,
    Files,
    Agents,
    Shortcuts,
}

pub const CATS: &[(Cat, &str, &str)] = &[
    (Cat::Editor, "Editor", "file-code"),
    (Cat::Appearance, "Appearance", "panel-left"),
    (Cat::Terminal, "Terminal", "terminal"),
    (Cat::Files, "Files and git", "git-branch"),
    (Cat::Agents, "Agents", "sparkles"),
    (Cat::Shortcuts, "Keyboard shortcuts", "keyboard"),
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
    TermFontSize,
    Shell,
    FollowDisk,
    GitGutter,
    TreeColours,
    AutoComplete,
    Hover,
    FormatOnSave,
    AutoClose,
    WordWrap,
    Minimap,
    AutoSave,
    AgentClaude,
    AgentCodex,
    AgentAccess,
    Accent,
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
    Def { key: Key::LineNumbers, id: "editor.line_numbers", cat: Cat::Editor, label: "Line numbers", about: "Show the number of each line beside the code", kind: Kind::Toggle, default: 1. },
    Def { key: Key::CurrentLine, id: "editor.highlight_current_line", cat: Cat::Editor, label: "Highlight current line", about: "Give the line with the cursor a faint background", kind: Kind::Toggle, default: 1. },
    Def { key: Key::Theme, id: "appearance.theme", cat: Cat::Appearance, label: "Theme", about: "The colours of the whole window and the code", kind: Kind::Choice(crate::theme::THEME_NAMES), default: 0. },
    Def { key: Key::Zoom, id: "appearance.zoom", cat: Cat::Appearance, label: "Zoom", about: "Size of the whole window's text and controls (Ctrl + and Ctrl -)", kind: num(70., 200., 10., "%"), default: 100. },
    Def { key: Key::SidebarWidth, id: "appearance.sidebar_width", cat: Cat::Appearance, label: "Sidebar width", about: "Width of the sidebar; you can also drag its edge", kind: num(200., 600., 20., "px"), default: 280. },
    Def { key: Key::TermFontSize, id: "terminal.font_size", cat: Cat::Terminal, label: "Font size", about: "Size of the terminal text", kind: num(10., 24., 1., "px"), default: 13. },
    Def { key: Key::Shell, id: "terminal.default_shell", cat: Cat::Terminal, label: "Default shell", about: "What a new terminal tab runs; the arrow beside + opens any other", kind: Kind::Choice(&["PowerShell 7", "Windows PowerShell", "Command Prompt", "Git Bash", "WSL"]), default: 0. },
    Def { key: Key::FollowDisk, id: "files.follow_disk", cat: Cat::Files, label: "Follow changes on disk", about: "Refresh the file tree and git, and reload open files without unsaved changes, when files change outside KI", kind: Kind::Toggle, default: 1. },
    Def { key: Key::GitGutter, id: "git.gutter", cat: Cat::Files, label: "Change marks beside line numbers", about: "Mark lines added, changed or removed since the last commit", kind: Kind::Toggle, default: 1. },
    Def { key: Key::TreeColours, id: "git.tree_colours", cat: Cat::Files, label: "Git colours in the file tree", about: "Colour changed files and show their git letter", kind: Kind::Toggle, default: 1. },
    Def { key: Key::AutoComplete, id: "intel.complete_while_typing", cat: Cat::Editor, label: "Suggest while typing", about: "Open completions on their own when you type a name, . or :: (Ctrl Space always works)", kind: Kind::Toggle, default: 1. },
    Def { key: Key::Hover, id: "intel.hover", cat: Cat::Editor, label: "Hover cards", about: "Show the type, docs and problems of the code under the resting mouse", kind: Kind::Toggle, default: 1. },
    Def { key: Key::FormatOnSave, id: "editor.format_on_save", cat: Cat::Editor, label: "Format on save", about: "Let the language server tidy the file each time it is saved", kind: Kind::Toggle, default: 0. },
    Def { key: Key::AutoClose, id: "editor.auto_close", cat: Cat::Editor, label: "Close brackets and quotes", about: "Typing ( [ { or a quote adds its partner; typing the partner steps over it", kind: Kind::Toggle, default: 1. },
    Def { key: Key::WordWrap, id: "editor.word_wrap", cat: Cat::Editor, label: "Word wrap", about: "Long lines continue on the next row instead of running off the side", kind: Kind::Toggle, default: 0. },
    Def { key: Key::Minimap, id: "editor.minimap", cat: Cat::Editor, label: "Minimap", about: "A thin outline of the whole file at the right edge; click or drag it to move", kind: Kind::Toggle, default: 1. },
    Def { key: Key::AutoSave, id: "files.auto_save", cat: Cat::Files, label: "Auto save", about: "Save changed files a second after you stop typing", kind: Kind::Toggle, default: 0. },
    Def { key: Key::AgentClaude, id: "agents.claude.enabled", cat: Cat::Agents, label: "Claude Code", about: "Offer Claude Code for new chats (runs on your own Claude sign-in)", kind: Kind::Toggle, default: 1. },
    Def { key: Key::AgentCodex, id: "agents.codex.enabled", cat: Cat::Agents, label: "Codex", about: "Offer Codex for new chats (runs on your own ChatGPT sign-in)", kind: Kind::Toggle, default: 1. },
    Def { key: Key::AgentAccess, id: "agents.access", cat: Cat::Agents, label: "Access for new chats", about: "Plan only looks; Edit files may change files in the project; Full access may also run any command", kind: Kind::Choice(&["Plan", "Edit files", "Full access"]), default: 1. },
    Def { key: Key::Accent, id: "appearance.accent", cat: Cat::Appearance, label: "Accent colour", about: "The colour of focus rings, selections and buttons; the theme's own, or one you like", kind: Kind::Choice(crate::theme::ACCENT_NAMES), default: 0. },
];

pub struct Settings {
    vals: Vec<f32>,
    /// Keys that are not in `DEFS` (text values such as an agent's model), kept as they are.
    extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            vals: DEFS.iter().map(|d| d.default).collect(),
            extra: Map::new(),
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

impl Settings {
    pub fn file() -> PathBuf {
        config_dir().join("settings.json")
    }

    pub fn load() -> Self {
        Self::parse(&std::fs::read_to_string(Self::file()).unwrap_or_default())
    }

    /// Defaults, replaced by the values the JSON object has (unknown keys are ignored).
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(text) {
            s.extra = m.iter().filter(|(k, _)| !DEFS.iter().any(|d| d.id == *k)).map(|(k, v)| (k.clone(), v.clone())).collect();
            for d in DEFS {
                let v = match m.get(d.id) {
                    Some(Value::String(name)) => match d.kind {
                        Kind::Choice(names) => match names.iter().position(|n| n == name) {
                            Some(i) => i as f32,
                            None => continue,
                        },
                        _ => continue,
                    },
                    Some(Value::Bool(b)) => f32::from(u8::from(*b)),
                    Some(Value::Number(n)) => n.as_f64().unwrap_or(0.) as f32,
                    _ => continue,
                };
                s.set(d.key, v);
            }
        }
        s
    }

    /// A text value kept beside the settings (see `extra`).
    pub fn text(&self, id: &str) -> &str {
        self.extra.get(id).and_then(Value::as_str).unwrap_or("")
    }

    pub fn set_text(&mut self, id: &str, v: &str) {
        if v.is_empty() {
            self.extra.remove(id);
        } else {
            self.extra.insert(id.into(), Value::from(v));
        }
    }

    pub fn to_json(&self) -> String {
        let mut m = self.extra.clone();
        for d in DEFS {
            let v = self.get(d.key);
            let v = match d.kind {
                Kind::Toggle => Value::Bool(v != 0.),
                Kind::Number { .. } => Value::from(v as i64),
                Kind::Choice(names) => Value::from(names[v as usize]),
            };
            m.insert(d.id.into(), v);
        }
        serde_json::to_string_pretty(&Value::Object(m)).unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let f = Self::file();
        if let Some(dir) = f.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(f, self.to_json())
    }

    pub fn get(&self, k: Key) -> f32 {
        self.vals[k as usize]
    }

    pub fn on(&self, k: Key) -> bool {
        self.get(k) != 0.
    }

    /// Sets a value, kept in range and on its step.
    pub fn set(&mut self, k: Key, v: f32) {
        let d = &DEFS[k as usize];
        self.vals[k as usize] = match d.kind {
            Kind::Toggle => f32::from(u8::from(v != 0.)),
            Kind::Number { min, max, step, .. } => ((v / step).round() * step).clamp(min, max),
            Kind::Choice(names) => v.round().clamp(0., (names.len() - 1) as f32),
        };
    }

    pub fn is_default(&self, k: Key) -> bool {
        self.get(k) == DEFS[k as usize].default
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
