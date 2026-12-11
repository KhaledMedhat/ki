//! Commands and their user-editable shortcuts.
//! Saved as plain `command = keys` lines in %APPDATA%\ki\keybindings.txt.

use std::path::PathBuf;

use gpui::Keystroke;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    QuickOpen,
    Shortcuts,
    ToggleSidebar,
    ToggleAgent,
    Save,
    CloseTab,
    Undo,
    Redo,
    Copy,
    Cut,
    Paste,
    SelectAll,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    OpenFolder,
    Terminal,
    CargoRun,
    Reveal,
}

/// (command, id in the file, label, default keys; "" means no default).
pub const COMMANDS: &[(Cmd, &str, &str, &str)] = &[
    (Cmd::QuickOpen, "quick_open", "Go to file", "ctrl-p"),
    (Cmd::Shortcuts, "shortcuts", "Keyboard shortcuts", "ctrl-,"),
    (
        Cmd::ToggleSidebar,
        "toggle_sidebar",
        "Toggle sidebar",
        "ctrl-b",
    ),
    (
        Cmd::ToggleAgent,
        "toggle_agent",
        "Toggle agent panel",
        "ctrl-l",
    ),
    (Cmd::Save, "save", "Save file", "ctrl-s"),
    (Cmd::CloseTab, "close_tab", "Close tab", "ctrl-w"),
    (Cmd::Undo, "undo", "Undo", "ctrl-z"),
    (Cmd::Redo, "redo", "Redo", "ctrl-y"),
    (Cmd::Copy, "copy", "Copy", "ctrl-c"),
    (Cmd::Cut, "cut", "Cut", "ctrl-x"),
    (Cmd::Paste, "paste", "Paste", "ctrl-v"),
    (Cmd::SelectAll, "select_all", "Select all", "ctrl-a"),
    (Cmd::ZoomIn, "zoom_in", "Zoom in", "ctrl-="),
    (Cmd::ZoomOut, "zoom_out", "Zoom out", "ctrl--"),
    (Cmd::ZoomReset, "zoom_reset", "Reset zoom", "ctrl-0"),
    (Cmd::OpenFolder, "open_folder", "Open folder", "ctrl-o"),
    (Cmd::Terminal, "terminal", "Open terminal", "ctrl-`"),
    (Cmd::CargoRun, "cargo_run", "Run cargo run", ""),
    (Cmd::Reveal, "reveal", "Reveal in File Explorer", ""),
];

const MODS: &[(&str, &str)] = &[
    ("ctrl-", "Ctrl"),
    ("alt-", "Alt"),
    ("shift-", "Shift"),
    ("win-", "Win"),
];

/// One shortcut per command, indexed like COMMANDS.
// ponytail: one binding per command and no chords; make `keys` a Vec<String> if people want both.
#[derive(Clone, PartialEq, Debug)]
pub struct Keymap {
    keys: Vec<String>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            keys: COMMANDS.iter().map(|c| c.3.to_string()).collect(),
        }
    }
}

impl Keymap {
    pub fn file() -> PathBuf {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join("ki")
            .join("keybindings.txt")
    }

    pub fn load() -> Self {
        Self::parse(&std::fs::read_to_string(Self::file()).unwrap_or_default())
    }

    pub fn save(&self) -> std::io::Result<()> {
        let f = Self::file();
        if let Some(dir) = f.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(f, self.to_text())
    }

    /// Defaults, overridden by `id = keys` lines (empty keys = no shortcut).
    pub fn parse(text: &str) -> Self {
        let mut m = Self::default();
        for line in text.lines() {
            let Some((id, keys)) = line.split_once('=') else {
                continue;
            };
            if let Some(i) = COMMANDS.iter().position(|c| c.1 == id.trim()) {
                m.keys[i] = keys.trim().to_lowercase();
            }
        }
        m
    }

    pub fn to_text(&self) -> String {
        let mut s = String::from(
            "# KI keyboard shortcuts. Edit in the app (Keyboard shortcuts) or here.\n",
        );
        for (c, k) in COMMANDS.iter().zip(&self.keys) {
            s += &format!("{} = {}\n", c.1, k);
        }
        s
    }

    fn ix(cmd: Cmd) -> usize {
        COMMANDS.iter().position(|c| c.0 == cmd).unwrap()
    }

    pub fn get(&self, cmd: Cmd) -> &str {
        &self.keys[Self::ix(cmd)]
    }

    pub fn is_default(&self, cmd: Cmd) -> bool {
        self.get(cmd) == COMMANDS[Self::ix(cmd)].3
    }

    /// Sets `cmd`'s keys. If another command used them, it loses them; returns that command.
    pub fn set(&mut self, cmd: Cmd, keys: &str) -> Option<Cmd> {
        let stolen = (!keys.is_empty())
            .then(|| self.lookup(keys))
            .flatten()
            .filter(|&c| c != cmd);
        if let Some(c) = stolen {
            self.keys[Self::ix(c)].clear();
        }
        self.keys[Self::ix(cmd)] = keys.to_string();
        stolen
    }

    pub fn lookup(&self, keys: &str) -> Option<Cmd> {
        self.keys
            .iter()
            .position(|k| !k.is_empty() && k == keys)
            .map(|i| COMMANDS[i].0)
    }
}

/// "ctrl-shift-p" style text for a key press, or None for a bare modifier.
pub fn stroke(k: &Keystroke) -> Option<String> {
    if matches!(
        k.key.as_str(),
        "shift" | "control" | "alt" | "platform" | "function" | ""
    ) {
        return None;
    }
    let m = &k.modifiers;
    let mut s = String::new();
    for (on, p) in [
        (m.control, "ctrl-"),
        (m.alt, "alt-"),
        (m.shift, "shift-"),
        (m.platform, "win-"),
    ] {
        if on {
            s += p;
        }
    }
    Some(s + &k.key)
}

/// True when the keys can be a shortcut without stealing normal typing.
pub fn bindable(keys: &str) -> bool {
    let (mods, key) = split(keys);
    let fkey = key.len() > 1 && key.starts_with('f') && key[1..].parse::<u8>().is_ok();
    fkey || mods
        .iter()
        .any(|&m| m == "ctrl-" || m == "alt-" || m == "win-")
}

fn split(keys: &str) -> (Vec<&'static str>, &str) {
    let mut rest = keys;
    let mut mods = vec![];
    'outer: loop {
        for (p, _) in MODS {
            if rest.len() > p.len() && rest.starts_with(p) {
                mods.push(*p);
                rest = &rest[p.len()..];
                continue 'outer;
            }
        }
        return (mods, rest);
    }
}

/// "ctrl-shift-p" -> ["Ctrl", "Shift", "P"].
pub fn pretty(keys: &str) -> Vec<String> {
    let (mods, key) = split(keys);
    let mut v: Vec<String> = mods
        .iter()
        .map(|m| MODS.iter().find(|x| x.0 == *m).unwrap().1.to_string())
        .collect();
    let key = match key {
        "" => return vec![],
        "pageup" => "Page Up".into(),
        "pagedown" => "Page Down".into(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => {
            let mut c = k.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    };
    v.push(key);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_round_trips_and_overrides_defaults() {
        let mut m = Keymap::default();
        m.set(Cmd::CargoRun, "f5");
        m.set(Cmd::Undo, "");
        let back = Keymap::parse(&m.to_text());
        assert_eq!(back, m);
        assert_eq!(back.get(Cmd::CargoRun), "f5");
        assert_eq!(back.lookup("ctrl-z"), None);
        assert_eq!(
            Keymap::parse("save = ctrl-shift-s\n").get(Cmd::Save),
            "ctrl-shift-s"
        );
    }

    #[test]
    fn taking_keys_unbinds_the_old_owner() {
        let mut m = Keymap::default();
        assert_eq!(m.set(Cmd::CargoRun, "ctrl-p"), Some(Cmd::QuickOpen));
        assert_eq!(m.get(Cmd::QuickOpen), "");
        assert_eq!(m.lookup("ctrl-p"), Some(Cmd::CargoRun));
    }

    #[test]
    fn names_and_rules() {
        assert_eq!(pretty("ctrl--"), ["Ctrl", "-"]);
        assert_eq!(pretty("ctrl-shift-pageup"), ["Ctrl", "Shift", "Page Up"]);
        assert_eq!(pretty("f5"), ["F5"]);
        assert!(bindable("ctrl-k") && bindable("f12") && bindable("alt-left"));
        assert!(!bindable("k") && !bindable("shift-k") && !bindable("f"));
    }
}
